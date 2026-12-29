//! The link of this computer to a hub on another computer.
//!
//! A computer that joined a hub reaches it at an address of its own: a
//! pipe listens there and carries each request to the hub (see `gage-net`).
//! So the connector, the commands, and the agents all have the hub where
//! they would have one that runs here, and the token that the hub issued
//! is sent as it is to any hub.
//!
//! The connector keeps the pipe for as long as it runs, which is what the
//! agents rely on. A command that finds no pipe has one of its own while it
//! runs.

use std::fs;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::Context;
use gage_connector::credential;
use gage_connector::site;
use gage_net::{HubAddr, Key};
use serde::{Deserialize, Serialize};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

/// How often a connector that found the address of the pipe taken looks
/// whether it is free. A command had it, and ends soon. Until then what
/// the connector sends is not carried.
const RETRY: Duration = Duration::from_millis(100);

/// How long the hub is given to hear that this computer is gone.
const CLOSE_TIME: Duration = Duration::from_secs(1);

/// What ends the pipe of this program, and what says that it has ended.
static PIPE: Mutex<Option<(oneshot::Sender<()>, mpsc::Receiver<()>)>> = Mutex::new(None);

/// End the pipe of this program, when it has one, and tell the hub that
/// this computer is gone. A program that ends without this leaves the hub
/// to find that so.
pub fn close() {
    let pipe = PIPE.lock().ok().and_then(|mut pipe| pipe.take());
    if let Some((end, ended)) = pipe {
        let _told: Result<(), ()> = end.send(());
        let _ended: Result<(), mpsc::RecvTimeoutError> = ended.recv_timeout(CLOSE_TIME);
    }
}

/// The hub that this computer joined.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Joined {
    pub hub: HubAddr,
    /// The port of this computer at which the pipe to the hub listens.
    pub port: u16,
}

impl Joined {
    /// The hub that this computer joined, or `None` when it joined none.
    pub fn load() -> io::Result<Option<Self>> {
        match fs::read(path()) {
            Ok(json) => Ok(Some(serde_json::from_slice(&json)?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            site::create_private_dir(&site::root())?;
            fs::create_dir_all(dir)?;
        }
        // The file is this user's alone, and is made anew to be so.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        credential::write_private(&path, &serde_json::to_string_pretty(self)?)
    }

    /// Forget the hub that this computer joined, when it joined one.
    pub fn remove() -> io::Result<()> {
        match fs::remove_file(path()) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Where the hub is for what runs on this computer.
    pub fn url(&self) -> String {
        format!("http://{}", self.address())
    }

    pub fn address(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.port))
    }
}

/// Where the hub that this computer joined is recorded.
fn path() -> PathBuf {
    site::root().join("config").join("hub.json")
}

/// The key of this computer, which is made when it has none.
pub fn key() -> io::Result<Key> {
    site::create_private_dir(&site::root())?;
    Key::load_or_create(&site::root().join("secrets").join("key"))
}

/// A port of this computer that nothing listens on now.
pub fn free_port() -> io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Have the pipe to the hub that this computer joined, when it joined one,
/// for as long as this program runs. A pipe that another program has is
/// left to it. With `keep`, this program takes the pipe once the other
/// ended, as the connector does.
pub fn start(keep: bool) -> anyhow::Result<()> {
    let Some(joined) = Joined::load().context("reading the hub that was joined")? else {
        return Ok(());
    };
    let key = key().context("reading the key of this computer")?;
    let listener = match TcpListener::bind(joined.address()) {
        Ok(listener) => Some(listener),
        Err(e) if e.kind() == ErrorKind::AddrInUse => None,
        Err(e) => return Err(e).context(format!("listening on {}", joined.address())),
    };
    if listener.is_none() && !keep {
        return Ok(());
    }
    let runtime = Runtime::new().context("starting the pipe to the hub")?;
    let (end, is_ended) = oneshot::channel::<()>();
    let (done, ended) = mpsc::channel();
    if let Ok(mut pipe) = PIPE.lock() {
        *pipe = Some((end, ended));
    }
    thread::Builder::new()
        .name("pipe".to_string())
        .spawn(move || {
            let listener = listener.unwrap_or_else(|| wait_for(joined.address()));
            let piped = runtime.block_on(async {
                listener.set_nonblocking(true)?;
                let listener = tokio::net::TcpListener::from_std(listener)?;
                // It ends when it is told to, or when nothing can tell it.
                let is_ended = async move { drop(is_ended.await) };
                gage_net::pipe(key, joined.hub, listener, is_ended).await
            });
            if let Err(e) = piped {
                eprintln!("gage: the pipe to the hub ended: {e}");
            }
            // Nobody waits when the program has ended.
            let _waited: Result<(), mpsc::SendError<()>> = done.send(());
        })
        .context("starting the pipe to the hub")?;
    Ok(())
}

/// Wait until `address` can be listened on.
fn wait_for(address: SocketAddr) -> TcpListener {
    loop {
        if let Ok(listener) = TcpListener::bind(address) {
            return listener;
        }
        thread::sleep(RETRY);
    }
}
