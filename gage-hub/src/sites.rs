//! The sites of a hub: the computers whose sessions it has.
//!
//! A site is known by the id that its sessions carry. A computer that
//! joined is a site, as is the computer of the hub when the hub copies its
//! sessions. A site that left, or that was removed and its sessions kept by
//! an earlier Gage, is one for as long as the hub has a session of it.
//!
//! A connector says how it stands now and then, and the hub keeps what each
//! last said, under where it keeps the rest:
//!
//! ```text
//! run/reports/<digest>     what the connector of a site last said
//! ```
//!
//! A command that lists the sites reads these files and the sessions, so
//! it shows the same whether or not the hub runs.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
pub use gage_store::sessions::SiteRef;
use gage_store::{Store, hub_user};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::net::{self, Joined};

/// What the connector of a site last said of itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub site: SiteRef,
    /// The version of the program that the connector runs as.
    pub version: String,
    /// What the connector is at, as it says it.
    pub phase: serde_json::Value,
    /// When it said so, in UNIX seconds.
    pub at: u64,
}

/// What a connector sends to say how it stands.
#[derive(Deserialize)]
pub struct Said {
    version: String,
    phase: serde_json::Value,
}

/// The most that a connector may send to say how it stands.
pub const MAX_REPORT: usize = 16 * 1024;

fn reports(root: &Path) -> PathBuf {
    root.join("run").join("reports")
}

/// The file of what the connector of `site` last said. A site can be
/// called anything, so the file is named for a digest.
fn report_file(root: &Path, site: &SiteRef) -> PathBuf {
    let digest = Sha256::digest(format!("{}\n{}", site.id, site.name).as_bytes());
    let name: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    reports(root).join(name)
}

/// Keep what the connector of a site said, in place of what it said before.
pub fn keep_report(root: &Path, report: &Report) -> io::Result<()> {
    let file = report_file(root, &report.site);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let partial = file.with_extension("partial");
    fs::write(&partial, serde_json::to_vec(report)?)?;
    fs::rename(partial, file)
}

/// What the connector of each site last said. One that cannot be read is
/// passed over.
fn kept_reports(root: &Path) -> io::Result<Vec<Report>> {
    let entries = match fs::read_dir(reports(root)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut kept = Vec::new();
    for entry in entries {
        let read = fs::read(entry?.path()).ok();
        kept.extend(read.and_then(|json| serde_json::from_slice::<Report>(&json).ok()));
    }
    Ok(kept)
}

/// How a site is with the hub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// It is the computer of the hub, whose sessions the hub copies.
    Hub,
    /// Its computer joined, and the hub answers it.
    Joined,
    /// The hub has sessions of it and does not answer it: it left.
    NotJoined,
}

/// A site of a hub.
#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub site: SiteRef,
    pub standing: Standing,
    /// How many sessions of it the hub has.
    pub sessions: usize,
    /// What its connector last said, when it said anything.
    pub report: Option<Report>,
}

/// What names a site among the others: its id, or its name when it has
/// no id.
fn name_of(site: &SiteRef) -> (bool, &str) {
    match site.id.is_empty() {
        true => (false, &site.name),
        false => (true, &site.id),
    }
}

fn as_site(joined: &Joined) -> SiteRef {
    SiteRef {
        id: joined.site_id.clone().unwrap_or_default(),
        name: joined.name.clone(),
    }
}

/// The sites of the hub that keeps its files under `root` and its sessions
/// in `store`: the computer of the hub first, then those that joined, then
/// the rest, each by name.
pub fn list(root: &Path, store: &Store) -> io::Result<Vec<Site>> {
    let mut sites: BTreeMap<(bool, String), Site> = BTreeMap::new();
    fn add(
        sites: &mut BTreeMap<(bool, String), Site>,
        site: SiteRef,
        standing: Standing,
    ) -> &mut Site {
        let (has_id, name) = name_of(&site);
        let key = (has_id, name.to_string());
        sites.entry(key).or_insert(Site {
            site,
            standing,
            sessions: 0,
            report: None,
        })
    }
    if let Some(own) = net::own_site(root) {
        add(&mut sites, as_site(&own), Standing::Hub);
    }
    for joined in net::joined(root)? {
        add(&mut sites, as_site(&joined), Standing::Joined);
    }
    let held = store
        .sessions(&hub_user())
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
    for session in held {
        add(&mut sites, SiteRef::of(&session.attrs), Standing::NotJoined).sessions += 1;
    }
    for report in kept_reports(root)? {
        let (has_id, name) = name_of(&report.site);
        // What a site said that the hub has nothing else of is of no site.
        if let Some(site) = sites.get_mut(&(has_id, name.to_string())) {
            site.report = Some(report);
        }
    }
    let mut sites: Vec<Site> = sites.into_values().collect();
    let order = |standing: Standing| match standing {
        Standing::Hub => 0,
        Standing::Joined => 1,
        Standing::NotJoined => 2,
    };
    sites.sort_by(|a, b| {
        (order(a.standing), &a.site.name, &a.site.id).cmp(&(
            order(b.standing),
            &b.site.name,
            &b.site.id,
        ))
    });
    Ok(sites)
}

