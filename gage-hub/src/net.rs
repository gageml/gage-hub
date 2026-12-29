//! What a hub keeps so that other computers can join it, under where the
//! hub keeps the rest:
//!
//! ```text
//! secrets/key              the key of the hub
//! config/relay.json        the relay that the hub was told to use, when it
//!                          was
//! run/relayed.json         how the hub stands with its relay, as it last
//!                          said
//! secrets/account.json     the login of the hub at the server of the
//!                          relay (see [`crate::account`])
//! run/listening.json       where the hub listens for the computers that
//!                          joined, as it said when it last started
//! run/invites/<digest>     a ticket that was made and not used, with when
//!                          it expires
//! data/sites/<key>         a computer that joined, by its key
//! data/own-site.json       the computer of the hub as a site, when the hub
//!                          copies its sessions
//! ```
//!
//! A ticket is made by a command that the user runs, while the hub runs as
//! another process. So the two share only these files: the command writes
//! an invite, and the hub removes it when a computer comes with its code.
//!
//! A hub listens for other computers only while it has a use for that:
//! while a computer has joined, or a ticket is good (see [`has_others`]).
//! Nothing else says so, and a hub of one computer is reached by none.

use std::fs;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use gage_net::{Admission, HubAddr, Key, PairReply, PairRequest, Relay, Relayed, Ticket};
use gage_store::sessions::SiteRef;
use gage_store::{Origin, Store, USER_NAME, hub_user};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

/// How long a ticket is good for.
pub const TICKET_TIME: Duration = Duration::from_secs(10 * 60);

fn listening_file(root: &Path) -> PathBuf {
    root.join("run").join("listening.json")
}

fn relay_file(root: &Path) -> PathBuf {
    root.join("config").join("relay.json")
}

fn relayed_file(root: &Path) -> PathBuf {
    root.join("run").join("relayed.json")
}

fn invites(root: &Path) -> PathBuf {
    root.join("run").join("invites")
}

fn sites(root: &Path) -> PathBuf {
    root.join("data").join("sites")
}

/// The key of the hub that keeps its files under `root`, which is made
/// when the hub has none.
pub fn key(root: &Path) -> io::Result<Key> {
    Key::load_or_create(&root.join("secrets").join("key"))
}

