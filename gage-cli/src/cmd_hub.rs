//! The `hub` commands: the hub of this computer.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use clap::{Args, Subcommand};
use gage_connector::credential::{self, Credential};
use gage_connector::error::guided;
use gage_connector::site;
use gage_hub::{Hub, Status};

use crate::checks::{Level, tone};
use crate::cmd_auth;
use crate::error::CliError;
use crate::table::{StatusLine, StatusRow, status_table};

#[derive(Subcommand)]
pub enum HubCommand {
    /// Start hub
    ///
    /// The hub keeps the sessions that are sent to it. It runs in this
    /// terminal until interrupted.
    Start(StartArgs),

    /// Show hub status
    ///
    /// Says whether the hub of this computer runs, where it is reached,
    /// and what it keeps. Ends with 1 when it does not run.
    Status,
}

#[derive(Args)]
pub struct StartArgs {
    /// Run in foreground
    #[arg(short, long)]
    foreground: bool,

    /// Address to listen on [default: as before, or 127.0.0.1:7433]
    #[arg(long, value_name = "ADDR:PORT")]
    listen: Option<SocketAddr>,
}

pub fn run(command: &HubCommand, version: &str) -> Result<(), CliError> {
    match command {
        HubCommand::Start(args) => Ok(start(args, version)?),
        HubCommand::Status => status(),
    }
}

/// How a hub is run in a terminal.
const FOREGROUND: &str = "gage hub start --foreground";

/// Where a hub on this computer keeps what it holds.
pub fn root() -> PathBuf {
    site::gage_home().join("hub")
}

/// Where the hub under `root` listens: where it last did, or else where a
/// hub does unless it is told.
fn listening(root: &std::path::Path) -> SocketAddr {
    gage_hub::listen(root).unwrap_or_else(gage_hub::default_address)
}

fn start(args: &StartArgs, version: &str) -> anyhow::Result<()> {
    if !args.foreground {
        return Err(guided(
            "the hub cannot run in the background yet",
            format!("Use '{FOREGROUND}' to run it in this terminal."),
        ));
    }
    let root = root();
    gage_hub::log_to_terminal();
    let hub = Hub::open(&root, version).with_context(|| format!("opening {}", root.display()))?;
    let asked = args.listen.unwrap_or_else(|| listening(&root));
    let listener = TcpListener::bind(asked).map_err(|e| match e.kind() {
        ErrorKind::AddrInUse => guided(
            format!("{asked} is in use"),
            format!(
                "Use 'gage hub status' to check for a running hub, or '{FOREGROUND} --listen \
                 127.0.0.1:PORT' to use another port."
            ),
        ),
        _ => anyhow::Error::new(e).context(format!("listening on {asked}")),
    })?;
    // The port that was asked for can be 0, which is any that is free.
    let address = listener.local_addr()?;
    gage_hub::keep_listen(&root, address).context("keeping where the hub listens")?;
    connect(&hub, &format!("http://{address}"))?;
    println!("Hub is running at http://{address}");
    println!("Press Ctrl+C to stop it");
    hub.serve(listener).context("the hub ended")?;
    println!("Hub is stopped");
    Ok(())
}

/// Have this computer hold a token of `hub`, which is at `url`, so that its
/// commands and agents can ask the hub. A token that the hub issued before is
/// kept, with where the hub is now. Any other is replaced.
fn connect(hub: &Hub, url: &str) -> anyhow::Result<()> {
    let token = match cmd_auth::load()? {
        Some(credential) if hub.has_token(&credential.token)? => {
            if credential.server == url {
                return Ok(());
            }
            credential.token
        }
        _ => {
            let name = gethostname::gethostname().into_string().ok();
            hub.issue_token(name.as_deref())
                .context("issuing a token to this computer")?
        }
    };
    Credential {
        server: url.to_string(),
        token,
    }
    .save(&credential::path())
    .context("keeping the token of this computer")
}

/// How long a hub has to answer.
const TIMEOUT: Duration = Duration::from_secs(2);

/// What the hub at `address` says of itself to who sends `token`, or why it
/// did not. A hub that does not take the token answers with the status 401.
fn ask(address: SocketAddr, token: Option<&str>) -> Result<Status, ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let request = agent.get(format!("http://{address}/v1/status"));
    let request = match token {
        Some(token) => request.header("Authorization", format!("Bearer {token}")),
        None => request,
    };
    request.call()?.body_mut().read_json()
}

fn status() -> Result<(), CliError> {
    let root = root();
    let address = listening(&root);
    let row = |label: &str, value: String| StatusRow {
        label: label.to_string(),
        value,
        tone: None,
        fix: None,
    };
    // A token is sent only to the hub that issued it.
    let url = format!("http://{address}");
    let credential = cmd_auth::load()?.filter(|credential| credential.server == url);
    let token = credential
        .as_ref()
        .map(|credential| credential.token.as_str());
    let (title, level, rows) = match ask(address, token) {
        Ok(status) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Ok)),
                ..row("Hub", "Running".to_string())
            };
            let rows = vec![
                hub,
                row("Address", format!("http://{address}")),
                row("Store", status.root.display().to_string()),
                row("Sessions", status.sessions.to_string()),
                row("Version", status.version),
            ];
            ("Hub is running without issues", Level::Ok, rows)
        }
        // A hub runs there, and this computer has no token that it takes.
        Err(ureq::Error::StatusCode(401)) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Problem)),
                ..row("Hub", "Refuses the token of this computer".to_string())
            };
            let fix = "Stop the hub and start it again".to_string();
            let rows = vec![hub, row("Address", url), row("To fix", fix)];
            ("Hub has a problem", Level::Problem, rows)
        }
        Err(e) => {
            // Nothing listens there, or what does is not a hub.
            let is_another = !matches!(e, ureq::Error::Io(_) | ureq::Error::ConnectionFailed);
            let fix = if is_another {
                format!("{FOREGROUND} --listen 127.0.0.1:PORT")
            } else {
                FOREGROUND.to_string()
            };
            let hub = StatusRow {
                tone: Some(tone(Level::Problem)),
                fix: Some(fix),
                ..row("Hub", "Not running".to_string())
            };
            let mut rows = vec![hub];
            if is_another {
                rows.push(row("Address", format!("http://{address} (in use)")));
            }
            ("Hub has a problem", Level::Problem, rows)
        }
    };
    let lines = rows.into_iter().map(StatusLine::Row).collect();
    println!("{}", status_table(title, lines, tone(level)));
    if level == Level::Problem {
        Err(CliError::exit(1))
    } else {
        Ok(())
    }
}