/// Whether `site` is the computer of the hub that keeps its files under
/// `root`, whose sessions the hub copies.
pub fn is_own(root: &Path, site: &SiteRef) -> bool {
    net::own_site(root).is_some_and(|own| name_of(&as_site(&own)) == name_of(site))
}

/// What became of a site that was removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Removed {
    /// How many computers the hub answers no longer.
    pub computers: usize,
    /// How many sessions were deleted.
    pub sessions: usize,
}

/// Have the hub that keeps its files under `root` have `site` no longer:
/// it does not answer the computer that joined as it, and its sessions in
/// `store` are deleted.
///
/// The computer is forgotten first, so that it sends nothing while its
/// sessions go.
pub fn remove(root: &Path, store: &Store, site: &SiteRef) -> io::Result<Removed> {
    let computers = forget(root, site)?;
    let sessions = store
        .delete_site(&hub_user(), site)
        .map_err(|e| io::Error::other(format!("{e:?}")))?;
    match fs::remove_file(report_file(root, site)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    Ok(Removed {
        computers,
        sessions,
    })
}

/// As [`list`], for a command, which has no store of its own.
pub fn list_at(root: &Path) -> io::Result<Vec<Site>> {
    list(root, &Store::open(root)?)
}

/// As [`remove`], for a command, when no hub runs. A hub that runs is asked
/// instead (see [`SITES`]), so that it brings up to date what it made from
/// the sessions.
pub fn remove_at(root: &Path, site: &SiteRef) -> io::Result<Removed> {
    remove(root, &Store::open(root)?, site)
}

/// Have the hub that keeps its files under `root` no longer answer the
/// computer that joined as `site`, and keep the sessions of the site.
/// Returns how many computers that was.
pub fn forget(root: &Path, site: &SiteRef) -> io::Result<usize> {
    let mut computers = 0;
    for joined in net::joined(root)? {
        if name_of(&as_site(&joined)) == name_of(site) {
            net::forget(root, &joined)?;
            computers += 1;
        }
    }
    Ok(computers)
}

/// What the requests about sites need.
pub struct Sites {
    pub root: PathBuf,
    pub store: Arc<Store>,
}

/// Where a connector says how it stands.
pub const REPORT: &str = "/connector";

/// Where the user of the hub removes a site.
pub const SITES: &str = "/sites";

/// Keep what the connector that asks says of itself. Which site it is of
/// say the headers by which every request of a connector names its site.
pub async fn report(
    State(sites): State<Arc<Sites>>,
    headers: HeaderMap,
    Json(said): Json<Said>,
) -> Response {
    let told = |name: &str| {
        let value = headers.get(name)?;
        value.to_str().ok().map(str::to_string)
    };
    let name = told(gage_store::SITE).and_then(|name| gage_store::sessions::named_site(&name));
    let Some(name) = name else {
        return (StatusCode::BAD_REQUEST, "the request names no site").into_response();
    };
    let id = told(gage_store::SITE_ID).unwrap_or_default();
    let at = SystemTime::now().duration_since(UNIX_EPOCH);
    let report = Report {
        site: SiteRef { id, name },
        version: said.version,
        phase: said.phase,
        at: at.map_or(0, |at| at.as_secs()),
    };
    match keep_report(&sites.root, &report) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            warn!("what a connector said was not kept: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Remove the site that the query names, as `gage hub remove` asks of a
/// hub that runs. This is for the user of the hub, on its computer.
pub async fn remove_asked(
    State(sites): State<Arc<Sites>>,
    Query(site): Query<SiteRef>,
) -> Response {
    if is_own(&sites.root, &site) {
        let own = format!("cannot remove hub site {}", site.name);
        return (StatusCode::CONFLICT, own).into_response();
    }
    let removing = Arc::clone(&sites);
    let removed =
        tokio::task::spawn_blocking(move || remove(&removing.root, &removing.store, &site)).await;
    match removed {
        Ok(Ok(removed)) => {
            info!(
                computers = removed.computers,
                sessions = removed.sessions,
                "removed a site"
            );
            // The relay no longer serves its computer either.
            crate::account::tell_soon(&sites.root);
            Json(removed).into_response()
        }
        Ok(Err(e)) => {
            warn!("a site was not removed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(e) => {
            warn!("a site was not removed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use gage_store::sessions::Attrs;

    use super::*;

    fn attrs(site: &str, site_id: &str) -> Attrs {
        Attrs {
            session_type: "claude".to_string(),
            content_format: "claude-jsonl 1".to_string(),
            site: site.to_string(),
            site_id: site_id.to_string(),
            source: "claude:/home/ada/.claude".to_string(),
            native_id: "x".to_string(),
            project: "p".to_string(),
            native_mtime: 1,
            native_size: 1,
            cursor: None,
        }
    }

    fn joined(key: char, name: &str, site_id: &str) -> Joined {
        Joined {
            key: key.to_string().repeat(64),
            name: name.to_string(),
            site_id: Some(site_id.to_string()),
            token_id: None,
        }
    }

    fn keep_joined(root: &Path, joined: &Joined) {
        let dir = root.join("data").join("sites");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(&joined.key), serde_json::to_vec(joined).unwrap()).unwrap();
    }

    #[test]
    fn a_site_is_listed_with_its_sessions_and_removed_with_them() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let store = Store::open(root).unwrap();
        let user = hub_user();
        let put = |id: &str, site: &str, site_id: &str| {
            store.keep(&user, id, &attrs(site, site_id), b"x").unwrap();
        };
        // The computer of the hub, one that joined, one that left, and one
        // of an earlier Gage whose sessions have no id.
        net::keep_own_site(root, Some(&joined('a', "ada@hub", "site-hub"))).unwrap();
        keep_joined(root, &joined('b', "ada@box", "site-box"));
        put("s1", "ada@hub", "site-hub");
        put("s2", "ada@box", "site-box");
        put("s3", "ada@box", "site-box");
        put("s4", "ada@old", "site-old");
        put("s5", "ada@older", "");
        let box_site = SiteRef {
            id: "site-box".to_string(),
            name: "ada@box".to_string(),
        };
        let report = Report {
            site: box_site.clone(),
            version: "1.2.3".to_string(),
            phase: serde_json::json!({"name": "up_to_date", "total": 2, "failed": 0}),
            at: 7,
        };
        keep_report(root, &report).unwrap();

        let listed = list(root, &store).unwrap();
        let shown: Vec<_> = listed
            .iter()
            .map(|site| (site.site.name.as_str(), site.standing, site.sessions))
            .collect();
        assert_eq!(
            shown,
            [
                ("ada@hub", Standing::Hub, 1),
                ("ada@box", Standing::Joined, 2),
                ("ada@old", Standing::NotJoined, 1),
                ("ada@older", Standing::NotJoined, 1),
            ]
        );
        assert_eq!(listed[1].report, Some(report));
        assert!(is_own(root, &listed[0].site));
        assert!(!is_own(root, &box_site));

        // A site that is removed is forgotten, with its sessions and with
        // what its connector said. The others stay.
        let removed = remove(root, &store, &box_site).unwrap();
        assert_eq!(
            removed,
            Removed {
                computers: 1,
                sessions: 2
            }
        );
        assert!(net::joined(root).unwrap().is_empty());
        let nameless = SiteRef {
            id: String::new(),
            name: "ada@older".to_string(),
        };
        assert_eq!(remove(root, &store, &nameless).unwrap().sessions, 1);
        let left: Vec<_> = list(root, &store).unwrap();
        let names: Vec<_> = left.iter().map(|site| site.site.name.as_str()).collect();
        assert_eq!(names, ["ada@hub", "ada@old"]);
    }
}
