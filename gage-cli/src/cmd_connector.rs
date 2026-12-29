//! The `connector` commands: copying the sessions of this computer to the
//! hub for as long as the connector runs.

use std::env;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use clap::{Args, Subcommand};
use gage_connector::client::Client;
use gage_connector::config::{self, Config};
use gage_connector::error::guided;
use gage_connector::run::{self, Shows};
use gage_connector::state::{Activity, Phase};

use crate::checks::{Level, Report, tone};
use crate::cmd_auth;
use crate::cmd_hub;
use crate::dialog;
use crate::error::CliError;
use crate::service::{self, State};
use crate::stop;
use crate::table::{StatusLine, StatusRow, format_elapsed};

#[derive(Subcommand)]
pub enum ConnectorCommand {
    /// Install connector as a service
    ///
    /// Installs it for your user, to run in the background from each login
    /// on. It is not started: use 'gage connector start'. A connector that
    /// runs as a service is started again, as this program.
    Install(InstallArgs),

    /// Uninstall connector service
    Uninstall(YesArgs),

    /// Start connector
    ///
    /// The connector sends what the hub lacks, as 'gage session push' does,
    /// and then sends what changes as your agents write it. It starts the
    /// service that 'gage connector install' installed. With --foreground,
    /// it runs in this terminal until interrupted. It continues where it
    /// was when it is run again. Only one can run at a time.
    Start(StartArgs),

    /// Stop connector
    ///
    /// Stops the service until the next login, or until it is started.
    Stop,

    /// Restart connector
    ///
    /// Stops the service and starts it again, as after a change to the
    /// config. A connector that does not run is started.
    Restart,

    /// Show connector status
    ///
    /// Says whether the connector runs and how the copying stands. Ends
    /// with 1 when it does not run or cannot copy.
    Status,
}

#[derive(Args)]
pub struct InstallArgs {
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

    #[command(flatten)]
    from: FromArgs,

    /// What the service itself runs
    #[arg(long, hide = true, conflicts_with = "foreground")]
    service: bool,
}

/// Which sessions a connector copies when it starts.
#[derive(Args, Default)]
pub struct FromArgs {
    /// Only copy sessions that change from now on
    ///
    /// A session from before is copied, whole, once it changes.
    #[arg(long, conflicts_with = "days")]
    new: bool,

    /// Only copy sessions modified in last N days, and what changes from now on
    #[arg(short, long, value_name = "N")]
    days: Option<u32>,
}

impl FromArgs {
    /// What `--new` alone says.
    #[cfg(test)]
    pub fn new_only() -> Self {
        Self {
            new: true,
            days: None,
        }
    }

    /// Whether the command says which sessions to copy.
    pub fn is_given(&self) -> bool {
        self.new || self.days.is_some()
    }

    /// The time that a session has to have changed since to be copied, as
    /// of `now`, or `None` when the command does not say.
    pub fn since(&self, now: SystemTime) -> Option<SystemTime> {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        match (self.new, self.days) {
            (true, _) => Some(now),
            // Further back than any session is every session.
            (false, Some(days)) => {
                let back = DAY.checked_mul(days);
                let since = back.and_then(|back| now.checked_sub(back));
                Some(since.unwrap_or(UNIX_EPOCH))
            }
            (false, None) => None,
        }
    }
}

impl ConnectorCommand {
    /// Whether the command runs a connector in this process, in a terminal
    /// or as the service.
    pub fn runs(&self) -> bool {
        matches!(self, Self::Start(args) if args.foreground || args.service)
    }
}

pub fn run(command: &ConnectorCommand, client: &Client, version: &str) -> Result<(), CliError> {
    match command {
        ConnectorCommand::Install(args) => install(args),
        ConnectorCommand::Uninstall(args) => uninstall(args.yes),
        ConnectorCommand::Start(args) => Ok(start(client, args, version)?),
        ConnectorCommand::Stop => Ok(stop()?),
        ConnectorCommand::Restart => Ok(restart()?),
        ConnectorCommand::Status => status(),
    }
}

/// How a connector is run in a terminal.
const FOREGROUND: &str = "gage connector start --foreground";

/// What a connector that runs in a terminal shows: a line for each session
/// that it sends.
pub struct Terminal;

impl Shows for Terminal {
    fn copied(&self, line: &str) {
        println!("{line}");
    }

    fn note(&self, line: &str) {
        eprintln!("{line}");
    }

    fn caught_up(&self, sessions: usize) {
        println!("Up to date: {}", count(sessions));
    }
}

fn count(sessions: usize) -> String {
    let noun = if sessions == 1 { "session" } else { "sessions" };
    format!("{sessions} {noun}")
}

