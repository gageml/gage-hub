//! How a connector reaches its hub from another computer.
//!
//! Each of the two has a key, and the public half of it is how it is known.
//! A connector dials its hub by the hub's key, and the hub answers only the
//! keys that it admitted, so nothing is open to a computer that was not
//! paired. All that is sent is encrypted between the two. A connector has
//! the addresses of its hub from the ticket that it joined with.
//!
//! A hub that the other computers cannot reach at any address of its own
//! names a [`Relay`]: a server that both stay connected to, and that
//! passes what one sends to the other. The relay has the keys and the
//! addresses of the two and not what they say, which is encrypted for the
//! other's key before it is sent. The two go on directly when they find
//! that they can.
//!
//! What is carried is HTTP, as a connector speaks it to a hub on its own
//! computer. A hub serves each stream of a connection as it serves a TCP
//! connection, with [`serve`]. A connector listens on its own computer and
//! passes each connection made there to the hub as a stream, with [`pipe`].
//! So an agent, and every command of the connector, has the hub at a local
//! address.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hyper::Request;
use hyper::body::Incoming;
use hyper::header::HeaderValue;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use iroh::endpoint::{Connection, presets};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMode, RelayUrl, SecretKey, Watcher,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tower::ServiceExt;
use tracing::{debug, info, warn};

/// The protocol in which a connector speaks to its hub.
const ALPN: &[u8] = b"gage/1";

/// The protocol in which a computer that has a ticket is paired.
const PAIR_ALPN: &[u8] = b"gage/pair/1";

/// The most that a request to pair, or the answer to one, may hold.
const MAX_PAIRING: usize = 16 * 1024;

/// What a ticket starts with.
const TICKET: &str = "gage-";

/// The header in which a hub is told the key of the computer that a
/// request came from. A hub sets it on each request that it is reached
/// with, so one that a computer sent itself is not what the hub reads.
pub const KEY: &str = "gage-key";

/// The key of a hub or of a site.
#[derive(Clone)]
pub struct Key(SecretKey);

impl Key {
    /// The key kept at `path`, which is made when there is none. The file
    /// is readable by this user alone.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let key = text.trim().parse().map_err(|e| {
                    io::Error::new(ErrorKind::InvalidData, format!("the key is not one: {e}"))
                })?;
                Ok(Self(key))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let key = SecretKey::generate();
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir)?;
                }
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                options.mode(0o600);
                let text: String = key.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
                options.open(path)?.write_all(text.as_bytes())?;
                Ok(Self(key))
            }
            Err(e) => Err(e),
        }
    }

    /// How the holder of the key is known to others.
    pub fn id(&self) -> String {
        self.0.public().to_string()
    }
}

/// A server through which a hub is reached by a computer that cannot
/// reach it directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Relay {
    /// Where the relay is, such as `https://relay.example.com`.
    pub url: String,
    /// What the relay asks of those that it serves, when it asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The UDP port at which the relay tells a computer its own address,
    /// when it is not the one that a relay has unless it is told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
    /// The server that says who the relay serves, when the relay serves
    /// only the computers of those who logged in there, as in
    /// `https://gage.io`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// What a computer that takes a ticket shows that server, so that the
    /// relay serves it before the hub knows its key. Only a ticket has it,
    /// and it is good once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass: Option<String>,
}

impl Relay {
    /// The relay at `url`, which asks for `token` when there is one. The
    /// error is of a `url` that is not one of a relay.
    pub fn new(url: &str, token: Option<String>) -> io::Result<Self> {
        let relay = Self {
            url: url.to_string(),
            token,
            quic_port: None,
            account: None,
            pass: None,
        };
        relay.parsed().map(|_| relay)
    }

    fn parsed(&self) -> io::Result<RelayUrl> {
        let is_web = self.url.starts_with("https://") || self.url.starts_with("http://");
        let url = is_web.then(|| self.url.parse().ok()).flatten();
        url.ok_or_else(|| {
            let why = format!("{} is not the URL of a relay", self.url);
            io::Error::new(ErrorKind::InvalidInput, why)
        })
    }

