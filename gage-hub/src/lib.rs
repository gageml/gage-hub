//! The hub: where the sessions of a user's computers are kept and queried.
//!
//! A hub is for one user, and runs on a computer of their own. It answers
//! over HTTP at an address of its computer: `/v1/sessions` is what a
//! connector sends sessions to, `/v1/query` is what runs SQL over them,
//! `/v1/status` is what `gage hub status` asks, and `/mcp` is what an agent
//! queries.
//!
//! Every request has to carry a token that the hub issued, as
//! `Authorization: Bearer <token>`. A hub issues one to its own computer
//! when it starts (see [`Hub::issue_token`]). Only the user of the hub can
//! read what it keeps.
//!
//! What a hub keeps is under one directory, its root, by what becomes of
//! it:
//!
//! ```text
//! config/    what the user told the hub
//! data/      the record, which nothing else has
//! secrets/   keys, and the secrets that the hub issued
//! cache/     what is made from the data, and can be made again
//! run/       what is so only while the hub runs
//! ```
//!
//! A connector on the computer of the hub reaches it at a local address. One
//! on another computer reaches it by the hub's key (see `gage-net`), once
//! that computer joined with a ticket. A ticket is good once, and for a few
//! minutes. What the hub keeps for this is in [`net`].

pub mod account;
pub mod net;
pub mod sites;

use std::fs::{self, DirBuilder};
use std::io;
use std::net::{SocketAddr, TcpListener};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, put};
use axum::{Json, Router, middleware};
use gage_query::{Engine, SQLITE_HEAP_BYTES, limit_sqlite_heap, spawn_indexer};
use gage_store::{Origin, Store};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

/// The port that a hub listens on when it is told none.
pub const DEFAULT_PORT: u16 = 7433;

/// The address that a hub listens on when it is told none. Only its own
/// computer reaches it.
pub fn default_address() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT))
}

/// What a hub says of itself at `/v1/status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// The version of the program that the hub runs as.
    pub version: String,
    /// The root of the hub.
    pub root: PathBuf,
    /// How many sessions the hub has.
    pub sessions: usize,
    /// How many bytes the files under the root take. `None` is a hub of a
    /// version that does not say.
    #[serde(default)]
    pub disk: Option<u64>,
    /// What the computer of the hub is called, as its sessions carry it.
    /// `None` is a hub of a version that does not say, or one whose
    /// computer has no name.
    #[serde(default)]
    pub site: Option<String>,
}

/// How many bytes the files under `dir` take. What cannot be read counts
/// as nothing, and a link is not followed.
fn disk(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let size = |entry: fs::DirEntry| match entry.metadata() {
        Ok(meta) if meta.is_dir() => disk(&entry.path()),
        Ok(meta) if meta.is_file() => meta.len(),
        _ => 0,
    };
    entries.flatten().map(size).sum()
}

/// Where the hub under `root` keeps the address that it listens on.
fn listen_file(root: &Path) -> PathBuf {
    root.join("config").join("listen.json")
}

