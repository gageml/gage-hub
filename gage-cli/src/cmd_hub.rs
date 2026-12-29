//! The `hub` commands: the hub of this computer.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use clap::{Args, Subcommand};
use gage_connector::client::Client;
use gage_connector::config::{self, Config};
use gage_connector::credential::{self, Credential};
use gage_connector::error::guided;
use gage_connector::site;
use gage_hub::{Hub, Status};

use crate::checks::{Level, tone};
use crate::cmd_auth;
use crate::cmd_connector::{self, FromArgs, Terminal};
use crate::error;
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

    /// Run a connector in the hub, which copies the sessions of this
    /// computer [default: as hub.connector in the config says, or not]
    #[arg(long, conflicts_with = "no_connector")]
    connector: bool,

    /// Run no connector in the hub
    #[arg(long)]
    no_connector: bool,

    #[command(flatten)]
    from: FromArgs,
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
    // The hub copies the sessions of its computer only when it is asked to.
    let config = Config::load(&config::path())?;
    let has_connector = !args.no_connector && (args.connector || config.hub.connector);
    if args.from.is_given() && !has_connector {
        return Err(guided(
            "--new and --days are for a hub that runs a connector",
            "Use --connector to run one in the hub.",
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
    let url = format!("http://{address}");
    connect(&hub, &url)?;
    println!("Hub is running at {url}");
    println!("Press Ctrl+C to stop it");
    if has_connector {
        let since = args.from.since(SystemTime::now());
        let version = version.to_string();
        thread::Builder::new()
            .name("connector".to_string())
            .spawn(move || copy(&url, &version, since))
            .context("starting the connector")?;
    }
    hub.serve(listener).context("the hub ended")?;
    if has_connector {
        cmd_connector::stopped();
    }
    println!("Hub is stopped");
    Ok(())
}

/// How long the hub has to answer after it is started, before its connector
/// copies.
const START_TIME: Duration = Duration::from_secs(10);

/// Copy the sessions of this computer to the hub at `url`, which this
/// process runs, for as long as it does. It returns only when that cannot
/// be done, as when a connector that the user started in a terminal copies
/// already. Why is said, and the hub goes on.
fn copy(url: &str, version: &str, since: Option<SystemTime>) {
    let copied = || -> anyhow::Result<()> {
        let client = Client::new(url);
        let credential = cmd_auth::credential(&client)?;
        // The hub serves on another thread, which has just started.
        let started = Instant::now();
        let token = Some(credential.token.as_str());
        while client.status(token).is_err() && started.elapsed() < START_TIME {
            thread::sleep(Duration::from_millis(100));
        }
        if gage_connector::run::is_running()? {
            return Err(guided(
                "a connector is already running",
                "Stop it, and start the hub again to run the connector in the hub.",
            ));
        }
        println!("Connector is running in the hub");
        gage_connector::run::run(
            &client,
            &credential.token,
            version,
            since,
            Arc::new(Terminal),
        )
    };
    if let Err(e) = copied() {
        eprintln!("gage: the hub runs no connector");
        error::report(&e);
    }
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