    /// How an endpoint is told to use this relay and no other.
    fn mode(&self) -> io::Result<RelayMode> {
        let mut config = RelayConfig::from(self.parsed()?);
        if let Some(port) = self.quic_port {
            config.quic = Some(iroh_relay::RelayQuicConfig::new(port));
        }
        if let Some(token) = &self.token {
            config = config.with_auth_token(token.as_str());
        }
        Ok(RelayMode::Custom(config.into()))
    }
}

/// Where a hub is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubAddr {
    /// How the hub is known: the public half of its key.
    pub id: String,
    /// The addresses at which it may be reached.
    pub addrs: Vec<SocketAddr>,
    /// The relay through which it is reached when it is at none of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<Relay>,
}

impl HubAddr {
    fn endpoint(&self) -> io::Result<EndpointAddr> {
        let id: EndpointId = self.id.parse().map_err(|e| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("the hub's id is not one: {e}"),
            )
        })?;
        let mut addr = EndpointAddr::new(id);
        if let Some(relay) = &self.relay {
            addr = addr.with_relay_url(relay.parsed()?);
        }
        Ok(self
            .addrs
            .iter()
            .fold(addr, |addr, ip| addr.with_ip_addr(*ip)))
    }
}

/// How a hub stands with its relay.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Relayed {
    /// Whether the hub is connected to the relay, and so is reached
    /// through it.
    pub is_connected: bool,
    /// Why it is not, once the relay was tried.
    pub problem: Option<String>,
}

/// What a computer needs to join a hub: where the hub is, and a code that
/// the hub takes once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ticket {
    pub hub: HubAddr,
    pub code: String,
}

impl Ticket {
    /// The ticket as the user copies it from one computer to another.
    pub fn encode(&self) -> String {
        // A ticket has nothing that does not have a JSON form.
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!("{TICKET}{}", URL_SAFE_NO_PAD.encode(json))
    }

    /// The ticket that `text` is. The error says that it is none, and not
    /// why: what a user copied in part is of no use to them in detail.
    pub fn decode(text: &str) -> Result<Self, String> {
        let encoded = text.trim().strip_prefix(TICKET);
        let json = encoded.and_then(|encoded| URL_SAFE_NO_PAD.decode(encoded).ok());
        json.and_then(|json| serde_json::from_slice(&json).ok())
            .ok_or_else(|| "this is not a ticket".to_string())
    }
}

/// What a computer says of itself when it asks to be paired.
#[derive(Debug, Serialize, Deserialize)]
pub struct PairRequest {
    /// The code of the ticket.
    pub code: String,
    /// What the computer is called.
    pub name: Option<String>,
    /// What the site on the computer is known by whatever it is called.
    #[serde(default)]
    pub site_id: Option<String>,
}

/// What a hub answers a request to pair with.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairReply {
    /// The computer is admitted. `secret` is what its connector sends with
    /// each request from then on, and `login` what its user is called.
    Paired { secret: String, login: String },
    /// Why it is not.
    Refused(String),
}

/// What a hub knows of the computers that may reach it.
pub trait Admission: Send + Sync + 'static {
    /// Whether the computer with the key `id` was paired.
    fn is_admitted(&self, id: &str) -> bool;

    /// Pair the computer with the key `id`, when its request has a code
    /// that is good.
    fn pair(&self, id: &str, request: PairRequest) -> PairReply;
}