/// What a connector that runs as a service shows: only what goes wrong,
/// which the service manager keeps.
pub struct Quiet;

impl Shows for Quiet {
    fn copied(&self, _: &str) {}

    fn note(&self, line: &str) {
        eprintln!("{line}");
    }

    fn caught_up(&self, _: usize) {}
}

/// Where the output of a connector that runs as a service goes, on a
/// system whose service manager does not keep it.
#[cfg(any(target_os = "macos", windows))]
pub fn log_path() -> std::path::PathBuf {
    gage_connector::site::root()
        .join("run")
        .join("connector.log")
}

/// Where to look for what a connector that runs as a service logged, as
/// what follows `For more information,`.
#[cfg(any(target_os = "macos", windows))]
fn service_log() -> String {
    format!("see {}", log_path().display())
}

/// systemd keeps what the service logs.
#[cfg(not(any(target_os = "macos", windows)))]
fn service_log() -> String {
    "run 'journalctl --user -u gage-connector'".to_string()
}

/// How long a connector that is started as a service has to be running.
const START_TIME: Duration = Duration::from_secs(10);

/// How the service that keeps the connector running stands. A system that
/// has none has none installed.
fn service_state() -> anyhow::Result<State> {
    if !service::is_available() {
        return Ok(State::NotInstalled);
    }
    service::CONNECTOR.state()
}

/// What a computer that just joined a hub is told to run, so that its
/// sessions are copied: the connector as a service, which is installed
/// first where it is not.
pub fn next_step() -> String {
    let what = "to copy the sessions of this computer";
    match service_state() {
        Ok(State::Running) => format!("Use 'gage connector restart' {what}."),
        Ok(State::Stopped) => format!("Use 'gage connector start' {what}."),
        _ => format!("Use 'gage connector install' and then 'gage connector start' {what}."),
    }
}

/// The error of a command for the service when a connector runs in a
/// terminal, or in the hub.
fn in_terminal() -> anyhow::Error {
    guided(
        "a connector is already running",
        "Stop it, and run this command again.",
    )
}

fn install(args: &InstallArgs) -> Result<(), CliError> {
    dialog::run("Install connector", || {
        if !service::is_available() {
            return Err(service::unavailable("the connector", FOREGROUND).into());
        }
        // Only one connector can run, and the hub would have it.
        if cmd_hub::copies_as_service()? {
            return Err(guided(
                "the hub on this computer already runs a connector",
                "To install a separate connector, first run 'gage hub install --no-connector'.",
            )
            .into());
        }
        let state = service::CONNECTOR.state()?;
        if state != State::Running && run::is_running()? {
            return Err(in_terminal().into());
        }
        if !args.yes {
            dialog::log::info("This will install the Gage connector as a service.")?;
        }
        dialog::confirm_prompt(args.yes, "Continue?", true)?;
        // The service is started with no options, so it reads what was
        // asked here from the config.
        if let Some(since) = args.from.since(SystemTime::now()) {
            let path = config::path();
            let mut config = Config::load(&path)?;
            config.connect.copy_since(since);
            config.connect.save(&path)?;
        }
        let program = env::current_exe().context("finding this program")?;
        service::CONNECTOR.install(&program)?;
        if let Some(hint) = service::linger_hint("The connector") {
            dialog::log::info(hint)?;
        }
        // One that ran was the program as it was before.
        if state == State::Running {
            start_service()?;
            return Ok("Connector is installed and restarted".into());
        }
        Ok("Connector is installed. Use 'gage connector start' to start it.".into())
    })
}

fn uninstall(yes: bool) -> Result<(), CliError> {
    dialog::run("Uninstall connector", || {
        if service_state()? == State::NotInstalled {
            return Ok("Connector is not installed".into());
        }
        if !yes {
            dialog::log::info("This will uninstall the Gage connector service.")?;
        }
        dialog::confirm_prompt(yes, "Continue?", false)?;
        service::CONNECTOR.uninstall()?;
        Ok("Connector is uninstalled".into())
    })
}