/// The address that the hub under `root` last listened on, or `None` for a
/// hub that never did.
pub fn listen(root: &Path) -> Option<SocketAddr> {
    let json = fs::read(listen_file(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep `address` as where the hub under `root` listens, so that it listens
/// there again, and so that a command finds it.
pub fn keep_listen(root: &Path, address: SocketAddr) -> io::Result<()> {
    let file = listen_file(root);
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, serde_json::to_vec(&address)?)
}

/// What a hub that runs in a terminal logs when `RUST_LOG` does not say:
/// each session that it receives, and what goes wrong.
const LOGGED: &str = "info";

/// Write what the hub logs to the terminal: what `RUST_LOG` asks for, or
/// else [`LOGGED`].
pub fn log_to_terminal() {
    log(LOGGED);
}

/// What a hub that runs as a service logs when `RUST_LOG` does not say:
/// what goes wrong. Nobody reads it as it is written, and it is kept.
const SERVICE_LOGGED: &str = "warn";

/// Write what the hub logs to where the service manager keeps the output
/// of the service: what `RUST_LOG` asks for, or else [`SERVICE_LOGGED`].
pub fn log_as_service() {
    log(SERVICE_LOGGED);
}

fn log(default: &str) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();
}

/// How long the indexer waits without a push before it tries again what
/// failed.
const INDEX_RETRY: Duration = Duration::from_secs(30);

/// How long the hub takes to tell the computers that joined that it ends.
const CLOSE_TIME: Duration = Duration::from_secs(3);

pub struct Hub {
    root: PathBuf,
    version: String,
    store: Arc<Store>,
    engine: Arc<Engine>,
    is_direct: bool,
    /// What the computer of the hub is called, when the hub was told.
    site: Option<String>,
}

impl Hub {
    /// The hub that keeps what it has under `root`, which is made when it
    /// is not there. `version` is that of the program that runs it.
    pub fn open(root: &Path, version: &str) -> io::Result<Self> {
        create_private_dir(root)?;
        let store = Arc::new(Store::open(root)?);
        limit_sqlite_heap(SQLITE_HEAP_BYTES);
        let engine = Arc::new(Engine::new(Arc::clone(&store)));
        Ok(Self {
            root: root.to_path_buf(),
            version: version.to_string(),
            store,
            engine,
            is_direct: true,
            site: None,
        })
    }

    /// Have other computers reach the hub through its relay alone. The hub
    /// then listens for them at no port of this computer, and has to have
    /// a relay.
    pub fn relay_only(&mut self) {
        self.is_direct = false;
    }

    /// Have the hub say that its computer is called `site`, which a
    /// computer that joined shows its user.
    pub fn at_site(&mut self, site: &str) {
        self.site = Some(site.to_string());
    }

    /// Issue a token to a computer of the user, which it sends with each
    /// request from then on. `name` is what the computer is called.
    pub fn issue_token(&self, name: Option<&str>) -> io::Result<String> {
        let origin = Origin::computer(name, None);
        self.store.issue_token(&gage_store::hub_user(), origin)
    }

    /// Whether `token` is one that this hub issued.
    pub fn has_token(&self, token: &str) -> io::Result<bool> {
        Ok(self.store.user(token)?.is_some())
    }

    fn router(&self) -> Router {
        let (version, root) = (self.version.clone(), self.root.clone());
        let store = Arc::clone(&self.store);
        let site = self.site.clone();
        let status = move || {
            let sessions = store.sessions(&gage_store::hub_user());
            Json(Status {
                version: version.clone(),
                root: root.clone(),
                // A hub that cannot read its sessions still says that it runs.
                sessions: sessions.map_or(0, |sessions| sessions.len()),
                disk: Some(disk(&root)),
                site: site.clone(),
            })
        };
        let of_user =
            middleware::from_fn_with_state(Arc::clone(&self.store), gage_store::require_user);
        let sites = Arc::new(sites::Sites {
            root: self.root.clone(),
            store: Arc::clone(&self.store),
        });
        let report = put(sites::report)
            .layer(DefaultBodyLimit::max(sites::MAX_REPORT))
            .with_state(sites);
        let v1 = Router::new()
            .route("/status", get(move || async move { status() }))
            .route(sites::REPORT, report)
            .route_layer(of_user)
            .merge(gage_store::service(Arc::clone(&self.store)))
            .merge(gage_query::service(Arc::clone(&self.engine)));
        Router::new()
            .nest("/v1", v1)
            .nest_service("/mcp", gage_mcp::service(Arc::clone(&self.engine)))
    }

    /// What only the user of the hub asks, on its computer: to remove a
    /// site. A computer that joined is not answered here.
    fn local_router(&self) -> Router {
        let sites = Arc::new(sites::Sites {
            root: self.root.clone(),
            store: Arc::clone(&self.store),
        });
        let of_user =
            middleware::from_fn_with_state(Arc::clone(&self.store), gage_store::require_user);
        let v1 = Router::new()
            .route(sites::SITES, delete(sites::remove_asked))
            .route_layer(of_user)
            .with_state(sites);
        self.router().nest("/v1", v1)
    }

    /// Answer until the program is interrupted. What runs on this computer
    /// is answered at `listener`, and the computers that joined at the UDP
    /// port of the same number, while there are any or one is invited.
    pub fn serve(&self, listener: TcpListener) -> io::Result<()> {
        // What tokio listens at does not block.
        listener.set_nonblocking(true)?;
        spawn_indexer(Arc::clone(&self.engine), INDEX_RETRY);
        let router = self.local_router();
        let others = Others {
            key: net::key(&self.root)?,
            root: self.root.clone(),
            service: self.router(),
            store: Arc::clone(&self.store),
            is_direct: self.is_direct,
        };
        // A hub that is logged in at the server of its relay says there
        // which computers it has, now and from time to time.
        account::keep_told(&self.root);
        // What a hub that ran before said of where it listens, and of its
        // relay, is not so now.
        net::forget_listening(&self.root)?;
        net::forget_relayed(&self.root)?;
        Runtime::new()?.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            let address = listener.local_addr()?;
            info!(%address, "listening");
            let (end, ended) = tokio::sync::oneshot::channel::<()>();
            let others = tokio::spawn(others.serve(address.port(), ended));
            let served = axum::serve(listener, router)
                .with_graceful_shutdown(interrupted())
                .await;
            // The computers that joined are told that the hub is gone.
            let _told: Result<(), ()> = end.send(());
            drop(tokio::time::timeout(CLOSE_TIME, others).await);
            served
        })
    }
}