/// Be reachable as the hub with `key` at the UDP `port`, and through
/// `relay` when there is one, and answer the computers that `admission`
/// admits with `service`. A hub with no `port` listens at none, and is
/// reached through its relay alone, which it then has to have. `listening` is told where the hub is once it is,
/// and `relayed` how the hub stands with its relay whenever that changes.
/// This returns when the hub can no longer be reached, or once `ended` is
/// done, which is how the hub is told to end.
#[expect(
    clippy::too_many_arguments,
    reason = "each is one thing that a hub has"
)]
pub async fn serve(
    key: Key,
    port: Option<u16>,
    relay: Option<Relay>,
    service: Router,
    admission: Arc<dyn Admission>,
    listening: impl FnOnce(HubAddr),
    relayed: impl Fn(Relayed) + Send + 'static,
    ended: impl Future<Output = ()>,
) -> io::Result<()> {
    let builder = builder(&key, relay.as_ref())?.alpns(vec![ALPN.to_vec(), PAIR_ALPN.to_vec()]);
    let builder = match port {
        Some(port) => builder
            .bind_addr(SocketAddr::from(([0, 0, 0, 0], port)))
            .map_err(io::Error::other)?,
        None if relay.is_none() => {
            let why = "a hub that listens at no port needs a relay";
            return Err(io::Error::new(ErrorKind::InvalidInput, why));
        }
        // No socket is bound, so nothing is sent but through the relay.
        None => builder.clear_ip_transports(),
    };
    let endpoint = builder.bind().await.map_err(io::Error::other)?;
    listening(HubAddr {
        id: key.id(),
        addrs: reachable_at(&endpoint),
        relay: relay.clone(),
    });
    if relay.is_some() {
        tokio::spawn(watch_relay(&endpoint, relayed));
    }
    tokio::pin!(ended);
    loop {
        let incoming = tokio::select! {
            incoming = endpoint.accept() => incoming,
            () = &mut ended => None,
        };
        let Some(incoming) = incoming else {
            break;
        };
        let (service, admission) = (service.clone(), Arc::clone(&admission));
        tokio::spawn(async move {
            let connection = match incoming.await {
                Ok(connection) => connection,
                Err(e) => return debug!("a connection was not made: {e}"),
            };
            let id = connection.remote_id().to_string();
            if connection.alpn() == PAIR_ALPN {
                if let Err(e) = pair(&connection, &id, admission.as_ref()).await {
                    warn!(id, "pairing failed: {e}");
                }
            } else if admission.is_admitted(&id) {
                serve_streams(connection, service, &id).await;
            } else {
                warn!(id, "refused a computer that is not paired");
                refuse(&connection).await;
                connection.close(1u32.into(), b"not paired");
            }
        });
    }
    endpoint.close().await;
    Ok(())
}

/// What an endpoint with `key` is built from. It uses `relay` when there
/// is one, and else none.
fn builder(key: &Key, relay: Option<&Relay>) -> io::Result<iroh::endpoint::Builder> {
    let builder = Endpoint::builder(presets::Minimal).secret_key(key.0.clone());
    // The relay of a test has a certificate that it made for itself.
    #[cfg(test)]
    let builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
    match relay {
        Some(relay) => Ok(builder.relay_mode(relay.mode()?)),
        None => Ok(builder),
    }
}

/// Tell `relayed` how `endpoint` stands with its relay, now and whenever
/// that changes, for as long as there is the endpoint.
fn watch_relay(
    endpoint: &Endpoint,
    relayed: impl Fn(Relayed) + Send + 'static,
) -> impl Future<Output = ()> + Send + 'static {
    let mut watcher = endpoint.home_relay_status();
    async move {
        let mut status = watcher.get();
        let mut told = None;
        loop {
            let now = Relayed {
                is_connected: status.iter().any(iroh::endpoint::RelayStatus::is_connected),
                problem: status.iter().find_map(|relay| {
                    let denied = relay.auth_denied_reason();
                    let denied = denied.map(|why| format!("the relay refused this hub: {why}"));
                    denied.or_else(|| relay.last_error().map(ToString::to_string))
                }),
            };
            if told.as_ref() != Some(&now) {
                match &now.problem {
                    _ if now.is_connected => info!("connected to the relay"),
                    Some(problem) => warn!("not connected to the relay: {problem}"),
                    None => {}
                }
                relayed(now.clone());
                told = Some(now);
            }
            match watcher.updated().await {
                Ok(next) => status = next,
                Err(_) => return,
            }
        }
    }
}

