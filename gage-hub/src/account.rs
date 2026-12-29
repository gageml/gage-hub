//! The login of a hub at a server whose relay serves only the computers of
//! those who logged in there, as gage.io does.
//!
//! The user logs the hub in once, through a browser. From then on the hub
//! says at that server which computers it has: itself, and those that
//! joined it. The relay asks the server about each computer that connects
//! to it, and serves those alone.
//!
//! A computer that takes a ticket has to reach the hub through the relay
//! before the hub knows its key. So a ticket of such a hub has a pass that
//! the hub got from the server, and the computer shows the pass with its
//! key before it joins.
//!
//! The login is kept in `secrets/account.json` under where the hub keeps
//! the rest (see [`crate::net`]). The sessions of the user stay on the hub:
//! the server is told keys and the names of computers, and no sessions.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::Duration;

use gage_net::Relay;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::net;

/// The server that a hub logs in at unless it is told another.
pub const SERVER: &str = "https://gage.io";

/// How often a hub that runs says which computers it has. What it says
/// when one joins is said at once, so this is for what was missed.
const TELL_EVERY: Duration = Duration::from_secs(10 * 60);

/// How long the server has to answer.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The login of a hub at a server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    /// Where the server is, as in `https://gage.io`, with no slash at the
    /// end.
    pub server: String,
    /// What the hub sends with each request.
    pub secret: String,
    /// What the user is called there.
    pub login: String,
    /// What the computer of the hub is called.
    pub name: String,
}

/// Why the server did not take what a hub said.
#[derive(Debug)]
pub enum Problem {
    /// The login of the hub is no longer good, as after its user removed
    /// the hub at the server.
    NotLoggedIn,
    /// The server has no relay.
    NoRelay,
    /// The server refused, and said why.
    Refused(String),
    /// The server did not answer, or what the hub keeps could not be read
    /// or written.
    Failed(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotLoggedIn => write!(f, "the login of the hub is no longer good"),
            Self::NoRelay => write!(f, "the server has no relay"),
            Self::Refused(why) | Self::Failed(why) => write!(f, "{why}"),
        }
    }
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

fn path(root: &Path) -> std::path::PathBuf {
    root.join("secrets").join("account.json")
}

