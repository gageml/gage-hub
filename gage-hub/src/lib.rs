//! The hub: where the sessions of a user's computers are kept and queried.
//!
//! A hub is for one user, and runs on a computer of their own. It answers
//! over HTTP at an address of its computer: `/v1/sessions` is what a
//! connector sends sessions to, `/v1/query` is what runs SQL over them, and
//! `/v1/status` is what `gage hub status` asks.
//!
//! Nothing proves who sends a request yet. A hub listens for its own
//! computer alone, so who sends one is a program of that computer.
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
//! `config`, `data`, and `cache` are used so far.

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::{Json, Router};
use gage_query::{Engine, SQLITE_HEAP_BYTES, limit_sqlite_heap, spawn_indexer};
use gage_store::Store;
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use tracing::info;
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
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(LOGGED));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();
}

/// How long the indexer waits without a push before it tries again what
/// failed.
const INDEX_RETRY: Duration = Duration::from_secs(30);

pub struct Hub {
    root: PathBuf,
    version: String,
    store: Arc<Store>,
    engine: Arc<Engine>,
}

impl Hub {
    /// The hub that keeps what it has under `root`, which is made when it
    /// is not there. `version` is that of the program that runs it.
    pub fn open(root: &Path, version: &str) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let store = Arc::new(Store::open(root)?);
        limit_sqlite_heap(SQLITE_HEAP_BYTES);
        let engine = Arc::new(Engine::new(Arc::clone(&store)));
        Ok(Self {
            root: root.to_path_buf(),
            version: version.to_string(),
            store,
            engine,
        })
    }

    fn router(&self) -> Router {
        let (version, root) = (self.version.clone(), self.root.clone());
        let store = Arc::clone(&self.store);
        let status = move || {
            let sessions = store.sessions(&gage_store::hub_user());
            Json(Status {
                version: version.clone(),
                root: root.clone(),
                // A hub that cannot read its sessions still says that it runs.
                sessions: sessions.map_or(0, |sessions| sessions.len()),
            })
        };
        let v1 = Router::new()
            .route("/status", get(move || async move { status() }))
            .merge(gage_store::service(Arc::clone(&self.store)))
            .merge(gage_query::service(Arc::clone(&self.engine)));
        Router::new().nest("/v1", v1)
    }

    /// Answer at `listener` until the program is interrupted.
    pub fn serve(&self, listener: TcpListener) -> io::Result<()> {
        // What tokio listens at does not block.
        listener.set_nonblocking(true)?;
        spawn_indexer(Arc::clone(&self.engine), INDEX_RETRY);
        let router = self.router();
        Runtime::new()?.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            info!(address = %listener.local_addr()?, "listening");
            axum::serve(listener, router)
                .with_graceful_shutdown(interrupted())
                .await
        })
    }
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
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // It serves until the tests end.
        thread::spawn(move || hub.serve(listener));
        let said: Status = ureq::get(format!("http://{address}/v1/status"))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        let expected = Status {
            version: "1.2.3".to_string(),
            root: root.clone(),
            sessions: 0,
        };
        assert_eq!(said, expected);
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
        let store = Arc::clone(&hub.store);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // It serves until the tests end.
        thread::spawn(move || hub.serve(listener));

        let client = Client::new(&format!("http://{address}"));
        let site = Site::new(&client, "ada@box", None);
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
}