/// The addresses of the sockets of `endpoint` at which another computer
/// can reach it. A socket that is bound to every address of this computer
/// is reached at each of them.
fn reachable_at(endpoint: &Endpoint) -> Vec<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = endpoint.addr().ip_addrs().copied().collect();
    for socket in endpoint.bound_sockets() {
        if !socket.ip().is_unspecified() && !addrs.contains(&socket) {
            addrs.push(socket);
        }
    }
    // What is on this computer reaches it here, whatever else there is.
    let port = endpoint.bound_sockets().first().map(SocketAddr::port);
    if let Some(port) = port {
        let local = SocketAddr::from(([127, 0, 0, 1], port));
        if !addrs.contains(&local) {
            addrs.push(local);
        }
    }
    addrs
}

/// Serve each stream that the computer with the key `id` opens as a
/// connection of HTTP, until the computer is gone. Each request says in
/// [`KEY`] whose it is.
async fn serve_streams(connection: Connection, service: Router, id: &str) {
    let Ok(key) = HeaderValue::from_str(id) else {
        return;
    };
    while let Ok((send, receive)) = connection.accept_bi().await {
        let key = key.clone();
        let service = service
            .clone()
            .map_request(move |mut request: Request<Incoming>| {
                request.headers_mut().insert(KEY, key.clone());
                request
            });
        let service = TowerToHyperService::new(service);
        tokio::spawn(async move {
            let io = TokioIo::new(tokio::io::join(receive, send));
            if let Err(e) = http1::Builder::new().serve_connection(io, service).await {
                debug!("a stream ended early: {e}");
            }
        });
    }
}

/// How many requests of a computer that is not paired are answered before
/// it is left, and how long each is waited for.
const REFUSALS: usize = 4;
const REFUSAL_WAIT: Duration = Duration::from_secs(5);

/// What a computer that is not paired is told, whatever it asks.
const NOT_PAIRED: &str = "This computer is not joined to the hub, or was removed from it. \
                          Tell the user this, and that running `gage join` with a new ticket \
                          joins it.";

/// [`NOT_PAIRED`] as a whole answer of HTTP, so that the program that
/// asked says why it has no answer of the hub.
fn not_paired() -> String {
    format!(
        "HTTP/1.1 401 Unauthorized\r\ncontent-type: text/plain; charset=utf-8\r\n\
         connection: close\r\ncontent-length: {}\r\n\r\n{NOT_PAIRED}",
        NOT_PAIRED.len()
    )
}

/// Tell a computer that is not paired so, in answer to its first requests.
/// Nothing that it sends is read.
async fn refuse(connection: &Connection) {
    for _ in 0..REFUSALS {
        let accepted = tokio::time::timeout(REFUSAL_WAIT, connection.accept_bi()).await;
        let Ok(Ok((mut send, _receive))) = accepted else {
            return;
        };
        let sent = send.write_all(not_paired().as_bytes()).await;
        if sent.is_err() || send.finish().is_err() || send.stopped().await.is_err() {
            return;
        }
    }
}

/// Answer the one request of a computer that asks to be paired.
async fn pair(connection: &Connection, id: &str, admission: &dyn Admission) -> io::Result<()> {
    let (mut send, mut receive) = connection.accept_bi().await.map_err(io::Error::other)?;
    let request = receive
        .read_to_end(MAX_PAIRING)
        .await
        .map_err(io::Error::other)?;
    let reply = match serde_json::from_slice(&request) {
        Ok(request) => admission.pair(id, request),
        Err(_) => PairReply::Refused("the request is not one to pair".to_string()),
    };
    if matches!(reply, PairReply::Paired { .. }) {
        info!(id, "paired a computer");
    }
    send.write_all(&serde_json::to_vec(&reply)?).await?;
    send.finish().map_err(io::Error::other)?;
    // The answer is sent before the connection is given up.
    connection.closed().await;
    Ok(())
}