/// How often a hub looks whether it has a use for other computers.
const OTHERS_LOOK: Duration = Duration::from_millis(500);

/// How many looks in a row have to find no use for other computers before
/// the hub listens for them no longer.
const OTHERS_GRACE: u32 = 4;

/// What a hub needs to be reached by other computers.
struct Others {
    key: gage_net::Key,
    root: PathBuf,
    service: Router,
    store: Arc<Store>,
    /// Whether the hub listens at a port, and not through its relay alone.
    is_direct: bool,
}

impl Others {
    /// Be reachable by other computers at the UDP `port` while the hub has
    /// a use for that (see [`net::has_others`]), until `ended` is done. A
    /// hub of one computer listens only for what runs on it.
    async fn serve(self, port: u16, ended: tokio::sync::oneshot::Receiver<()>) {
        tokio::pin!(ended);
        // The end of what listens, and what it runs as, while it does.
        let mut open: Option<(
            tokio::sync::oneshot::Sender<()>,
            tokio::task::JoinHandle<()>,
        )> = None;
        // Whether it could not listen, so that it is not tried each time.
        let mut has_failed = false;
        // How many times in a row there was no use for it. A computer that
        // joins is for a moment neither invited nor joined, so it takes
        // some to stop listening. A hub that starts has had no use yet.
        let mut unwanted = OTHERS_GRACE;
        loop {
            unwanted = if net::has_others(&self.root) {
                0
            } else {
                unwanted.saturating_add(1)
            };
            let is_wanted = unwanted < OTHERS_GRACE;
            if open.as_ref().is_some_and(|(_, task)| task.is_finished()) {
                open = None;
                has_failed = true;
            }
            match (is_wanted, open.take()) {
                (true, None) if !has_failed => open = Some(self.open(port)),
                (false, Some(listening)) => self.close(listening).await,
                (is_wanted, listening) => {
                    has_failed &= is_wanted;
                    open = listening;
                }
            }
            tokio::select! {
                () = tokio::time::sleep(OTHERS_LOOK) => {}
                _ = &mut ended => break,
            }
        }
        if let Some(listening) = open {
            self.close(listening).await;
        }
    }

