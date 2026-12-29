//! Login of the hub at the server of a relay, through the browser on this
//! computer.
//!
//! The program listens on a local port and opens a page of the server. The
//! user logs in there and approves, and the browser brings a code to the
//! port. The program trades the code for a secret, which the hub keeps (see
//! `gage_hub::account`).
//!
//! A code that others get to see is worth nothing to them. The program makes
//! a verifier, shows only its digest in the browser, and has to send the
//! verifier with the code.

use std::io::{self, Empty};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use cliclack as cli;
use sha2::{Digest, Sha256};
use tiny_http::{Header, Request, Response, Server};

use gage_hub::account::{self, Account, Problem};

use crate::dialog::{self, DialogError};

/// How long the user has to answer in the browser.
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How often the wait looks for Ctrl+C.
const PAUSE_SLICE: Duration = Duration::from_millis(100);

/// Have the user log in at `server` and approve the hub in the browser.
/// The error of a refusal by the server says why.
pub fn log_in(server: &str) -> Result<Account, DialogError> {
    let pending = PendingLogin::start(server)?;
    let url = pending.url();
    dialog::log::info("Your sessions are encrypted - gage.io cannot read them.")?;
    // The address is on a line of its own, so that it can be copied.
    dialog::log::step(format!(
        "Log in with your browser. If it does not open, go to:\n{url}"
    ))?;
    if let Err(e) = open(&url) {
        dialog::log::warning(format!("The browser cannot be opened: {e}"))?;
    }
    let spinner = cli::spinner();
    spinner.start("Waiting");
    let result = pending.wait(TIMEOUT);
    spinner.clear();
    result
}

/// Windows is given the address to open, which the dialog shows.
#[cfg(not(unix))]
fn open(_: &str) -> io::Result<()> {
    Err(io::Error::other("open the address yourself"))
}

/// Open `url` in the user's browser.
#[cfg(unix)]
fn open(url: &str) -> io::Result<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // The browser may start as a child of this. In a process group of its
    // own, it is not stopped by a Ctrl+C in this terminal.
    Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(())
}

/// A login the user has yet to approve.
struct PendingLogin {
    /// Where the server is, with no slash at the end.
    server: String,
    listener: Server,
    port: u16,
    verifier: String,
    challenge: String,
}

impl PendingLogin {
    fn start(server: &str) -> anyhow::Result<Self> {
        let listener = Server::http("127.0.0.1:0")
            .map_err(|e| anyhow!(e))
            .context("listening for the browser")?;
        let port = listener
            .server_addr()
            .to_ip()
            .context("the browser needs a port")?
            .port();
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).context("making a verifier")?;
        let verifier = hex(&bytes);
        let challenge = hex(&Sha256::digest(verifier.as_bytes()));
        Ok(Self {
            server: server.trim_end_matches('/').to_string(),
            listener,
            port,
            verifier,
            challenge,
        })
    }

    /// The page where the user approves.
    fn url(&self) -> String {
        format!(
            "{}/connect?port={}&challenge={}&name={}",
            self.server,
            self.port,
            self.challenge,
            url_encode(&name())
        )
    }

    /// Wait for the browser to bring the user's answer.
    fn wait(&self, timeout: Duration) -> Result<Account, DialogError> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if dialog::interrupted() {
                return Err(DialogError::Canceled);
            }
            let request = self
                .listener
                .recv_timeout(PAUSE_SLICE)
                .context("listening for the browser")?;
            let Some(request) = request else { continue };
            match self.answer(request.url()) {
                // Anything on this computer can send a request here.
                None => respond(request, Response::empty(404)),
                Some(Answer::Canceled) => {
                    let text = "Canceled. You can close this page.";
                    respond(request, Response::from_string(text));
                    return Err(DialogError::Canceled);
                }
                Some(Answer::Approved(code)) => {
                    let claimed = account::claim(&self.server, &code, &self.verifier, &name());
                    if claimed.is_ok() {
                        respond(request, self.to_done_page()?);
                    } else {
                        let text = "Login failed. See the terminal.";
                        respond(request, Response::from_string(text).with_status_code(502));
                    }
                    return claimed.map_err(|problem| match problem {
                        Problem::Refused(why) => DialogError::Failed(why),
                        problem => DialogError::Failed(format!("The login failed: {problem}")),
                    });
                }
            }
        }
        Err(DialogError::Failed(TIMED_OUT.to_string()))
    }

    /// What a request for `url` says, or `None` when it is not an answer to
    /// this login.
    fn answer(&self, url: &str) -> Option<Answer> {
        let (path, query) = url.split_once('?')?;
        // The values that matter here have no characters that are encoded.
        let param = |name: &str| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value)
        };
        if path != "/" || param("challenge") != Some(&self.challenge) {
            return None;
        }
        match param("code") {
            Some(code) => Some(Answer::Approved(code.to_string())),
            None => param("error").map(|_| Answer::Canceled),
        }
    }

    fn to_done_page(&self) -> anyhow::Result<Response<Empty>> {
        let url = format!("{}/connect/done", self.server);
        let location = Header::from_bytes("Location", url)
            .map_err(|()| anyhow!("'{}' is not a web address", self.server))?;
        Ok(Response::empty(303).with_header(location))
    }
}

