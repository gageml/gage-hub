//! The hub: where the sessions of a user's computers are kept and queried.
//!
//! A hub is for one user, and runs on a computer of their own. It answers
//! over HTTP at an address of its computer. So far it only says that it is
//! there: `/v1/status` is what `gage hub status` asks.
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
//! Only `config` is used so far.

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;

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

pub struct Hub {
    root: PathBuf,
    version: String,
}

impl Hub {
    /// The hub that keeps what it has under `root`, which is made when it
    /// is not there. `version` is that of the program that runs it.
    pub fn open(root: &Path, version: &str) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
            version: version.to_string(),
        })
    }

    fn router(&self) -> Router {
        let status = Status {
            version: self.version.clone(),
            root: self.root.clone(),
        };
        Router::new().route("/v1/status", get(move || async move { Json(status) }))
    }

    /// Answer at `listener` until the program is interrupted.
    pub fn serve(&self, listener: TcpListener) -> io::Result<()> {
        // What tokio listens at does not block.
        listener.set_nonblocking(true)?;
        let router = self.router();
        Runtime::new()?.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener)?;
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
        };
        assert_eq!(said, expected);
        fs::remove_dir_all(root).unwrap();
    }
}