/// Start the connector as a service, and return once it runs.
fn start_service() -> anyhow::Result<()> {
    service::CONNECTOR.start()?;
    let started = Instant::now();
    while !run::is_running()? {
        if started.elapsed() > START_TIME {
            return Err(guided(
                "the connector did not start",
                format!("For more information, {}.", service_log()),
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Install the connector as a service of this program and start it, in
/// place of one that runs.
pub fn start_as_service() -> anyhow::Result<()> {
    if service::CONNECTOR.state()? != State::Running && run::is_running()? {
        return Err(in_terminal());
    }
    let program = env::current_exe().context("finding this program")?;
    service::CONNECTOR.install(&program)?;
    start_service()
}

/// Stop the connector service and remove it, when there is one.
pub fn remove_service() -> anyhow::Result<()> {
    if service_state()? != State::NotInstalled {
        service::CONNECTOR.uninstall()?;
    }
    Ok(())
}

/// Whether the connector runs as a service of its own now.
pub fn is_service_running() -> bool {
    matches!(service_state(), Ok(State::Running))
}

/// Start the connector service again as this program, when it runs.
/// Returns whether it ran.
pub fn restart_if_running() -> anyhow::Result<bool> {
    if service_state()? != State::Running {
        return Ok(false);
    }
    start_as_service()?;
    Ok(true)
}

/// Start the service that is installed, as after it was stopped.
fn start_installed(args: &StartArgs) -> anyhow::Result<()> {
    if args.from.is_given() {
        return Err(guided(
            "a connector that runs as a service takes these from the config",
            format!("Use 'gage connector install' with them, or '{FOREGROUND}' to run it here."),
        ));
    }
    check_installed()?;
    if service::CONNECTOR.state()? == State::Running {
        println!("Connector is already running");
        return Ok(());
    }
    if run::is_running()? {
        return Err(in_terminal());
    }
    start_service()?;
    println!("Connector is running");
    Ok(())
}

fn restart() -> anyhow::Result<()> {
    // Before it is stopped, so that what cannot start goes on running.
    check_installed()?;
    if service::CONNECTOR.state()? == State::Running {
        service::CONNECTOR.stop()?;
    } else if run::is_running()? {
        return Err(in_terminal());
    }
    start_service()?;
    println!("Connector is restarted");
    Ok(())
}

/// Fail unless the connector is installed to run this program.
fn check_installed() -> anyhow::Result<()> {
    if service_state()? == State::NotInstalled {
        return Err(guided(
            "the connector is not installed as a service",
            format!(
                "Use 'gage connector install' to install it, or '{FOREGROUND}' to run it here."
            ),
        ));
    }
    // Starting it would run that program, and not the one that was asked.
    let this = env::current_exe().context("finding this program")?;
    let installed = service::CONNECTOR.program().ok().flatten();
    if let Some(installed) = installed
        && installed.canonicalize().ok() != this.canonicalize().ok()
    {
        return Err(guided(
            format!(
                "the connector is installed to run {}, not this program",
                installed.display()
            ),
            "Use 'gage connector install' to make this program the connector.",
        ));
    }
    Ok(())
}

fn stop() -> anyhow::Result<()> {
    if service_state()? == State::Running {
        service::CONNECTOR.stop()?;
        println!("Connector is stopped");
        return Ok(());
    }
    if run::is_running()? {
        return Err(guided(
            "the connector is running in a terminal or in the hub",
            "Press Ctrl+C there to stop it.",
        ));
    }
    println!("Connector is not running");
    Ok(())
}

fn start(client: &Client, args: &StartArgs, version: &str) -> anyhow::Result<()> {
    if !args.foreground && !args.service {
        return start_installed(args);
    }
    let credential = cmd_auth::credential(client)?;
    if run::is_running()? {
        return Err(guided(
            "a connector is already running",
            "Use 'gage connector status' to see how it stands.",
        ));
    }
    let is_service = args.service;
    if is_service {
        // The task has no console that keeps what the connector logs.
        #[cfg(windows)]
        service::log_to(&log_path()).context("opening the log")?;
        // Why a request did not reach a hub on another computer is logged.
        gage_hub::log_as_service();
    } else {
        println!("Connector is running. It copies to {}", client.server());
        println!("Press Ctrl+C to stop it");
    }
    // The connector is at work until the process is told to end.
    stop::on_signal(move || {
        stopped();
        crate::link::close();
        if !is_service {
            println!("Connector is stopped");
        }
    })
    .context("listening for the signal to stop")?;
    let since = args.from.since(SystemTime::now());
    let screen: Arc<dyn Shows> = if is_service {
        Arc::new(Quiet)
    } else {
        Arc::new(Terminal)
    };
    run::run(client, &credential.token, version, since, screen, false)
}

/// Say that the connector of this computer is stopped, when one ran.
pub fn stopped() {
    if let Ok(Some(said)) = Activity::load() {
        // A status finds that no connector runs also when this cannot be
        // saved.
        drop(said.save(Phase::Stopped));
    }
}

/// What to say of how the copying stands, and whether that is a problem.
pub fn copying(phase: &Phase) -> (String, Level) {
    match phase {
        Phase::Starting => ("Starting".to_string(), Level::Ok),
        Phase::Copying { done, total } => (format!("Copying {done} of {total}"), Level::Ok),
        Phase::UpToDate { total, failed: 0 } => {
            (format!("Up to date ({})", count(*total)), Level::Ok)
        }
        Phase::UpToDate { total, failed } => (
            format!("Up to date ({}, {failed} failed)", count(*total)),
            Level::Problem,
        ),
        Phase::Offline => ("The hub does not answer".to_string(), Level::Problem),
        Phase::NotResponding => ("Not responding".to_string(), Level::Problem),
        Phase::Stopped => ("Stopped".to_string(), Level::Problem),
        Phase::Failed { reason } => (format!("Failed: {reason}"), Level::Problem),
    }
}

fn status() -> Result<(), CliError> {
    report()?.print()
}

/// How the connector of this computer stands.
pub fn report() -> anyhow::Result<Report> {
    let is_running = run::is_running()?;
    let said = Activity::load().context("reading how the connector stands")?;
    let row = |label: &str, value: String, level: Option<Level>| {
        StatusLine::Row(StatusRow {
            label: label.to_string(),
            value,
            tone: level.map(tone),
            fix: None,
        })
    };
    let mut worst = Level::Ok;
    let mut lines = Vec::new();
    let state = service_state();
    // The hub of this computer can run it, and then there is no connector
    // to start or stop besides the hub.
    let in_hub = is_running && said.as_ref().is_some_and(|said| said.in_hub);
    if is_running {
        let value = if in_hub {
            "Running (as Hub)"
        } else {
            "Running"
        };
        lines.push(row("Connector", value.to_string(), Some(Level::Ok)));
    } else {
        worst = Level::Problem;
        // What is installed is started, and what is not runs in a terminal.
        let fix = match state {
            Ok(State::Stopped | State::Running) => "gage connector start",
            _ => FOREGROUND,
        };
        lines.push(StatusLine::Row(StatusRow {
            label: "Connector".to_string(),
            value: "Not running".to_string(),
            tone: Some(tone(Level::Problem)),
            fix: Some(fix.to_string()),
        }));
    }
    // A connector that runs in a terminal or in the hub has no service,
    // which is as its user chose.
    let service = match &state {
        _ if !service::is_available() => "Not available on this system".to_string(),
        Ok(State::NotInstalled) => "Not installed".to_string(),
        Ok(State::Stopped) => "Installed, stopped".to_string(),
        Ok(State::Running) => "Installed, starts at login".to_string(),
        Err(e) => format!("Not known: {e:#}"),
    };
    let level = matches!(state, Ok(State::Running)).then_some(Level::Ok);
    lines.push(row("Service", service, level));
    // What a connector that does not run last said is not how it stands.
    if let (true, Some(said)) = (is_running, said) {
        let (value, level) = copying(&said.phase);
        worst = worst.max(level);
        lines.push(row("Copying", value, Some(level)));
        lines.push(row("Hub", said.server, None));
        lines.push(row("Site", said.site, None));
        let updated = u64::try_from(said.updated).unwrap_or(0);
        let updated = format_elapsed(UNIX_EPOCH + Duration::from_secs(updated));
        lines.push(row("Updated", updated, None));
        lines.push(row("Version", said.version, None));
    }
    let title = match (worst, in_hub) {
        (Level::Ok, false) => "Connector is running without issues",
        (Level::Ok, true) => "Connector (as hub) is running without issues",
        (Level::Problem, false) => "Connector has a problem",
        (Level::Problem, true) => "Connector (as hub) has a problem",
    };
    Ok(Report {
        title: title.to_string(),
        level: worst,
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_copied_from_now_on_or_from_some_days_back_or_all() {
        let now = UNIX_EPOCH + Duration::from_secs(10 * 24 * 60 * 60);
        let since = |new, days| FromArgs { new, days }.since(now);
        assert_eq!(since(false, None), None);
        assert_eq!(since(true, None), Some(now));
        let week = Duration::from_secs(7 * 24 * 60 * 60);
        assert_eq!(since(false, Some(7)), Some(now - week));
        assert!(since(false, Some(u32::MAX)).unwrap() <= UNIX_EPOCH);
    }

    #[test]
    fn how_the_copying_stands_is_said_in_a_few_words() {
        let said = |phase| copying(&phase);
        assert_eq!(
            said(Phase::Copying { done: 3, total: 40 }),
            ("Copying 3 of 40".to_string(), Level::Ok)
        );
        assert_eq!(
            said(Phase::UpToDate {
                total: 1,
                failed: 0
            }),
            ("Up to date (1 session)".to_string(), Level::Ok)
        );
        assert_eq!(
            said(Phase::UpToDate {
                total: 5,
                failed: 2
            }),
            (
                "Up to date (5 sessions, 2 failed)".to_string(),
                Level::Problem
            )
        );
        assert_eq!(said(Phase::Offline).1, Level::Problem);
    }
}