enum Answer {
    Approved(String),
    Canceled,
}

/// Answer the browser. The login does not depend on whether that works.
fn respond<R: io::Read>(request: Request, response: Response<R>) {
    if let Err(e) = request.respond(response) {
        eprintln!("warning: the browser did not take an answer: {e}");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `text` as a value in the query of a URL.
fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

const TIMED_OUT: &str = "The login was not approved in time. Run the command again, in a \
                         terminal of the computer whose browser you use.";

/// What this computer is called, as the server shows it to its user.
fn name() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    /// A browser that does not follow a redirect. Gives the status and the
    /// place the answer leads to.
    fn get(url: &str) -> (u16, Option<String>) {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        let response = agent.get(url).call().unwrap();
        let location = response.headers().get("location");
        let location = location.map(|value| value.to_str().unwrap().to_string());
        (response.status().as_u16(), location)
    }

    /// A server that logs in whoever brings the code `c0de`, as `ada`.
    fn server() -> String {
        let server = Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.server_addr());
        thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let mut claim = String::new();
                request.as_reader().read_to_string(&mut claim).unwrap();
                let answer = if claim.contains(r#""c0de""#) {
                    Response::from_string(r#"{"login":"ada","secret":"s3cret"}"#)
                } else {
                    Response::from_string("").with_status_code(401)
                };
                request.respond(answer).unwrap();
            }
        });
        url
    }

    #[test]
    fn an_approval_logs_the_hub_in_and_the_browser_goes_on_to_the_server() {
        let server = server();
        let pending = PendingLogin::start(&format!("{server}/")).unwrap();
        let local = format!("http://127.0.0.1:{}/", pending.port);
        let good = format!("{local}?challenge={}&code=c0de", pending.challenge);
        let browser = thread::spawn(move || {
            for stray in [
                "favicon.ico",
                "",
                "?code=c0de",
                "?challenge=other&code=c0de",
                "?challenge=other&error=canceled",
            ] {
                assert_eq!(get(&format!("{local}{stray}")).0, 404, "{stray}");
            }
            get(&good)
        });
        let account = match pending.wait(Duration::from_secs(30)) {
            Ok(account) => account,
            Err(DialogError::Failed(why)) => panic!("expected a login: {why}"),
            Err(_) => panic!("expected a login"),
        };
        assert_eq!(
            (
                account.server.as_str(),
                account.secret.as_str(),
                account.login.as_str()
            ),
            (server.as_str(), "s3cret", "ada")
        );
        let (status, location) = browser.join().unwrap();
        assert_eq!(status, 303);
        assert_eq!(location, Some(format!("{server}/connect/done")));
    }

    #[test]
    fn a_code_the_server_refuses_does_not_log_in() {
        let pending = PendingLogin::start(&server()).unwrap();
        let url = format!(
            "http://127.0.0.1:{}/?challenge={}&code=bad",
            pending.port, pending.challenge
        );
        let browser = thread::spawn(move || get(&url));
        let refused = pending.wait(Duration::from_secs(30));
        assert!(matches!(refused, Err(DialogError::Failed(_))));
        assert_eq!(browser.join().unwrap(), (502, None));
    }

    #[test]
    fn the_user_can_cancel_in_the_browser_or_not_answer() {
        let pending = PendingLogin::start("http://127.0.0.1:9").unwrap();
        let late = pending.wait(Duration::ZERO);
        assert!(matches!(late, Err(DialogError::Failed(_))));
        let url = format!(
            "http://127.0.0.1:{}/?challenge={}&error=canceled",
            pending.port, pending.challenge
        );
        let browser = thread::spawn(move || get(&url));
        let canceled = pending.wait(Duration::from_secs(30));
        assert!(matches!(canceled, Err(DialogError::Canceled)));
        assert_eq!(browser.join().unwrap().0, 200);
    }

    #[test]
    fn the_page_is_told_the_digest_and_not_the_verifier() {
        let pending = PendingLogin::start("https://gage.example/").unwrap();
        let url = pending.url();
        let start = format!("https://gage.example/connect?port={}&", pending.port);
        assert!(url.starts_with(&start), "{url}");
        assert!(url.contains(&pending.challenge));
        assert!(!url.contains(&pending.verifier));
        assert_eq!(url_encode("Ada's box"), "Ada%27s%20box");
    }
}