/// The login of the hub that keeps its files under `root`. `None` is a hub
/// that is logged in nowhere.
pub fn account(root: &Path) -> Option<Account> {
    let json = fs::read(path(root)).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Keep the login of the hub, so that this user alone reads it.
pub fn keep(root: &Path, account: &Account) -> io::Result<()> {
    net::write_private(&path(root), &serde_json::to_vec(account)?)
}

/// Forget the login of the hub, and the relay that it had by that login.
/// Returns the login, when there was one.
pub fn forget(root: &Path) -> io::Result<Option<Account>> {
    let account = account(root);
    match fs::remove_file(path(root)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if net::relay(root).is_some_and(|relay| relay.account.is_some()) {
        net::keep_relay(root, None)?;
    }
    Ok(account)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .http_status_as_error(false)
        .user_agent(concat!("gage/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// What the server answered other than that it did as asked.
fn problem(response: &mut ureq::http::Response<ureq::Body>) -> Problem {
    let status = response.status().as_u16();
    let said = response.body_mut().read_to_string().unwrap_or_default();
    match status {
        401 => Problem::NotLoggedIn,
        404 => Problem::NoRelay,
        400 | 403 | 429 if !said.is_empty() => Problem::Refused(said),
        _ => Problem::Failed(format!("the server answered {status}")),
    }
}

#[derive(Serialize)]
struct Computer {
    key: String,
    name: String,
}

#[derive(Serialize)]
struct Keys {
    hub: Computer,
    sites: Vec<Computer>,
}

#[derive(Deserialize)]
struct RelayAt {
    url: String,
}

/// Say at the server which computers the hub under `root` has, and keep
/// the relay that the server names as the one that the hub uses.
///
/// Returns the relay, and whether it is another than the hub was told to
/// use before, which a hub that runs uses only once it is restarted.
/// `None` is a hub that is logged in nowhere.
pub fn tell(root: &Path) -> Result<Option<(Relay, bool)>, Problem> {
    let Some(account) = account(root) else {
        return Ok(None);
    };
    // The computer of the hub is a site too, when the hub copies its
    // sessions.
    let sites = net::own_site(root).into_iter().chain(net::joined(root)?);
    let sites = sites.map(|site| Computer {
        key: site.key,
        name: site.name,
    });
    let keys = Keys {
        hub: Computer {
            key: net::key(root)?.id(),
            name: account.name.clone(),
        },
        sites: sites.collect(),
    };
    let url = format!("{}/v1/relay/keys", account.server);
    let mut response = agent()
        .put(&url)
        .header("Authorization", format!("Bearer {}", account.secret))
        .send_json(&keys)
        .map_err(|e| Problem::Failed(format!("{} did not answer: {e}", account.server)))?;
    if response.status().as_u16() != 200 {
        return Err(problem(&mut response));
    }
    let at: RelayAt = response
        .body_mut()
        .read_json()
        .map_err(|e| Problem::Failed(format!("the answer of the server was not read: {e}")))?;
    let mut relay = Relay::new(&at.url, None)?;
    relay.account = Some(account.server);
    let earlier = net::relay(root);
    let is_new = earlier.as_ref() != Some(&relay);
    if is_new {
        net::keep_relay(root, Some(&relay))?;
    }
    Ok(Some((relay, is_new)))
}

/// Say which computers the hub under `root` has without waiting for the
/// server, as when one just joined. A hub that is logged in nowhere says
/// nothing.
pub fn tell_soon(root: &Path) {
    if account(root).is_none() {
        return;
    }
    let root = root.to_path_buf();
    thread::spawn(move || tell_and_log(&root));
}

/// Say which computers the hub under `root` has, now and from time to
/// time, for as long as the process runs. A hub that is logged in nowhere
/// says nothing, and one that logs in later says so itself.
pub fn keep_told(root: &Path) {
    let root = root.to_path_buf();
    thread::spawn(move || {
        loop {
            tell_and_log(&root);
            thread::sleep(TELL_EVERY);
        }
    });
}

fn tell_and_log(root: &Path) {
    match tell(root) {
        Ok(Some((relay, true))) => {
            info!("relay changed to {}; restart the hub to apply", relay.url);
        }
        Ok(_) => {}
        Err(Problem::NotLoggedIn) => {
            warn!("relay login is no longer valid. Run 'gage hub relay login'")
        }
        Err(e) => warn!("relay server not updated with hub sites: {e}"),
    }
}

#[derive(Deserialize)]
struct Pass {
    pass: String,
}

/// A pass for a ticket of the hub under `root`, from the server that the
/// hub is logged in at. `None` is a hub that is logged in nowhere, whose
/// tickets need none.
pub fn pass(root: &Path) -> Result<Option<String>, Problem> {
    let Some(account) = account(root) else {
        return Ok(None);
    };
    let url = format!("{}/v1/relay/passes", account.server);
    let mut response = agent()
        .post(&url)
        .header("Authorization", format!("Bearer {}", account.secret))
        .send_empty()
        .map_err(|e| Problem::Failed(format!("{} did not answer: {e}", account.server)))?;
    if response.status().as_u16() != 200 {
        return Err(problem(&mut response));
    }
    let pass: Pass = response
        .body_mut()
        .read_json()
        .map_err(|e| Problem::Failed(format!("the answer of the server was not read: {e}")))?;
    Ok(Some(pass.pass))
}

#[derive(Serialize)]
struct Admit<'a> {
    pass: &'a str,
    key: &'a str,
    name: &'a str,
}

/// Have `relay` serve the computer with `key`, which is called `name` and
/// is about to join a hub with a ticket that has `relay`. A relay that
/// serves anyone, or anyone with its token, is asked nothing.
///
/// The error is of a ticket whose pass is not good: it was used, or it has
/// expired.
pub fn show_pass(relay: &Relay, key: &str, name: &str) -> Result<(), Problem> {
    let (Some(server), Some(pass)) = (&relay.account, &relay.pass) else {
        return Ok(());
    };
    let url = format!("{}/v1/relay/admit", server.trim_end_matches('/'));
    let mut response = agent()
        .post(&url)
        .send_json(Admit { pass, key, name })
        .map_err(|e| Problem::Failed(format!("{server} did not answer: {e}")))?;
    match response.status().as_u16() {
        204 => Ok(()),
        403 => Err(Problem::Refused("ticket is used or expired".to_string())),
        _ => Err(problem(&mut response)),
    }
}

#[derive(Serialize)]
struct Claim<'a> {
    code: &'a str,
    verifier: &'a str,
}

#[derive(Deserialize)]
struct LoggedIn {
    login: String,
    secret: String,
}

/// Claim the login that the user approved in a browser at `server`, with
/// the `code` that the browser brought and the `verifier` that only this
/// program has. `name` is what the computer of the hub is called.
pub fn claim(server: &str, code: &str, verifier: &str, name: &str) -> Result<Account, Problem> {
    let server = server.trim_end_matches('/');
    let mut response = agent()
        .post(format!("{server}/v1/auth"))
        .send_json(Claim { code, verifier })
        .map_err(|e| Problem::Failed(format!("{server} did not answer: {e}")))?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err(Problem::Refused("the server refused the login".to_string())),
        403 => {
            let said = response.body_mut().read_to_string().unwrap_or_default();
            let why = if said.is_empty() {
                "the account is disabled".to_string()
            } else {
                said
            };
            return Err(Problem::Refused(why));
        }
        _ => return Err(problem(&mut response)),
    }
    let logged_in: LoggedIn = response
        .body_mut()
        .read_json()
        .map_err(|e| Problem::Failed(format!("the answer of the server was not read: {e}")))?;
    Ok(Account {
        server: server.to_string(),
        secret: logged_in.secret,
        login: logged_in.login,
        name: name.to_string(),
    })
}

/// Log the hub under `root` out of its server, which then has none of its
/// computers served, and forget the login. Returns the login, when there
/// was one. A server that does not answer is not waited for.
pub fn log_out(root: &Path) -> io::Result<Option<Account>> {
    if let Some(account) = account(root) {
        let asked = agent()
            .delete(format!("{}/v1/auth", account.server))
            .header("Authorization", format!("Bearer {}", account.secret))
            .call();
        if let Err(e) = asked {
            warn!("{} was not told of the logout: {e}", account.server);
        }
    }
    forget(root)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{post, put};
    use axum::{Json, Router};
    use serde_json::{Value, json};

    use super::*;

    /// What a server was told, in order.
    type Told = Arc<Mutex<Vec<Value>>>;

    fn bearer(headers: &HeaderMap) -> &str {
        let value = headers.get("authorization").unwrap().to_str().unwrap();
        value.strip_prefix("Bearer ").unwrap()
    }

    async fn keys(
        State(told): State<Told>,
        headers: HeaderMap,
        Json(keys): Json<Value>,
    ) -> Result<Json<Value>, StatusCode> {
        if bearer(&headers) != "s3cret" {
            return Err(StatusCode::UNAUTHORIZED);
        }
        told.lock().unwrap().push(keys);
        Ok(Json(json!({ "url": "https://relay.example.com" })))
    }

    async fn passes(headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
        if bearer(&headers) != "s3cret" {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(Json(json!({ "pass": "the-pass" })))
    }

    async fn admit(State(told): State<Told>, Json(shown): Json<Value>) -> StatusCode {
        let is_good = shown.get("pass") == Some(&json!("the-pass"));
        told.lock().unwrap().push(shown);
        if is_good {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::FORBIDDEN
        }
    }

    async fn auth(Json(claim): Json<Value>) -> Result<Json<Value>, StatusCode> {
        if claim != json!({ "code": "c0de", "verifier": "v" }) {
            return Err(StatusCode::UNAUTHORIZED);
        }
        Ok(Json(json!({ "login": "ada", "secret": "s3cret" })))
    }

    /// A server that takes the login `s3cret`, on a thread of its own.
    /// Returns where it is and what it was told.
    fn server() -> (String, Told) {
        let told = Told::default();
        let router = Router::new()
            .route("/v1/relay/keys", put(keys))
            .route("/v1/relay/passes", post(passes))
            .route("/v1/relay/admit", post(admit))
            .route("/v1/auth", post(auth))
            .with_state(Arc::clone(&told));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router).await.unwrap();
            });
        });
        (url, told)
    }

    #[test]
    fn a_hub_that_is_logged_in_nowhere_says_nothing_and_needs_no_pass() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(tell(root.path()), Ok(None)));
        assert!(matches!(pass(root.path()), Ok(None)));
        assert_eq!(forget(root.path()).unwrap(), None);
        // A relay that has no accounts is asked nothing.
        let relay = Relay::new("https://relay.example.com", Some("token".to_string())).unwrap();
        assert!(show_pass(&relay, "key", "box").is_ok());
    }

    #[test]
    fn a_hub_logs_in_and_says_which_computers_it_has() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (url, told) = server();
        assert!(matches!(
            claim(&url, "bad", "v", "zinc"),
            Err(Problem::Refused(_))
        ));
        // A slash at the end of the address is not kept.
        let account = claim(&format!("{url}/"), "c0de", "v", "zinc").unwrap();
        assert_eq!(
            (account.server.as_str(), account.login.as_str()),
            (url.as_str(), "ada")
        );
        keep(root, &account).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let kept = fs::metadata(path(root)).unwrap();
            assert_eq!(kept.permissions().mode() & 0o777, 0o600);
        }

        // The hub is told the relay, which it keeps, and uses once started.
        let (relay, is_new) = tell(root).unwrap().unwrap();
        assert!(is_new);
        assert_eq!(relay.url, "https://relay.example.com");
        assert_eq!(relay.account.as_deref(), Some(url.as_str()));
        assert_eq!(net::relay(root), Some(relay.clone()));
        let hub = net::key(root).unwrap().id();
        assert_eq!(
            told.lock().unwrap().last().unwrap(),
            &json!({ "hub": { "key": hub, "name": "zinc" }, "sites": [] })
        );
        // The same relay again is not a new one.
        assert_eq!(tell(root).unwrap(), Some((relay.clone(), false)));

        // A ticket has a pass, which the computer that takes it shows.
        assert_eq!(pass(root).unwrap().as_deref(), Some("the-pass"));
        let mut of_ticket = relay.clone();
        of_ticket.pass = Some("the-pass".to_string());
        show_pass(&of_ticket, "the-key", "box").unwrap();
        assert_eq!(
            told.lock().unwrap().last().unwrap(),
            &json!({ "pass": "the-pass", "key": "the-key", "name": "box" })
        );
        of_ticket.pass = Some("used".to_string());
        let refused = show_pass(&of_ticket, "the-key", "box").unwrap_err();
        assert!(refused.to_string().contains("ticket is used or expired"));

        // A login that is no longer good is said to be.
        let mut ended = account;
        ended.secret = "ended".to_string();
        keep(root, &ended).unwrap();
        assert!(matches!(tell(root), Err(Problem::NotLoggedIn)));
        assert!(matches!(pass(root), Err(Problem::NotLoggedIn)));

        // A hub that logs out forgets the relay that it had by its login.
        assert_eq!(forget(root).unwrap(), Some(ended));
        assert_eq!(account_of(root), None);
        assert_eq!(net::relay(root), None);
    }

    fn account_of(root: &Path) -> Option<Account> {
        account(root)
    }

    #[test]
    fn a_relay_that_the_user_named_stays_when_the_hub_logs_out() {
        let root = tempfile::tempdir().unwrap();
        let named = Relay::new("https://relay.example.com", None).unwrap();
        net::keep_relay(root.path(), Some(&named)).unwrap();
        forget(root.path()).unwrap();
        assert_eq!(net::relay(root.path()), Some(named));
    }
}
