//! The `connector` commands: copying the sessions of this computer to the
//! hub for as long as the connector runs.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use clap::{Args, Subcommand};
use gage_connector::client::Client;
use gage_connector::error::guided;
use gage_connector::run::{self, Shows};
use gage_connector::state::{Activity, Phase};

use crate::checks::{Level, tone};
use crate::cmd_auth;
use crate::error::CliError;
use crate::stop;
use crate::table::{StatusLine, StatusRow, format_elapsed, status_table};

#[derive(Subcommand)]
pub enum ConnectorCommand {
    /// Start connector
    ///
    /// The connector sends what the hub lacks, as 'gage session push' does,
    /// and then sends what changes as your agents write it. It runs in this
    /// terminal until interrupted, and continues where it was when it is
    /// run again. Only one can run at a time.
    Start(StartArgs),

    /// Show connector status
    ///
    /// Says whether the connector runs and how the copying stands. Ends
    /// with 1 when it does not run or cannot copy.
    Status,
}

#[derive(Args)]
pub struct StartArgs {
    /// Run in foreground
    #[arg(short, long)]
    foreground: bool,

    #[command(flatten)]
    from: FromArgs,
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

pub fn run(command: &ConnectorCommand, client: &Client, version: &str) -> Result<(), CliError> {
    match command {
        ConnectorCommand::Start(args) => Ok(start(client, args, version)?),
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

fn start(client: &Client, args: &StartArgs, version: &str) -> anyhow::Result<()> {
    if !args.foreground {
        return Err(guided(
            "the connector cannot run in the background yet",
            format!("Use '{FOREGROUND}' to run it in this terminal."),
        ));
    }
    let credential = cmd_auth::credential(client)?;
    if run::is_running()? {
        return Err(guided(
            "a connector is already running",
            "Use 'gage connector status' to see how it stands.",
        ));
    }
    println!("Connector is running. It copies to {}", client.server());
    println!("Press Ctrl+C to stop it");
    // The connector is at work until the process is told to end.
    stop::on_signal(|| {
        stopped();
        println!("Connector is stopped");
    })
    .context("listening for the signal to stop")?;
    let since = args.from.since(SystemTime::now());
    run::run(
        client,
        &credential.token,
        version,
        since,
        Arc::new(Terminal),
    )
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
fn copying(phase: &Phase) -> (String, Level) {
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
        Phase::Stopped => ("Stopped".to_string(), Level::Problem),
        Phase::Failed { reason } => (format!("Failed: {reason}"), Level::Problem),
    }
}

fn status() -> Result<(), CliError> {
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
    if is_running {
        lines.push(row("Connector", "Running".to_string(), Some(Level::Ok)));
    } else {
        worst = Level::Problem;
        lines.push(StatusLine::Row(StatusRow {
            label: "Connector".to_string(),
            value: "Not running".to_string(),
            tone: Some(tone(Level::Problem)),
            fix: Some(FOREGROUND.to_string()),
        }));
    }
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
    let title = match worst {
        Level::Ok => "Connector is running without issues",
        Level::Problem => "Connector has a problem",
    };
    println!("{}", status_table(title, lines, tone(worst)));
    if worst == Level::Problem {
        Err(CliError::exit(1))
    } else {
        Ok(())
    }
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