    /// Start to listen for other computers at the UDP `port`, or through
    /// the relay alone when the hub is to listen at none.
    fn open(
        &self,
        port: u16,
    ) -> (
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let admission = Arc::new(net::Admitted::new(&self.root, Arc::clone(&self.store)));
        // A computer that joined can also ask to be one no longer.
        let leave = Router::new()
            .route(net::LEAVE, delete(net::leave))
            .with_state(Arc::clone(&admission));
        let service = self
            .service
            .clone()
            .merge(leave)
            .layer(middleware::from_fn_with_state(
                Arc::clone(&admission),
                net::of_its_site,
            ));
        let root = self.root.clone();
        let listening = move |addr: gage_net::HubAddr| {
            info!(
                id = addr.id,
                "listening for joined computers at {:?}", addr.addrs
            );
            if let Err(e) = net::keep_listening(&root, &addr) {
                warn!("hub address not saved; tickets unavailable: {e}");
            }
        };
        // The relay is as the hub is told when it starts to listen, so one
        // that it is told later is used from the next invite on.
        let relay = net::relay(&self.root);
        let relayed_root = self.root.clone();
        let relayed = move |relayed: gage_net::Relayed| {
            if let Err(e) = net::keep_relayed(&relayed_root, &relayed) {
                warn!("relay state not saved: {e}");
            }
        };
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        let served = gage_net::serve(
            self.key.clone(),
            self.is_direct.then_some(port),
            relay,
            service,
            admission,
            listening,
            relayed,
            // It ends when it is told to, or when nothing can tell it.
            async move { drop(ended.await) },
        );
        // A hub that other computers cannot reach still serves its own.
        let task = tokio::spawn(async move {
            if let Err(e) = served.await {
                warn!("not listening for joined computers: {e}");
            }
        });
        (end, task)
    }

    /// Listen for other computers no longer.
    async fn close(
        &self,
        (end, task): (
            tokio::sync::oneshot::Sender<()>,
            tokio::task::JoinHandle<()>,
        ),
    ) {
        let _told: Result<(), ()> = end.send(());
        drop(tokio::time::timeout(CLOSE_TIME, task).await);
        if let Err(e) = net::forget_listening(&self.root) {
            warn!("hub address not forgotten: {e}");
        }
        if let Err(e) = net::forget_relayed(&self.root) {
            warn!("relay state not forgotten: {e}");
        }
        info!("no longer listening for joined computers");
    }
}

