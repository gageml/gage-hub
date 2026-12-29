//! The `hub` commands: the hub of this computer.

use std::env;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use clap::{Args, Subcommand};
use cliclack as cli;
use gage_connector::client::Client;
use gage_connector::config::{self, Config};
use gage_connector::credential::{self, Credential};
use gage_connector::error::guided;
use gage_connector::run::Shows;
use gage_connector::site;
use gage_hub::{Hub, Status};

use crate::checks::{Level, tone};
use crate::cmd_auth;
use crate::cmd_connector::{self, FromArgs, Terminal};
use crate::dialog;
use crate::error;
use crate::error::CliError;
use crate::service::{self, State};
use crate::stop;
use crate::table::{StatusLine, StatusRow, status_table};

#[derive(Subcommand)]
pub enum HubCommand {
    /// Install hub as a service
    ///
    /// Installs it for your user, to run in the background from each login
    /// on. It is not started: use 'gage hub start'. A hub that runs as a
    /// service is started again, as this program.
    Install(InstallArgs),

    /// Uninstall hub service
    ///
    /// The program and the sessions that the hub keeps stay.
    Uninstall(YesArgs),

    /// Start hub
    ///
    /// The hub keeps the sessions that are sent to it. It starts the
    /// service that 'gage hub install' installed. With --foreground, it
    /// runs in this terminal until interrupted.
    Start(StartArgs),

    /// Stop hub
    ///
    /// Stops the service until the next login, or until it is started.
    Stop,

    /// Show hub status
    ///
    /// Says whether the hub of this computer runs, where it is reached,
    /// and what it keeps. Ends with 1 when it does not run.
    Status,
}

#[derive(Args)]
pub struct InstallArgs {
    /// Have the hub run a connector, which copies the sessions of this
    /// computer [default: as before, or not]
    #[arg(long, conflicts_with = "no_connector")]
    connector: bool,

    /// Have the hub run no connector
    #[arg(long)]
    no_connector: bool,

    #[command(flatten)]
    from: FromArgs,

    /// Skip confirmation
    #[arg(short, long)]
    yes: bool,
}

#[derive(Args)]
pub struct YesArgs {
    /// Skip confirmation
    #[arg(short, long)]
    yes: bool,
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

    /// What the service itself runs
    #[arg(long, hide = true, conflicts_with = "foreground")]
    service: bool,
}