/// The relay that the hub that keeps its files under `root` was told to
/// use. `None` is a hub that uses none.
pub fn relay(root: &Path) -> Option<Relay> {
    let json = fs::read(relay_file(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep the relay that the hub is told to use, so that it uses it again
/// when it next starts, or that it is told to use none. A relay may have a
/// token, so the file is for this user alone.
pub fn keep_relay(root: &Path, relay: Option<&Relay>) -> io::Result<()> {
    let path = relay_file(root);
    match fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match relay {
        Some(relay) => write_private(&path, &serde_json::to_vec(relay)?),
        None => Ok(()),
    }
}

/// Write `content` to `path` so that this user alone reads it.
pub(crate) fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // A file that is there keeps who may read it, so it is made anew.
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::Write::write_all(&mut options.open(path)?, content)
}

/// How the hub that keeps its files under `root` stands with its relay,
/// as it last said. `None` is a hub that does not listen for other
/// computers, and so is connected to no relay.
pub fn relayed(root: &Path) -> Option<Relayed> {
    let json = fs::read(relayed_file(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep how the hub stands with its relay, for the command that shows it.
pub fn keep_relayed(root: &Path, relayed: &Relayed) -> io::Result<()> {
    let file = relayed_file(root);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, serde_json::to_vec(relayed)?)
}

/// Forget how the hub stood with its relay, when it listens for other
/// computers no longer.
pub fn forget_relayed(root: &Path) -> io::Result<()> {
    match fs::remove_file(relayed_file(root)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Where the hub that keeps its files under `root` said that it listens
/// for the computers that joined, when it last started. `None` is a hub
/// that never ran.
pub fn listening(root: &Path) -> Option<HubAddr> {
    let json = fs::read(listening_file(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep where the hub listens, for the tickets that are made later.
pub fn keep_listening(root: &Path, addr: &HubAddr) -> io::Result<()> {
    let file = listening_file(root);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, serde_json::to_vec(addr)?)
}

/// Forget where the hub listened, when it listens for other computers no
/// longer.
pub fn forget_listening(root: &Path) -> io::Result<()> {
    match fs::remove_file(listening_file(root)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether the hub that keeps its files under `root` has a use for other
/// computers reaching it: one joined, or a ticket is good. A ticket that
/// expired is removed.
pub fn has_others(root: &Path) -> bool {
    let has_site = fs::read_dir(sites(root)).is_ok_and(|mut sites| sites.next().is_some());
    let mut has_invite = false;
    for invite in fs::read_dir(invites(root)).into_iter().flatten().flatten() {
        let expires = fs::read_to_string(invite.path())
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok());
        if expires.is_some_and(|expires| now() < expires) {
            has_invite = true;
        } else {
            // One that is taken at this moment is gone already.
            drop(fs::remove_file(invite.path()));
        }
    }
    has_site || has_invite
}

/// How long a hub that runs has to listen for other computers once a
/// ticket asks it to.
pub const OPEN_TIME: Duration = Duration::from_secs(10);

/// Make a ticket with which one computer can join the hub that keeps its
/// files under `root`, within [`TICKET_TIME`]. The hub is reached at
/// `addrs`, or where it says that it listens when there are none.
///
/// A hub that does not listen for other computers yet does once it sees
/// the ticket, and is waited for as long as `wait`. The error of one that
/// does not says so.
pub fn invite(root: &Path, addrs: &[SocketAddr], wait: Duration) -> io::Result<Ticket> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let code = hex(&random);
    let invites = invites(root);
    fs::create_dir_all(&invites)?;
    let expires = now() + TICKET_TIME.as_secs();
    let invite = invites.join(digest(&code));
    fs::write(&invite, expires.to_string())?;
    let started = Instant::now();
    let mut hub = loop {
        if let Some(hub) = listening(root) {
            break hub;
        }
        if started.elapsed() >= wait {
            drop(fs::remove_file(&invite));
            let why = "the hub does not listen for other computers";
            return Err(io::Error::new(ErrorKind::NotFound, why));
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !addrs.is_empty() {
        hub.addrs = addrs.to_vec();
    }
    Ok(Ticket { hub, code })
}

/// Whether `ticket` of the hub that keeps its files under `root` was not
/// used yet. The hub removes a ticket when a computer comes with it.
pub fn is_pending(root: &Path, ticket: &Ticket) -> bool {
    invites(root).join(digest(&ticket.code)).exists()
}

/// A computer that joined a hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Joined {
    /// The public half of its key.
    pub key: String,
    /// What the computer is called.
    pub name: String,
    /// What its site is known by, when it said. Its requests are then
    /// those of that site and of no other.
    pub site_id: Option<String>,
    /// What names the token that the hub issued it, which is not the
    /// token.
    #[serde(default)]
    pub token_id: Option<String>,
}

/// The computers that joined the hub that keeps its files under `root`,
/// by name.
pub fn joined(root: &Path) -> io::Result<Vec<Joined>> {
    let entries = match fs::read_dir(sites(root)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut joined = Vec::new();
    for entry in entries {
        // A file that does not say who joined admits nobody, so it is of
        // no computer.
        joined.extend(serde_json::from_slice::<Joined>(&fs::read(entry?.path())?).ok());
    }
    joined.sort_by(|a, b| (&a.name, &a.key).cmp(&(&b.name, &b.key)));
    Ok(joined)
}

fn own_site_file(root: &Path) -> PathBuf {
    root.join("data").join("own-site.json")
}

/// The computer of the hub that keeps its files under `root` as a site,
/// when the hub copies its sessions. It is a site as those that joined
/// are, and reaches the hub on its own computer, so it has not joined.
pub fn own_site(root: &Path) -> Option<Joined> {
    let json = fs::read(own_site_file(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep the computer of the hub as a site, or with `None` that it is none,
/// as a hub that copies no sessions of its computer has it.
pub fn keep_own_site(root: &Path, site: Option<&Joined>) -> io::Result<()> {
    let file = own_site_file(root);
    match site {
        Some(site) => {
            if let Some(dir) = file.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(file, serde_json::to_vec(site)?)
        }
        None => match fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// Have `joined` no longer be a computer of the hub that keeps its files
/// under `root`, and its token prove nothing, also to a hub that runs. The
/// sessions that it sent stay.
pub(crate) fn forget(root: &Path, joined: &Joined) -> io::Result<()> {
    fs::remove_file(sites(root).join(&joined.key))?;
    match &joined.token_id {
        Some(id) => gage_store::revoke_token(root, id),
        None => Ok(()),
    }
}

/// The computers that joined a hub, and the tickets that are good.
pub struct Admitted {
    root: PathBuf,
    store: Arc<Store>,
}

impl Admitted {
    pub fn new(root: &Path, store: Arc<Store>) -> Self {
        Self {
            root: root.to_path_buf(),
            store,
        }
    }

    /// Take the invite that `code` is of, so that it is good once. `false`
    /// is a code that no ticket has, or one whose ticket was used or has
    /// expired.
    fn take_invite(&self, code: &str) -> bool {
        let path = invites(&self.root).join(digest(code));
        let expires = fs::read_to_string(&path)
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok());
        // Removed whether it is good or not. Only the one who removes it
        // has it, when two come with the same code.
        let is_taken = fs::remove_file(&path).is_ok();
        is_taken && expires.is_some_and(|expires| now() < expires)
    }

    /// Whether a computer with another key than `key` is the site with the
    /// id `site_id`: one that joined, or the computer of the hub.
    fn has_site(&self, key: &str, site_id: &str) -> bool {
        let others = joined(&self.root).unwrap_or_default();
        own_site(&self.root)
            .into_iter()
            .chain(others)
            .any(|other| other.key != key && other.site_id.as_deref() == Some(site_id))
    }

    /// The computer with the key `id`, when it joined and was not removed.
    pub fn joined(&self, id: &str) -> Option<Joined> {
        let json = fs::read(sites(&self.root).join(id)).ok()?;
        serde_json::from_slice(&json).ok().filter(|_| is_id(id))
    }
}

impl Admission for Admitted {
    fn is_admitted(&self, id: &str) -> bool {
        self.joined(id).is_some()
    }

    fn pair(&self, id: &str, request: PairRequest) -> PairReply {
        if !is_id(id) || !self.take_invite(&request.code) {
            return PairReply::Refused("ticket is used or expired".to_string());
        }
        // A site is one computer. Another that says it is the same site
        // would have its sessions taken for those of the first.
        let site_id = request.site_id.as_deref().filter(|id| !id.is_empty());
        if let Some(site_id) = site_id
            && self.has_site(id, site_id)
        {
            let taken = "another computer is this site on the hub. Run 'gage hub sites' on \
                         the hub computer, and 'gage hub remove' for the one that is gone";
            return PairReply::Refused(taken.to_string());
        }
        let origin = Origin::computer(request.name.as_deref(), None);
        let secret = match self.store.issue_token(&hub_user(), origin) {
            Ok(secret) => secret,
            Err(e) => {
                warn!("a computer with a good ticket was not admitted: {e}");
                return PairReply::Refused("the hub could not admit this computer".to_string());
            }
        };
        let sites = sites(&self.root);
        let joined = Joined {
            key: id.to_string(),
            name: request.name.unwrap_or_default(),
            site_id: request.site_id.filter(|id| !id.is_empty()),
            token_id: Some(gage_store::token_id(&secret)),
        };
        let kept = fs::create_dir_all(&sites)
            .and_then(|()| serde_json::to_vec(&joined).map_err(io::Error::from))
            .and_then(|json| fs::write(sites.join(id), json));
        if let Err(e) = kept {
            warn!("the key of a computer was not kept: {e}");
            return PairReply::Refused("the hub could not admit this computer".to_string());
        }
        // The relay serves the computer for its pass until the hub next
        // says which computers it has, so the hub says so now.
        crate::account::tell_soon(&self.root);
        PairReply::Paired {
            secret,
            login: USER_NAME.to_string(),
        }
    }
}

/// Whether `id` is the public half of a key as it is written, and so can
/// be the name of a file.
fn is_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn digest(code: &str) -> String {
    hex(&Sha256::digest(code.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// UNIX time in seconds.
fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// Refuse a request of a computer that was removed since it connected, and
/// one that names another site than the computer joined as.
///
/// This is for the requests of other computers, each of which says in
/// [`gage_net::KEY`] whose it is.
pub async fn of_its_site(
    State(admitted): State<Arc<Admitted>>,
    request: Request,
    next: Next,
) -> Response {
    let key = told(&request, gage_net::KEY);
    let Some(joined) = key.and_then(|key| admitted.joined(&key)) else {
        return (StatusCode::UNAUTHORIZED, REMOVED).into_response();
    };
    let named = told(&request, gage_store::SITE_ID);
    if let (Some(named), Some(site_id)) = (named, joined.site_id)
        && named != site_id
    {
        let other = "This computer joined the hub as another site.";
        return (StatusCode::FORBIDDEN, other).into_response();
    }
    next.run(request).await
}

/// Where a computer that joined asks to be one no longer.
pub const LEAVE: &str = "/leave";

/// What a computer that leaves asks for.
#[derive(Debug, Default, Deserialize)]
pub struct Leave {
    /// Delete the sessions that the hub has of its site.
    #[serde(default)]
    pub sessions: bool,
}

/// Have the computer that asks be one of the hub no longer, as `gage leave`
/// asks, and delete the sessions of its site when it asks for that. Whose
/// request it is says [`gage_net::KEY`], which the hub set, so a computer
/// removes itself and no other, and the sessions of its own site.
pub async fn leave(
    State(admitted): State<Arc<Admitted>>,
    Query(leave): Query<Leave>,
    request: Request,
) -> Response {
    let key = told(&request, gage_net::KEY);
    let Some(joined) = key.and_then(|key| admitted.joined(&key)) else {
        return (StatusCode::UNAUTHORIZED, REMOVED).into_response();
    };
    let leaving = Arc::clone(&admitted);
    let site = SiteRef {
        id: joined.site_id.clone().unwrap_or_default(),
        name: joined.name.clone(),
    };
    let left = tokio::task::spawn_blocking(move || {
        if leave.sessions {
            let removed = crate::sites::remove(&leaving.root, &leaving.store, &site)?;
            return Ok(removed.sessions);
        }
        forget(&leaving.root, &joined).map(|()| 0)
    })
    .await
    .unwrap_or_else(|e| Err(io::Error::other(e)));
    match left {
        Ok(sessions) => {
            info!(sessions, "a computer left");
            // The relay no longer serves it either.
            crate::account::tell_soon(&admitted.root);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => {
            warn!("a computer that left was not removed: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// The value of the header `name` of `request`, when it has one.
fn told(request: &Request, name: &str) -> Option<String> {
    let value = request.headers().get(name)?;
    value.to_str().ok().map(str::to_string)
}

/// What an agent or a connector is told when its computer was removed.
const REMOVED: &str = "This computer was removed from the hub. Tell the user this, and that \
                       running `gage join` with a new ticket connects it again.";

#[cfg(test)]
mod tests {
    use super::*;

    fn request(code: &str) -> PairRequest {
        PairRequest {
            code: code.to_string(),
            name: Some("box".to_string()),
            site_id: Some("site-1".to_string()),
        }
    }

    #[test]
    fn the_relay_that_a_hub_is_told_to_use_is_kept_until_it_is_told_to_use_none() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert_eq!(relay(root), None);
        let told = Relay::new("https://relay.example.com", Some("token".to_string())).unwrap();
        keep_relay(root, Some(&told)).unwrap();
        assert_eq!(relay(root), Some(told));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let kept = fs::metadata(relay_file(root)).unwrap();
            assert_eq!(kept.permissions().mode() & 0o777, 0o600);
        }
        keep_relay(root, None).unwrap();
        assert_eq!(relay(root), None);
        // And again, when there is none to forget.
        keep_relay(root, None).unwrap();
    }

    #[test]
    fn the_computer_of_the_hub_is_a_site_until_it_is_kept_as_none() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert_eq!(own_site(root), None);
        let site = Joined {
            key: "a".repeat(64),
            name: "ada@box".to_string(),
            site_id: Some("site-1".to_string()),
            token_id: None,
        };
        keep_own_site(root, Some(&site)).unwrap();
        assert_eq!(own_site(root), Some(site));
        // It did not join, and is no use for other computers reaching the hub.
        assert!(joined(root).unwrap().is_empty());
        assert!(!has_others(root));
        keep_own_site(root, None).unwrap();
        assert_eq!(own_site(root), None);
        keep_own_site(root, None).unwrap();
    }

    #[test]
    fn a_ticket_is_pending_until_it_is_made_and_no_longer() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        keep_listening(
            root,
            &HubAddr {
                id: "hub".to_string(),
                addrs: Vec::new(),
                relay: None,
            },
        )
        .unwrap();
        let ticket = invite(root, &[], Duration::ZERO).unwrap();
        assert!(is_pending(root, &ticket));
        fs::remove_file(invites(root).join(digest(&ticket.code))).unwrap();
        assert!(!is_pending(root, &ticket));
    }

    #[test]
    fn a_ticket_admits_one_computer_once_and_for_a_while() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        // A hub that does not listen makes no ticket, and keeps no invite.
        assert!(!has_others(root));
        let refused = invite(root, &[], Duration::ZERO).unwrap_err();
        assert!(refused.to_string().contains("does not listen"));
        assert!(!has_others(root));
        let hub = HubAddr {
            id: key(root).unwrap().id(),
            addrs: vec!["127.0.0.1:7433".parse().unwrap()],
            relay: None,
        };
        keep_listening(root, &hub).unwrap();
        let store = Arc::new(Store::open(root).unwrap());
        let admitted = Admitted::new(root, Arc::clone(&store));
        let (first, second) = ("a".repeat(64), "b".repeat(64));

        let ticket = invite(root, &[], Duration::ZERO).unwrap();
        assert_eq!(ticket.hub, hub);
        // A ticket that is good is a use for other computers.
        assert!(has_others(root));
        assert!(!admitted.is_admitted(&first));
        let PairReply::Paired { secret, login } = admitted.pair(&first, request(&ticket.code))
        else {
            panic!("a good ticket was refused");
        };
        assert_eq!(login, USER_NAME);
        assert_eq!(store.user(&secret).unwrap(), Some(hub_user()));
        assert!(admitted.is_admitted(&first));
        let of_first = admitted.joined(&first).unwrap();
        assert_eq!(
            (of_first.name.as_str(), of_first.site_id.as_deref()),
            ("box", Some("site-1"))
        );
        assert_eq!(joined(root).unwrap(), std::slice::from_ref(&of_first));
        // The ticket was used.
        let again = admitted.pair(&second, request(&ticket.code));
        assert!(matches!(again, PairReply::Refused(_)));
        assert!(!admitted.is_admitted(&second));

        // One that expired is not good, and neither is a code of no ticket.
        let late = invite(root, &["10.0.0.1:1".parse().unwrap()], Duration::ZERO).unwrap();
        assert_eq!(late.hub.addrs, ["10.0.0.1:1".parse().unwrap()]);
        let path = invites(root).join(digest(&late.code));
        fs::write(path, (now() - 1).to_string()).unwrap();
        let expired = admitted.pair(&second, request(&late.code));
        assert!(matches!(expired, PairReply::Refused(_)));
        let unknown = admitted.pair(&second, request("no-such-code"));
        assert!(matches!(unknown, PairReply::Refused(_)));
        // What is not a key names no file.
        assert!(!admitted.is_admitted("../sites"));

        // Another computer cannot join as the site of the first.
        let again = invite(root, &[], Duration::ZERO).unwrap();
        let taken = admitted.pair(&second, request(&again.code));
        assert!(matches!(taken, PairReply::Refused(why) if why.contains("another computer")));
        assert!(!admitted.is_admitted(&second));
        // The first can join again, as after its token was lost.
        let again = invite(root, &[], Duration::ZERO).unwrap();
        let rejoined = admitted.pair(&first, request(&again.code));
        let PairReply::Paired { secret, .. } = rejoined else {
            panic!("a computer was refused as its own site");
        };
        let of_first = admitted.joined(&first).unwrap();

        // A computer that is forgotten is not answered.
        forget(root, &of_first).unwrap();
        assert!(!admitted.is_admitted(&first));
        // Its token proves nobody, though no store was told.
        assert_eq!(store.user(&secret).unwrap(), None);
        assert!(joined(root).unwrap().is_empty());
        // With no computer and no ticket there is no use for others.
        assert!(!has_others(root));
    }
}