/// Create `dir` and those above it that are missing, for its user alone
/// where the system keeps who may read a directory. One that is there is
/// made to be for its user alone.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir)?;
    #[cfg(unix)]
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Returns when the program is interrupted, as with Ctrl+C.
async fn interrupted() {
    // A system on which this cannot be heard ends the program at once
    // anyhow, so there is nothing to do for the error.
    drop(tokio::signal::ctrl_c().await);
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gage-hub-{name}-{}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        dir
    }

    #[test]
    fn the_address_that_was_kept_is_the_one_that_is_read() {
        let root = tempdir("listen");
        assert_eq!(listen(&root), None);
        let address: SocketAddr = "127.0.0.1:8000".parse().unwrap();
        keep_listen(&root, address).unwrap();
        assert_eq!(listen(&root), Some(address));
        assert!(root.join("config/listen.json").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_hub_says_its_version_and_its_root() {
        let root = tempdir("status");
        let hub = Hub::open(&root, "1.2.3").unwrap();
        assert!(root.is_dir());
        let token = hub.issue_token(Some("box")).unwrap();
        assert!(hub.has_token(&token).unwrap());
        assert!(!hub.has_token("gage_other").unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // It serves until the tests end.
        thread::spawn(move || hub.serve(listener));
        let said: Status = ureq::get(format!("http://{address}/v1/status"))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        // The hub says how much its files take, which is some already.
        assert!(said.disk.is_some_and(|disk| disk > 0));
        let expected = Status {
            version: "1.2.3".to_string(),
            root: root.clone(),
            sessions: 0,
            disk: said.disk,
            site: said.site.clone(),
        };
        assert_eq!(said, expected);
        // A hub of a version that does not say is still read.
        let earlier = r#"{"version":"1.2.3","root":"/hub","sessions":0}"#;
        let earlier: Status = serde_json::from_str(earlier).unwrap();
        assert_eq!(earlier.disk, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_session_that_is_pushed_is_held_as_it_was_sent() {
        use gage_connector::client::Client;
        use gage_connector::collect;
        use gage_connector::config::Config;
        use gage_connector::push::{Pushed, Site};

        const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
        let dir = tempfile::tempdir().unwrap();
        let content = "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n";
        let project = dir.path().join("claude/projects/-home-ada");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(format!("{ID}.jsonl")), content).unwrap();

        let root = dir.path().join("hub");
        let hub = Hub::open(&root, "1.2.3").unwrap();
        let token = hub.issue_token(Some("box")).unwrap();
        let store = Arc::clone(&hub.store);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // It serves until the tests end.
        thread::spawn(move || hub.serve(listener));

        let client = Client::new(&format!("http://{address}"));
        let site = Site::new(&client, &token, "ada@box");
        assert_eq!(site.held().unwrap(), []);
        let spec = format!("claude:{}", dir.path().join("claude").display());
        let source = collect::resolve(&Config::default(), Some(&spec)).unwrap();
        let session = source.sessions().unwrap().remove(0);
        let pushed = site.push(&source, &session, &mut None).unwrap();
        assert!(matches!(pushed, Pushed::Sent(_)), "{pushed:?}");

        let held = site.held().unwrap();
        let [held] = held.as_slice() else {
            panic!("{held:?}");
        };
        assert_eq!((held.id.as_str(), held.size), (ID, content.len() as u64));
        assert_eq!(held.attrs.site, "ada@box");
        assert_eq!(held.attrs.project, "-home-ada");
        // Sent again, nothing is.
        let again = site.push(&source, &session, &mut Some(held.clone()));
        assert!(matches!(again.unwrap(), Pushed::Current));

        // It is under `data`, and reads back as it was written.
        assert!(root.join("data/sessions/claude").join(ID).is_dir());
        let user = gage_store::hub_user();
        let kept = store.session_of(user.id, "claude", ID).unwrap().unwrap();
        let mut read = String::new();
        let mut stored = store.content(user.id, &kept).unwrap();
        io::Read::read_to_string(&mut stored, &mut read).unwrap();
        assert_eq!(read, content);
    }

    #[test]
    fn nothing_is_answered_without_a_token_that_the_hub_issued() {
        let root = tempdir("auth");
        let hub = Hub::open(&root, "1.2.3").unwrap();
        let token = hub.issue_token(None).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // It serves until the tests end.
        thread::spawn(move || hub.serve(listener));
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let status = |method: &str, path: &str, token: Option<&str>| {
            let url = format!("http://{address}{path}");
            let bearer = token.map(|token| format!("Bearer {token}"));
            let answer = match method {
                "GET" => {
                    let request = agent.get(&url);
                    match &bearer {
                        Some(bearer) => request.header("Authorization", bearer).call(),
                        None => request.call(),
                    }
                }
                _ => {
                    let request = agent.post(&url);
                    // What `/v1/query` takes, and what an agent asks `/mcp`.
                    let body = match path {
                        "/mcp" => serde_json::json!({
                            "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {},
                        }),
                        _ => serde_json::json!({"sql": "select 1", "format": "csv"}),
                    };
                    let request = request.header("Accept", "application/json, text/event-stream");
                    match &bearer {
                        Some(bearer) => request.header("Authorization", bearer).send_json(body),
                        None => request.send_json(body),
                    }
                }
            };
            answer.unwrap().status().as_u16()
        };
        for (method, path) in [
            ("GET", "/v1/status"),
            ("GET", "/v1/auth"),
            ("GET", "/v1/sessions"),
            ("POST", "/v1/query"),
            ("POST", "/mcp"),
        ] {
            assert_eq!(status(method, path, None), 401, "{method} {path}");
            assert_eq!(status(method, path, Some("gage_other")), 401, "{path}");
            assert_eq!(status(method, path, Some(&token)), 200, "{method} {path}");
        }
        #[cfg(unix)]
        {
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&root), 0o700);
            assert_eq!(mode(&root.join("secrets/issued")), 0o700);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