pub fn run(command: &HubCommand, version: &str) -> Result<(), CliError> {
    match command {
        HubCommand::Install(args) => install(args),
        HubCommand::Uninstall(args) => uninstall(args.yes),
        HubCommand::Start(args) => Ok(start(args, version)?),
        HubCommand::Stop => Ok(stop()?),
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
fn listening(root: &Path) -> SocketAddr {
    gage_hub::listen(root).unwrap_or_else(gage_hub::default_address)
}

/// Where the output of a hub that runs as a service goes, on a system
/// whose service manager does not keep it.
#[cfg(target_os = "macos")]
pub fn log_path() -> PathBuf {
    root().join("run").join("hub.log")
}

/// Whether the hub under `root` answers where it listens. A refusal is
/// also the answer of a hub that runs.
fn answers(root: &Path) -> bool {
    let address = listening(root);
    // A token is sent only to the hub that issued it.
    let url = format!("http://{address}");
    let credential = cmd_auth::load().ok().flatten();
    let token = credential
        .as_ref()
        .filter(|credential| credential.server == url)
        .map(|credential| credential.token.as_str());
    matches!(
        ask(address, token),
        Ok(_) | Err(ureq::Error::StatusCode(401))
    )
}

/// Whether the hub runs a connector, and since when its sessions are to
/// have changed, as `connector`, `no_connector`, and `from` say on top of
/// the config.
fn connector_asked(
    config: &Config,
    connector: bool,
    no_connector: bool,
    from: &FromArgs,
) -> anyhow::Result<bool> {
    let has_connector = !no_connector && (connector || config.hub.connector);
    if from.is_given() && !has_connector {
        return Err(guided(
            "--new and --days are for a hub that runs a connector",
            "Use --connector to run one in the hub.",
        ));
    }
    Ok(has_connector)
}

fn install(args: &InstallArgs) -> Result<(), CliError> {
    dialog::run("Install hub", || {
        if !service::is_available() {
            return Err(guided(
                "this system cannot keep the hub running in the background",
                format!("Use '{FOREGROUND}' to run it."),
            )
            .into());
        }
        let path = config::path();
        let mut config = Config::load(&path)?;
        let has_connector =
            connector_asked(&config, args.connector, args.no_connector, &args.from)?;
        let state = service::state()?;
        if state != State::Running && answers(&root()) {
            return Err(in_terminal().into());
        }
        if !args.yes {
            cli::log::info("This will install the Gage hub as a service.")?;
        }
        dialog::confirm_prompt(args.yes, "Continue?", true)?;
        // The service is started with no options, so it reads what was
        // asked here from the config.
        if has_connector != config.hub.connector {
            config.hub.connector = has_connector;
            config.hub.save(&path)?;
        }
        if let Some(since) = args.from.since(SystemTime::now()) {
            config.connect.copy_since(since);
            config.connect.save(&path)?;
        }
        let program = env::current_exe().context("finding this program")?;
        service::install(&program)?;
        if !lingers() {
            cli::log::info(linger())?;
        }
        // One that ran was the program as it was before.
        if state == State::Running {
            start_service()?;
            return Ok("Hub is installed and restarted".into());
        }
        Ok("Hub is installed. Use 'gage hub start' to start it.".into())
    })
}

/// What a user is told whose services end when they log out, as those of
/// a server do unless it is told otherwise. The command is on a line of its
/// own and in the color of a command, to be copied.
fn linger() -> String {
    let command = console::style("loginctl enable-linger").cyan();
    format!(
        "The hub runs while you are logged in. To have it run from when the computer starts, \
         run:\n\n{command}"
    )
}

/// Whether the services of this user go on when the user is not logged in.
/// What cannot be asked is taken to be so, and nothing is said.
#[cfg(target_os = "linux")]
fn lingers() -> bool {
    use std::process::{Command, Stdio};

    let shown = Command::new("loginctl")
        .args(["show-user", "--property", "Linger", "--value"])
        .arg(env::var_os("USER").unwrap_or_default())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    shown.map_or(true, |shown| {
        String::from_utf8_lossy(&shown.stdout).trim() != "no"
    })
}

/// Only systemd ends the services of a user who logs out.
#[cfg(not(target_os = "linux"))]
fn lingers() -> bool {
    true
}

fn uninstall(yes: bool) -> Result<(), CliError> {
    dialog::run("Uninstall hub", || {
        if service_state()? == State::NotInstalled {
            return Ok("Hub is not installed".into());
        }
        if !yes {
            let text = format!(
                "This will uninstall the Gage hub service. Your sessions in {} stay.",
                root().display()
            );
            cli::log::info(dialog::wrap_text(&console::Term::stdout(), &text))?;
        }
        dialog::confirm_prompt(yes, "Continue?", false)?;
        service::uninstall()?;
        Ok("Hub is uninstalled".into())
    })
}

/// How the service that keeps the hub running stands. A system that has
/// none has none installed.
fn service_state() -> anyhow::Result<State> {
    if !service::is_available() {
        return Ok(State::NotInstalled);
    }
    service::state()
}

/// The error of a command for the service when a hub runs in a terminal.
fn in_terminal() -> anyhow::Error {
    guided(
        "the hub is running in a terminal",
        "Press Ctrl+C there to stop it, and run this command again.",
    )
}

/// Fail unless the hub is installed to run this program.
fn check_installed() -> anyhow::Result<()> {
    if service_state()? == State::NotInstalled {
        return Err(guided(
            "the hub is not installed as a service",
            format!("Use 'gage hub install' to install it, or '{FOREGROUND}' to run it here."),
        ));
    }
    // Starting it would run that program, and not the one that was asked.
    let this = env::current_exe().context("finding this program")?;
    let installed = service::program().ok().flatten();
    if let Some(installed) = installed
        && installed.canonicalize().ok() != this.canonicalize().ok()
    {
        return Err(guided(
            format!(
                "the hub is installed to run {}, not this program",
                installed.display()
            ),
            "Use 'gage hub install' to make this program the hub.",
        ));
    }
    Ok(())
}

/// Start the hub as a service, and return once it answers, so that what
/// the user runs next finds it.
fn start_service() -> anyhow::Result<()> {
    service::start()?;
    let root = root();
    let started = Instant::now();
    while !answers(&root) {
        if started.elapsed() > START_TIME {
            return Err(guided("the hub did not start", SERVICE_LOG));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Where to look for why a hub that runs as a service failed.
#[cfg(target_os = "linux")]
const SERVICE_LOG: &str = "Use 'journalctl --user -u gage-hub' to see why.";
#[cfg(not(target_os = "linux"))]
const SERVICE_LOG: &str = "See hub/run/hub.log in the Gage home for why.";

/// Start the service that is installed, as after it was stopped.
fn start_installed(args: &StartArgs) -> anyhow::Result<()> {
    if args.connector || args.no_connector || args.from.is_given() {
        return Err(guided(
            "a hub that runs as a service takes these from the config",
            format!("Use 'gage hub install' with them, or '{FOREGROUND}' to run it here."),
        ));
    }
    check_installed()?;
    let root = root();
    if service::state()? == State::Running {
        if args.listen.is_some_and(|asked| asked != listening(&root)) {
            return Err(guided(
                "the hub is running at another address",
                "Use 'gage hub stop' first.",
            ));
        }
        println!("Hub is already running");
        return Ok(());
    }
    if answers(&root) {
        return Err(in_terminal());
    }
    // Where it is told to listen is kept, and the service reads it.
    if let Some(address) = args.listen {
        gage_hub::keep_listen(&root, address).context("keeping where the hub listens")?;
    }
    start_service()?;
    println!("Hub is running at http://{}", listening(&root));
    Ok(())
}

fn stop() -> anyhow::Result<()> {
    if service_state()? == State::Running {
        service::stop()?;
        println!("Hub is stopped");
        return Ok(());
    }
    if answers(&root()) {
        return Err(guided(
            "the hub is running in a terminal",
            "Press Ctrl+C there to stop it.",
        ));
    }
    println!("Hub is not running");
    Ok(())
}

/// What a connector in a hub that runs as a service shows: only what goes
/// wrong, which the service manager keeps.
struct Quiet;

impl Shows for Quiet {
    fn copied(&self, _: &str) {}

    fn note(&self, line: &str) {
        eprintln!("{line}");
    }

    fn caught_up(&self, _: usize) {}
}

fn start(args: &StartArgs, version: &str) -> anyhow::Result<()> {
    if !args.foreground && !args.service {
        return start_installed(args);
    }
    // The hub copies the sessions of its computer only when it is asked to.
    let config = Config::load(&config::path())?;
    let has_connector = connector_asked(&config, args.connector, args.no_connector, &args.from)?;
    let root = root();
    if args.service {
        gage_hub::log_as_service();
    } else {
        gage_hub::log_to_terminal();
    }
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
    if args.service {
        // A service is told to stop by a signal. A terminal is left to the
        // hub, which hears Ctrl+C.
        stop::on_signal(move || {
            if has_connector {
                cmd_connector::stopped();
            }
        })
        .context("listening for the signal to stop")?;
    } else {
        println!("Hub is running at {url}");
        println!("Press Ctrl+C to stop it");
    }
    if has_connector {
        let since = args.from.since(SystemTime::now());
        let version = version.to_string();
        let is_service = args.service;
        thread::Builder::new()
            .name("connector".to_string())
            .spawn(move || copy(&url, &version, since, is_service))
            .context("starting the connector")?;
    }
    hub.serve(listener).context("the hub ended")?;
    if has_connector {
        cmd_connector::stopped();
    }
    if !args.service {
        println!("Hub is stopped");
    }
    Ok(())
}

/// How long the hub has to answer after it is started, before its connector
/// copies and before a service is said not to have started.
const START_TIME: Duration = Duration::from_secs(10);

/// Copy the sessions of this computer to the hub at `url`, which this
/// process runs, for as long as it does. A service shows only what goes
/// wrong. It returns only when that cannot
/// be done, as when a connector that the user started in a terminal copies
/// already. Why is said, and the hub goes on.
fn copy(url: &str, version: &str, since: Option<SystemTime>, is_service: bool) {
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
        let screen: Arc<dyn Shows> = if is_service {
            Arc::new(Quiet)
        } else {
            println!("Connector is running in the hub");
            Arc::new(Terminal)
        };
        gage_connector::run::run(&client, &credential.token, version, since, screen)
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
    // A hub that runs in a terminal has no service, which is as its user
    // chose.
    let state = service_state();
    let service = StatusRow {
        tone: matches!(state, Ok(State::Running)).then(|| tone(Level::Ok)),
        ..row(
            "Service",
            match &state {
                _ if !service::is_available() => "Not available on this system".to_string(),
                Ok(State::NotInstalled) => "Not installed".to_string(),
                Ok(State::Stopped) => "Installed, stopped".to_string(),
                Ok(State::Running) => "Installed, starts at login".to_string(),
                Err(e) => format!("Not known: {e:#}"),
            },
        )
    };
    // What is installed is started, and what is not runs in a terminal.
    let start = match state {
        Ok(State::Stopped | State::Running) => "gage hub start",
        _ => FOREGROUND,
    };
    let (title, level, rows) = match ask(address, token) {
        Ok(status) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Ok)),
                ..row("Hub", "Running".to_string())
            };
            let rows = vec![
                hub,
                service,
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
            let rows = vec![hub, service, row("Address", url), row("To fix", fix)];
            ("Hub has a problem", Level::Problem, rows)
        }
        Err(e) => {
            // Nothing listens there, or what does is not a hub.
            let is_another = !matches!(e, ureq::Error::Io(_) | ureq::Error::ConnectionFailed);
            let fix = if is_another {
                format!("{start} --listen 127.0.0.1:PORT")
            } else {
                start.to_string()
            };
            let hub = StatusRow {
                tone: Some(tone(Level::Problem)),
                fix: Some(fix),
                ..row("Hub", "Not running".to_string())
            };
            let mut rows = vec![hub, service];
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_runs_a_connector_when_the_command_or_the_config_asks() {
        let mut config = Config::default();
        let none = FromArgs::default();
        let asked = |config: &Config, connector, no_connector| {
            connector_asked(config, connector, no_connector, &none).unwrap()
        };
        assert!(!asked(&config, false, false));
        assert!(asked(&config, true, false));
        config.hub.connector = true;
        assert!(asked(&config, false, false));
        assert!(!asked(&config, false, true));
    }

    #[test]
    fn which_sessions_to_copy_is_only_for_a_hub_with_a_connector() {
        let new = FromArgs::new_only();
        let mut config = Config::default();
        assert!(connector_asked(&config, false, false, &new).is_err());
        assert!(connector_asked(&config, true, false, &new).unwrap());
        config.hub.connector = true;
        assert!(connector_asked(&config, false, false, &new).unwrap());
        assert!(connector_asked(&config, false, true, &new).is_err());
    }
}