/// Ask the hub of `ticket` to pair the computer with `key`, which is
/// called `name`.
pub async fn join(
    key: &Key,
    ticket: &Ticket,
    name: Option<String>,
    site_id: Option<String>,
) -> io::Result<PairReply> {
    let endpoint = dialing(key, ticket.hub.relay.as_ref()).await?;
    let connection = endpoint
        .connect(ticket.hub.endpoint()?, PAIR_ALPN)
        .await
        .map_err(io::Error::other)?;
    let (mut send, mut receive) = connection.open_bi().await.map_err(io::Error::other)?;
    let request = PairRequest {
        code: ticket.code.clone(),
        name,
        site_id,
    };
    send.write_all(&serde_json::to_vec(&request)?).await?;
    send.finish().map_err(io::Error::other)?;
    let reply = receive
        .read_to_end(MAX_PAIRING)
        .await
        .map_err(io::Error::other)?;
    connection.close(0u32.into(), b"done");
    endpoint.close().await;
    Ok(serde_json::from_slice(&reply)?)
}

/// Pass each connection made to `listener` to `hub` as a stream, as the
/// computer with `key`. The hub is dialed when the first connection is
/// made, and again when it was lost. This returns when the listener fails,
/// or once `ended` is done, which is how the pipe is told to end.
pub async fn pipe(
    key: Key,
    hub: HubAddr,
    listener: TcpListener,
    ended: impl Future<Output = ()>,
) -> io::Result<()> {
    let endpoint = dialing(&key, hub.relay.as_ref()).await?;
    let link = Arc::new(Link {
        endpoint,
        hub: hub.endpoint()?,
        connection: Mutex::new(None),
    });
    tokio::pin!(ended);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = &mut ended => break,
        };
        let (local, _) = accepted?;
        let link = Arc::clone(&link);
        tokio::spawn(async move {
            if let Err(e) = link.carry(local).await {
                warn!("a request did not reach the hub: {e}");
            }
        });
    }
    // The hub is told that this computer is gone, and does not wait to
    // find it so.
    link.endpoint.close().await;
    Ok(())
}

/// An endpoint that dials and is not dialed. It dials through `relay`
/// what it cannot reach directly, when there is one.
async fn dialing(key: &Key, relay: Option<&Relay>) -> io::Result<Endpoint> {
    builder(key, relay)?.bind().await.map_err(io::Error::other)
}

/// The connection of a connector to its hub.
struct Link {
    endpoint: Endpoint,
    hub: EndpointAddr,
    /// The connection, once the hub was reached. One that was lost is
    /// found to be when a stream cannot be opened on it.
    connection: Mutex<Option<Connection>>,
}

impl Link {
    /// Carry what `local` sends to the hub and what the hub answers back,
    /// until either is done.
    async fn carry(&self, mut local: TcpStream) -> io::Result<()> {
        let (send, receive) = self.open().await?;
        let mut remote = tokio::io::join(receive, send);
        tokio::io::copy_bidirectional(&mut local, &mut remote).await?;
        // The hub is told that nothing more comes, as the copy only tells
        // it when the local side said so first.
        remote.shutdown().await
    }

    /// Open a stream to the hub, on the connection there is or on a new
    /// one when that was lost.
    async fn open(&self) -> io::Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream)> {
        let mut connection = self.connection.lock().await;
        if let Some(open) = connection.as_ref()
            && let Ok(stream) = open.open_bi().await
        {
            return Ok(stream);
        }
        let dialed = self
            .endpoint
            .connect(self.hub.clone(), ALPN)
            .await
            .map_err(|e| io::Error::new(ErrorKind::NotConnected, e.to_string()))?;
        let stream = dialed.open_bi().await.map_err(io::Error::other)?;
        *connection = Some(dialed);
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex as StdMutex;

    use axum::routing::get;

    use super::*;

    /// Admits the computers that came with the one code.
    #[derive(Default)]
    struct OneCode {
        admitted: StdMutex<HashSet<String>>,
    }

    impl Admission for OneCode {
        fn is_admitted(&self, id: &str) -> bool {
            self.admitted.lock().unwrap().contains(id)
        }

        fn pair(&self, id: &str, request: PairRequest) -> PairReply {
            if request.code != "the-code" {
                return PairReply::Refused("the code is not good".to_string());
            }
            self.admitted.lock().unwrap().insert(id.to_string());
            PairReply::Paired {
                secret: format!("secret of {}", request.name.unwrap_or_default()),
                login: "local".to_string(),
            }
        }
    }

    fn key(dir: &Path, name: &str) -> Key {
        Key::load_or_create(&dir.join(name)).unwrap()
    }

    /// A hub that says hello, and where it is.
    async fn hub(dir: &Path) -> HubAddr {
        hub_with(dir, None).await.0
    }

    /// A hub that says hello and uses `relay`: where it is, and how it
    /// stands with the relay.
    async fn hub_with(
        dir: &Path,
        relay: Option<Relay>,
    ) -> (HubAddr, tokio::sync::watch::Receiver<Relayed>) {
        hub_at(dir, Some(0), relay).await
    }

    /// The same, at the UDP `port`, or at none.
    async fn hub_at(
        dir: &Path,
        port: Option<u16>,
        relay: Option<Relay>,
    ) -> (HubAddr, tokio::sync::watch::Receiver<Relayed>) {
        let (told, listening) = tokio::sync::oneshot::channel();
        let (stands, relayed) = tokio::sync::watch::channel(Relayed::default());
        let service = Router::new().route(
            "/hello",
            get(|headers: axum::http::HeaderMap| async move {
                let key = headers.get(KEY).and_then(|key| key.to_str().ok());
                format!("hello {}", key.unwrap_or("nobody"))
            }),
        );
        let hub_key = key(dir, "hub");
        tokio::spawn(async move {
            let admission = Arc::new(OneCode::default());
            let listening = |addr| told.send(addr).unwrap();
            let relayed = move |now| drop(stands.send(now));
            let never = std::future::pending();
            serve(
                hub_key, port, relay, service, admission, listening, relayed, never,
            )
            .await
        });
        (listening.await.unwrap(), relayed)
    }

    /// What a request through a pipe of the computer with `key` gets.
    async fn ask(key: Key, hub: HubAddr) -> Result<String, String> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hello", listener.local_addr().unwrap());
        tokio::spawn(pipe(key, hub, listener, std::future::pending()));
        let asked = tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(10)))
                .build()
                .into();
            let mut response = agent.get(&url).call().map_err(|e| e.to_string())?;
            response
                .body_mut()
                .read_to_string()
                .map_err(|e| e.to_string())
        });
        asked.await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_paired_computer_reaches_the_hub_and_another_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path()).await;
        let site = key(dir.path(), "site");
        // The key is kept, and is the same when it is read again.
        assert_eq!(site.id(), key(dir.path(), "site").id());

        let ticket = |code: &str| Ticket {
            hub: hub.clone(),
            code: code.to_string(),
        };
        let copied = Ticket::decode(&ticket("the-code").encode()).unwrap();
        assert_eq!(copied, ticket("the-code"));
        assert!(Ticket::decode("gage-nonsense").is_err());

        let refused = join(&site, &ticket("another"), None, None).await.unwrap();
        assert!(matches!(refused, PairReply::Refused(_)));
        let not_yet = ask(site.clone(), hub.clone()).await.unwrap_err();
        assert!(not_yet.contains("401"), "{not_yet}");

        let paired = join(&site, &copied, Some("box".to_string()), None)
            .await
            .unwrap();
        let PairReply::Paired { secret, .. } = paired else {
            panic!("not paired: {paired:?}");
        };
        assert_eq!(secret, "secret of box");
        // The hub is told whose request it is.
        let hello = format!("hello {}", site.id());
        assert_eq!(ask(site, hub.clone()).await.unwrap(), hello);

        // A computer that never joined is told so.
        let stranger = key(dir.path(), "stranger");
        let refused = ask(stranger, hub).await.unwrap_err();
        assert!(refused.contains("401"), "{refused}");
    }

    /// A relay on this computer, which is there for as long as what is
    /// returned with it is kept.
    async fn relay() -> (Relay, iroh_relay::server::Server) {
        let (_, url, server) = iroh::test_utils::run_relay_server().await.unwrap();
        let relay = Relay {
            url: url.to_string(),
            token: None,
            quic_port: server.quic_addr().map(|addr| addr.port()),
            account: None,
            pass: None,
        };
        (relay, server)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hub_that_listens_at_no_port_is_reached_by_its_relay() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, _server) = relay().await;
        let (hub, mut relayed) = hub_at(dir.path(), None, Some(relay)).await;
        // It says nowhere that it is but the relay.
        assert!(hub.addrs.is_empty());
        let connected = relayed.wait_for(|relayed| relayed.is_connected);
        tokio::time::timeout(Duration::from_secs(10), connected)
            .await
            .expect("the hub did not connect to the relay")
            .unwrap();

        let ticket = Ticket {
            hub,
            code: "the-code".to_string(),
        };
        let site = key(dir.path(), "site");
        let paired = join(&site, &ticket, None, None).await.unwrap();
        assert!(matches!(paired, PairReply::Paired { .. }), "{paired:?}");
        let hello = format!("hello {}", site.id());
        assert_eq!(ask(site, ticket.hub).await.unwrap(), hello);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hub_that_listens_at_no_port_needs_a_relay() {
        let dir = tempfile::tempdir().unwrap();
        let admission = Arc::new(OneCode::default());
        let served = serve(
            key(dir.path(), "hub"),
            None,
            None,
            Router::new(),
            admission,
            |_| {},
            |_| {},
            std::future::pending(),
        );
        let refused = served.await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_computer_that_has_no_address_of_the_hub_reaches_it_by_its_relay() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, _server) = relay().await;
        let (mut hub, mut relayed) = hub_with(dir.path(), Some(relay.clone())).await;
        assert_eq!(hub.relay, Some(relay));
        let connected = relayed.wait_for(|relayed| relayed.is_connected);
        tokio::time::timeout(Duration::from_secs(10), connected)
            .await
            .expect("the hub did not connect to the relay")
            .unwrap();

        // The ticket says where the relay is, and nowhere that the hub is.
        hub.addrs.clear();
        let ticket = Ticket {
            hub,
            code: "the-code".to_string(),
        };
        let ticket = Ticket::decode(&ticket.encode()).unwrap();
        assert!(ticket.hub.addrs.is_empty());

        let site = key(dir.path(), "site");
        let paired = join(&site, &ticket, None, None).await.unwrap();
        assert!(matches!(paired, PairReply::Paired { .. }), "{paired:?}");
        let hello = format!("hello {}", site.id());
        assert_eq!(ask(site, ticket.hub.clone()).await.unwrap(), hello);

        // Without the relay there is no way to the hub.
        let lost = HubAddr {
            relay: None,
            ..ticket.hub
        };
        assert!(ask(key(dir.path(), "site"), lost).await.is_err());
    }

    #[test]
    fn a_ticket_made_before_there_were_relays_is_read() {
        let json = r#"{"hub":{"id":"ab","addrs":["127.0.0.1:7433"]},"code":"the-code"}"#;
        let ticket = Ticket::decode(&format!("{TICKET}{}", URL_SAFE_NO_PAD.encode(json))).unwrap();
        assert_eq!(ticket.hub.relay, None);
        // And one without a relay is written as it was then.
        assert_eq!(serde_json::to_string(&ticket).unwrap(), json);
    }

    #[test]
    fn a_ticket_made_before_a_relay_had_accounts_is_read() {
        let json = r#"{"hub":{"id":"ab","addrs":[],"relay":{"url":"https://relay.example.com","token":"t"}},"code":"the-code"}"#;
        let ticket = Ticket::decode(&format!("{TICKET}{}", URL_SAFE_NO_PAD.encode(json))).unwrap();
        let relay = ticket.hub.relay.clone().unwrap();
        assert_eq!((relay.account, relay.pass), (None, None));
        // And one of a relay without accounts is written as it was then.
        assert_eq!(serde_json::to_string(&ticket).unwrap(), json);
    }

    #[test]
    fn what_is_not_the_url_of_a_relay_is_refused() {
        assert!(Relay::new("https://relay.example.com", None).is_ok());
        assert!(Relay::new("relay.example.com", None).is_err());
        assert!(Relay::new("ftp://relay.example.com", None).is_err());
    }
}
