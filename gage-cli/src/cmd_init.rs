//! The `init` command: set up Gage on this computer in one dialog.
//!
//! A new computer is welcomed and asked how to set Gage up: with a hub on
//! this computer, or by joining a hub on another with a ticket. It is then
//! asked which sessions to copy: from which sources, of which projects,
//! and how far back.
//!
//! A computer that is set up is shown what it is and how it copies, and
//! asked what to do: change how sessions are copied, leave or change its
//! hub, or nothing.
//!
//! The work then runs behind one spinner or bar at a time. What was done
//! is said in one block at the end, and what went wrong in another.
//!
//! The `installed` command is what the install script runs: `init` on a
//! computer that was never set up, and a restart of the services on one
//! that was.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use clap::Args;
use cliclack as cli;
use console::{Term, style, truncate_str};
use gage_connector::client::Client;
use gage_connector::collect::{self, Places, Session, Source, expand_home};
use gage_connector::config::{self, Config, Sources};
use gage_connector::error::{guidance, guided};
use gage_connector::state::{Activity, Phase};

use crate::agent::{self, Agent, Has};
use crate::checks::Level;
use crate::cmd_connector::{self, FromArgs};
use crate::cmd_hub;
use crate::cmd_join::{self, short};
use crate::cmd_mcp;
use crate::cmd_source::shown;
use crate::dialog::{self, DialogError, DialogResult, count};
use crate::error::CliError;
use crate::link::{self, Joined};
use crate::pick;
use crate::progress::Indicator;
use crate::service;
use crate::table::{StatusLine, Tone};
use crate::tray;
use crate::tray_app;

#[derive(Args, Default)]
pub struct InitArgs {
    /// Skip the questions and keep the earlier answers
    ///
    /// A first run starts a hub on this computer and copies the sessions
    /// of every source found.
    #[arg(short, long)]
    yes: bool,

    #[command(flatten)]
    from: FromArgs,
}

pub fn run(args: &InitArgs) -> Result<(), CliError> {
    let title = if is_set_up()? {
        "Set up Gage"
    } else {
        "Welcome to Gage"
    };
    dialog::run(title, || set_up(args))
}

/// What to do next, as the upgrade of a computer that is set up ends.
const MODIFY: &str = "Run 'gage init' to modify settings.";

/// What the install script runs once the program is in place. A computer
/// that was never set up is set up. One that is set up is told what runs,
/// and asked before anything is restarted or changed.
pub fn installed(version: &str) -> Result<(), CliError> {
    // An install that is piped to a shell has no terminal to ask in.
    let is_asked = io::stdin().is_terminal() && io::stdout().is_terminal();
    let Some(place) = role()? else {
        if is_asked {
            return run(&InitArgs::default());
        }
        println!("Gage is installed. Run 'gage init' to set it up.");
        return Ok(());
    };
    if !is_asked {
        println!("Gage {version} is installed.");
        println!("{MODIFY}");
        return Ok(());
    }
    let title = format!("Gage {version} is installed");
    dialog::run(&title, || upgrade(place, version))
}

/// Tell the user of a computer that is set up what runs in the background,
/// and restart it as this program when they agree. What an earlier Gage
/// gave the agents is brought up to date with it.
fn upgrade(place: Place, version: &str) -> Result<DialogResult, DialogError> {
    let hub = step("Checking the hub", || hub_name(place));
    dialog::log::info(role_line(place, hub.as_ref()))?;
    let is_running = match place {
        Place::Here => cmd_hub::is_service_running(),
        Place::Elsewhere => cmd_connector::is_service_running(),
    };
    // The connector says which version it runs as, also in a hub.
    let running = Activity::load().ok().flatten().map(|said| said.version);
    let running = running.filter(|_| is_running);
    let outdated: Vec<Agent> = agent::installed()
        .into_iter()
        .filter(|agent| matches!(agent.has_gage(), Has::Other(_)))
        .collect();
    let is_current = running.as_deref() == Some(version);
    if is_running {
        dialog::log::info(running_line(running.as_deref(), version))?;
    }
    let is_restarted = is_running && !is_current;
    if !is_restarted && outdated.is_empty() {
        return Ok(MODIFY.into());
    }
    let question = if is_restarted {
        "Restart Gage now to use the new version?"
    } else {
        "Update Gage in your coding agents now?"
    };
    if !cli::confirm(question).initial_value(true).interact()? {
        return Ok(MODIFY.into());
    }
    let mut outcome = Outcome::default();
    if is_restarted {
        step("Restarting Gage", || -> anyhow::Result<()> {
            cmd_hub::restart_if_running()?;
            cmd_connector::restart_if_running()?;
            Ok(())
        })?;
        outcome.changes.push(format!("Restarted Gage as {version}"));
        // The tray that is shown is the earlier program too.
        if tray_app::is_shown() {
            tray_app::install()?;
            tray_app::start()?;
        }
    }
    let (updated, failed) = step("Configuring Gage", || give_hub_to(&outdated));
    if !updated.is_empty() {
        let agents = labels(&updated);
        outcome.changes.push(format!("Updated Gage in {agents}"));
    }
    outcome.problems.extend(failed);
    outcome.show()?;
    Ok(MODIFY.into())
}

/// What the user is told of the Gage that runs in the background, which
/// says that it is version `running` when it says, as this program of
/// version `version` was installed.
fn running_line(running: Option<&str>, version: &str) -> String {
    match running {
        Some(running) if running == version => {
            format!("Gage {version} is running in the background.")
        }
        Some(running) => format!(
            "Gage {running} is running in the background. It keeps running until it is \
             restarted."
        ),
        None => "An earlier Gage is running in the background. It keeps running until it is \
                 restarted."
            .to_string(),
    }
}

/// Whether this computer runs a hub or joined one.
fn is_set_up() -> anyhow::Result<bool> {
    Ok(role()?.is_some())
}

/// What this computer is, or `None` when Gage is not set up on it.
pub fn role() -> anyhow::Result<Option<Place>> {
    let joined = Joined::load().context("reading the hub that was joined")?;
    Ok(match joined {
        Some(_) => Some(Place::Elsewhere),
        None if cmd_hub::runs_here()? => Some(Place::Here),
        None => None,
    })
}

/// Where the hub of this computer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Here,
    Elsewhere,
}

/// What the user of a computer that is set up wants to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    /// Change the settings.
    Change,
    /// Leave the hub that this computer joined.
    Leave,
    /// Join a hub on another computer, from one that runs a hub.
    Join,
    Exit,
}

/// A source that the user can choose: the sessions of one agent.
struct Candidate {
    source: Source,
    /// The agent that writes the sessions, when Gage can give it the hub.
    agent: Option<Agent>,
    sessions: Vec<Session>,
}

impl Candidate {
    /// Whether the source is the agent's own directory, and not one that
    /// the config names.
    fn is_default(&self) -> bool {
        self.source.name == self.source.collector.session_type()
    }

    /// What the user calls the source.
    fn name(&self) -> String {
        let agent = match self.agent {
            Some(agent) => agent.label(),
            None => self.source.collector.session_type(),
        };
        if self.is_default() {
            agent.to_string()
        } else {
            format!("{}: {agent}", self.source.name)
        }
    }
}

/// `name`, as wide as `width`, and how many sessions it has, so that the
/// counts of a list are in a column.
fn counted(name: &str, width: usize, sessions: usize) -> String {
    let noun = if sessions == 1 { "session" } else { "sessions" };
    format!("{name:width$}  {sessions:>5} {noun}")
}

/// What Gage does, shown to a new user.
const WELCOME: &str = "Gage gives you instant access to your coding agent sessions across \
                       harnesses and computers.";

const PRIVACY: &str = "Sessions are always kept on your computer. When searching across \
                       computers, sessions are encrypted to ensure only you can read them.";

/// What this run did, and what went wrong, each said in one block at the
/// end.
#[derive(Default)]
pub struct Outcome {
    pub changes: Vec<String>,
    pub problems: Vec<String>,
}

impl Outcome {
    /// Show the blocks. A run that did nothing says so.
    pub fn show(&self) -> io::Result<()> {
        if self.changes.is_empty() {
            dialog::log::step("No changes")?;
        } else {
            // The title is what is read first, and the lines are dim.
            let changes = block("Changes", &self.changes);
            let mut lines = changes.lines();
            let title = lines.next().unwrap_or_default().to_string();
            // Each line is styled by itself, since the dialog draws a bar
            // between.
            let dim: Vec<_> = lines.map(|line| style(line).dim().to_string()).collect();
            dialog::log::step(format!("{title}\n{}", dim.join("\n")))?;
        }
        if !self.problems.is_empty() {
            dialog::log::warning(block("Problems", &self.problems))?;
        }
        Ok(())
    }
}

/// A block of the dialog: `title`, an empty line, and `lines`, each
/// wrapped to the width of the dialog.
fn block(title: &str, lines: &[String]) -> String {
    let term = Term::stdout();
    let lines: Vec<_> = lines
        .iter()
        .map(|line| dialog::wrap_text(&term, line))
        .collect();
    format!("{title}\n\n{}", lines.join("\n"))
}

fn set_up(args: &InitArgs) -> Result<DialogResult, DialogError> {
    if !args.yes && !io::stdin().is_terminal() {
        return Err(DialogError::Failed(dialog::NOT_A_TERMINAL.to_string()));
    }
    // Before anything is asked or changed, so that no setup is left half done.
    if !service::is_available() {
        return Err(service::unavailable("Gage", "gage hub start --foreground").into());
    }
    let path = config::path();
    let mut config = Config::load(&path)?;
    let earlier = config.clone();
    let current = role()?;
    let mut outcome = Outcome::default();
    // Whether the settings are asked about.
    let mut is_asked = !args.yes;
    // The hub that was joined in this run, and whether a hub here gives
    // way to it.
    let mut joined_now = None;
    let mut is_moved = false;

    // A new user is offered the tray, and a later run keeps what there is.
    let has_tray = tray::has_tray();
    let mut wants_tray = tray_app::is_installed();

    let found;
    let place = match current {
        None => {
            welcome(args.yes)?;
            let place = if args.yes { Place::Here } else { ask_place()? };
            if place == Place::Elsewhere {
                joined_now = Some(ask_ticket_and_join()?);
            }
            found = step("Looking for sources", || candidates(&config));
            place
        }
        Some(now) => {
            found = step("Looking for sources", || candidates(&config));
            let hub = step("Checking the hub", || hub_name(now));
            let mut place = now;
            if !args.yes {
                show_state(now, hub.as_ref(), &config, &found, has_tray)?;
                match ask_task(now)? {
                    Task::Exit => return Ok("No changes".into()),
                    Task::Leave => return leave(hub),
                    Task::Join => {
                        confirm_stopping_hub()?;
                        joined_now = Some(ask_ticket_and_join()?);
                        // The settings were just shown, and stay.
                        is_asked = false;
                        is_moved = true;
                        place = Place::Elsewhere;
                    }
                    Task::Change => {}
                }
            }
            place
        }
    };

    let chosen = choose_sources(is_asked, &mut config, found, place)?;
    if is_asked {
        choose_projects(&mut config, &chosen)?;
    }
    choose_since(args, is_asked, &mut config, &chosen)?;
    if is_asked && has_tray {
        wants_tray = ask_tray(current.is_none() || wants_tray)?;
    }

    let has_sources = !chosen.is_empty();
    if place == Place::Here && config.hub.connector != has_sources {
        config.hub.connector = has_sources;
        config.hub.save(&path)?;
    }
    let is_changed = config.connect != earlier.connect;
    if is_changed {
        config.connect.save(&path)?;
    }
    // A new computer changed no setting: it had none.
    if current.is_some() {
        outcome.changes.extend(setting_changes(&earlier, &config));
    }

    // What runs with the settings as they were is started again.
    let was_running = match place {
        Place::Here => cmd_hub::is_service_running(),
        Place::Elsewhere => cmd_connector::is_service_running(),
    };
    let is_started = current.is_none() || is_moved || is_changed || !was_running;
    // What the connector says from here on is of this run.
    let started = SystemTime::now();
    if is_started {
        let label = if was_running {
            "Restarting Gage"
        } else {
            "Starting Gage"
        };
        step(label, || start(place))?;
    }
    let url = match place {
        Place::Here => cmd_hub::url(),
        Place::Elsewhere => {
            // The connector has the pipe to the hub. This program has one
            // of its own only when the connector does not.
            link::start(false)?;
            let joined = Joined::load().context("reading the hub that was joined")?;
            joined.context("this computer has not joined a hub")?.url()
        }
    };
    if let Some(id) = &joined_now {
        let hub = step("Checking the hub", || hub_name(Place::Elsewhere));
        let hub = hub.unwrap_or_else(|| HubName::of(id));
        outcome.changes.push(format!("Joined hub {hub}"));
        if is_moved {
            let stopped = "Stopped the hub on this computer";
            outcome.changes.push(stopped.to_string());
        }
    } else if current.is_none() {
        // That Gage was started again on a computer that is set up is not
        // said: it runs, which is all its user wants to know.
        let started = "Started the hub on this computer";
        outcome.changes.push(started.to_string());
    }
    if let Some(hint) = service::linger_hint("Gage") {
        dialog::log::info(hint)?;
    }

    let client = Client::new(&url);
    let agents = agents_of(&chosen);
    let (added, failed) = step("Configuring Gage", || give_hub_to(&agents));
    if !added.is_empty() {
        let agents = labels(&added);
        outcome.changes.push(format!("Added Gage to {agents}"));
    }
    outcome.problems.extend(failed);
    if has_tray {
        match step("Configuring Gage", || apply_tray(wants_tray)) {
            Ok(change) => outcome.changes.extend(change),
            Err(e) => outcome.problems.push(format!("The tray: {e:#}")),
        }
    }

    let mut is_left = false;
    if has_sources && is_started {
        match wait_for_copy(started)? {
            Copied::UpToDate { sent, failed } => {
                if sent > 0 {
                    let sent = count(sent, "session");
                    outcome.changes.push(format!("Copied {sent}"));
                }
                if failed > 0 {
                    let failed = count(failed, "session");
                    outcome
                        .problems
                        .push(format!("{failed} could not be copied"));
                }
            }
            Copied::Left => is_left = true,
        }
    }
    if !is_left {
        outcome.problems.extend(check(&client, &agents));
    }
    outcome.show()?;
    if is_left {
        return Err(DialogError::Failed(
            "Stopped. Gage goes on copying in the background.".to_string(),
        ));
    }
    if !outcome.problems.is_empty() {
        return Err(DialogError::Failed(
            "Gage has a problem. Run 'gage status' for the details.".to_string(),
        ));
    }
    Ok("Gage is running without issues".into())
}

/// Show a spinner with `label` while `f` runs. Nothing is left of it.
pub fn step<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let spinner = cli::spinner();
    spinner.start(label);
    let result = f();
    spinner.clear();
    result
}

/// Tell a new user what Gage does, and ask whether to go on.
fn welcome(yes: bool) -> Result<(), DialogError> {
    let term = Term::stdout();
    let welcome = dialog::wrap_text(&term, WELCOME);
    // Each line is styled by itself, since the dialog draws a bar between.
    let privacy: Vec<_> = dialog::wrap_text(&term, PRIVACY)
        .lines()
        .map(|line| style(line).bold().to_string())
        .collect();
    dialog::log::info(format!("{welcome}\n\n{}", privacy.join("\n")))?;
    dialog::confirm_prompt(yes, "Continue?", true)
}

/// Ask a new user how to set Gage up. A hub on this computer is first,
/// since it is what nearly every new user wants.
fn ask_place() -> io::Result<Place> {
    cli::select("How do you want to set up Gage?")
        .item(
            Place::Here,
            "On this computer (choose this if you're new to Gage)",
            "",
        )
        .item(Place::Elsewhere, "Join a hub on another computer", "")
        .interact()
}

/// The hub that this computer uses, as the user is told it: the start of
/// its id, and what its computer is called when that is known.
#[derive(Debug, Clone, PartialEq)]
pub struct HubName {
    id: String,
    site: Option<String>,
}

impl HubName {
    /// A hub of which only the start of its id is known.
    fn of(id: &str) -> Self {
        Self {
            id: id.to_string(),
            site: None,
        }
    }
}

impl fmt::Display for HubName {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.site {
            Some(site) => write!(f, "{} ({site})", self.id),
            None => write!(f, "{}", self.id),
        }
    }
}

/// The hub that a computer with a hub at `place` uses, or `None` when it
/// is not known which.
pub fn hub_name(place: Place) -> Option<HubName> {
    match place {
        Place::Here => Some(HubName {
            id: cmd_hub::own_id()?,
            site: Config::load(&config::path())
                .and_then(|config| config.site())
                .ok(),
        }),
        Place::Elsewhere => {
            let joined = Joined::load().ok().flatten()?;
            Some(HubName {
                id: short(&joined.hub.id).to_string(),
                site: cmd_hub::joined_site(&joined),
            })
        }
    }
}

/// What the dialog says first of a computer that is set up: what it is.
fn role_line(place: Place, hub: Option<&HubName>) -> String {
    let hub = hub.map_or_else(String::new, |hub| format!(" {hub}"));
    match place {
        Place::Here => format!("This computer is running as hub{hub}"),
        Place::Elsewhere => format!("This computer is connected to hub{hub}"),
    }
}

/// What the config says of the sources, as the user reads it.
fn sources_said(config: &Config, found: &[Candidate]) -> String {
    let chosen = found
        .iter()
        .filter(|candidate| config.connect.sources.has(&candidate.source.name));
    let names: Vec<_> = chosen.map(Candidate::name).collect();
    if names.is_empty() {
        "None".to_string()
    } else {
        names.join(", ")
    }
}

/// What the config says of the projects, as the user reads it.
fn projects_said(config: &Config) -> String {
    match config.connect.projects.len() {
        0 => "All".to_string(),
        n => format!("{n} selected"),
    }
}

/// What the config says of how far back sessions are copied, as the user
/// reads it.
fn history_said(config: &Config) -> String {
    match config.connect.since {
        Some(since) => format!("Since {}", since.date_naive()),
        None => "Everything".to_string(),
    }
}

/// A row of the settings. The label is dim, so that the
/// value is what is read.
fn setting(label: &str, value: &str) -> String {
    format!("{}  {value}", style(format!("{label:9}")).dim())
}

/// Show what a computer that is set up is, and how it copies sessions.
fn show_state(
    place: Place,
    hub: Option<&HubName>,
    config: &Config,
    found: &[Candidate],
    has_tray: bool,
) -> io::Result<()> {
    dialog::log::info(role_line(place, hub))?;
    let mut rows = vec![
        setting("Sources", &sources_said(config, found)),
        setting("Projects", &projects_said(config)),
        setting("History", &history_said(config)),
    ];
    // A desktop with no place for the icon has no such setting.
    if has_tray {
        rows.push(setting("Tray", tray_said(tray_app::is_installed())));
    }
    dialog::log::info(block("Settings", &rows))
}

/// Whether Gage is in the tray, as the user reads it.
fn tray_said(is_installed: bool) -> &'static str {
    if is_installed { "On" } else { "Off" }
}

/// Ask whether Gage is to be in the tray, with `earlier` selected.
fn ask_tray(earlier: bool) -> io::Result<bool> {
    cli::confirm(format!("Add Gage to your {}?", tray_app::PLACE))
        .initial_value(earlier)
        .interact()
}

/// Have Gage in the tray, or not, as the user `wants`. Returns what was
/// changed, when anything was.
fn apply_tray(wants: bool) -> anyhow::Result<Option<String>> {
    let place = tray_app::PLACE;
    match (wants, tray_app::is_installed()) {
        (true, false) => {
            tray_app::install()?;
            tray_app::start()?;
            Ok(Some(format!("Added Gage to your {place}")))
        }
        (false, true) => {
            tray_app::uninstall()?;
            Ok(Some(format!("Removed Gage from your {place}")))
        }
        // One that the user quit is shown again.
        (true, true) if !tray_app::is_shown() => {
            tray_app::start()?;
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// The settings that differ between `earlier` and `now`, each as a line
/// of the changes: what it was and what it is.
fn setting_changes(earlier: &Config, now: &Config) -> Vec<String> {
    let names = |config: &Config| match &config.connect.sources {
        Sources::All => "All".to_string(),
        Sources::Named(names) if names.is_empty() => "None".to_string(),
        Sources::Named(names) => names.join(", "),
    };
    // A list of the same length can still hold other projects.
    let is_other = earlier.connect.projects != now.connect.projects;
    let rows = [
        ("Sources", names(earlier), names(now), false),
        (
            "Projects",
            projects_said(earlier),
            projects_said(now),
            is_other,
        ),
        ("History", history_said(earlier), history_said(now), false),
    ];
    rows.into_iter()
        .filter(|(_, was, is, is_other)| was != is || *is_other)
        .map(|(label, was, is, _)| format!("{label}: {was} → {is}"))
        .collect()
}

/// Ask the user of a computer that is set up what to do.
fn ask_task(place: Place) -> io::Result<Task> {
    let prompt = cli::select("What do you want to do?").item(Task::Change, "Change settings", "");
    let prompt = match place {
        Place::Here => prompt.item(Task::Join, "Join a hub on another computer", ""),
        Place::Elsewhere => prompt.item(Task::Leave, "Leave this hub", ""),
    };
    prompt
        .item(Task::Exit, "Exit this command without making changes", "")
        .interact()
}

/// Say what joining another hub ends for a computer that runs one, and
/// ask whether to go on.
fn confirm_stopping_hub() -> Result<(), DialogError> {
    if cmd_hub::runs_in_terminal()? {
        return Err(guided(
            "the hub of this computer is running in a terminal",
            "Press Ctrl+C there to stop it, and run 'gage init' again.",
        )
        .into());
    }
    dialog::log::warning(stopping_hub(cmd_hub::joined_count()))?;
    dialog::confirm_prompt(false, "Continue?", false)
}

/// What a user is told before the hub of this computer is stopped, which
/// `sites` computers joined.
fn stopping_hub(sites: usize) -> String {
    let stops = dialog::about_to("stop the hub on this computer");
    let kept = "Session data on this computer will NOT be deleted.";
    match sites {
        0 => format!("{stops}\n\n{kept}"),
        1 => format!("{stops} 1 joined site will no longer have access to it.\n\n{kept}"),
        n => format!("{stops} {n} joined sites will no longer have access to it.\n\n{kept}"),
    }
}

/// Have this computer use the hub that it joined no longer, once the user
/// agrees. The connector is stopped, the agents no longer have the hub,
/// and the hub is told.
fn leave(hub: Option<HubName>) -> Result<DialogResult, DialogError> {
    let joined = Joined::load().context("reading the hub that was joined")?;
    let Some(joined) = joined else {
        return Err(DialogError::Failed(
            "This computer has not joined a hub".to_string(),
        ));
    };
    let hub = hub.unwrap_or_else(|| HubName::of(short(&joined.hub.id)));
    dialog::confirm_prompt(false, &format!("Leave hub {hub}?"), false)?;
    let (removed, is_told) = step("Leaving the hub", || -> anyhow::Result<_> {
        cmd_connector::remove_service()?;
        // It would go on with a token that is gone.
        if gage_connector::run::is_running()? {
            return Err(guided(
                "a connector is running in a terminal",
                "Press Ctrl+C there to stop it, and run 'gage init' again.",
            ));
        }
        let has_hub = |agent: &Agent| agent.has_gage() != Has::No;
        let agents = agent::installed().into_iter().filter(has_hub);
        let removed: Vec<Agent> = agents
            .filter(|agent| agent.remove_server().is_ok())
            .collect();
        Ok((removed, cmd_join::forget(&joined)?))
    })?;
    let mut outcome = Outcome::default();
    let stopped = "Stopped copying sessions from this computer";
    outcome.changes.push(stopped.to_string());
    if !removed.is_empty() {
        let agents = labels(&removed);
        outcome.changes.push(format!("Removed Gage from {agents}"));
    }
    outcome.changes.push(format!("Left hub {hub}"));
    if is_told.is_err() {
        outcome.problems.push(
            "The hub was not told. It still lists this computer. Use 'gage hub remove' there \
             to remove it."
                .to_string(),
        );
    }
    outcome.show()?;
    Ok("This computer no longer uses a hub".into())
}

/// What the user calls each of `agents`, with commas between.
pub fn labels(agents: &[Agent]) -> String {
    let labels: Vec<_> = agents.iter().map(|agent| agent.label()).collect();
    labels.join(", ")
}

/// Ask for a ticket and join its hub. Returns the start of the id of the
/// hub. A ticket that does not work is asked for again, with what to do on
/// the hub computer, so nothing has to be run again here.
pub fn ask_ticket_and_join() -> Result<String, DialogError> {
    let command = style("gage hub invite").cyan();
    dialog::log::info(format!(
        "You need a ticket to join a hub.\n\nTo get a ticket, run this command on the hub \
         computer:\n\n  {command}"
    ))?;
    loop {
        let text: String = cli::input("Paste the ticket here:")
            .validate(|text: &String| match cmd_join::ticket_in(text) {
                Ok(_) => Ok(()),
                Err(_) => Err(NOT_A_TICKET),
            })
            .interact()?;
        let ticket = cmd_join::ticket_in(&text)
            .map_err(|_no_ticket| DialogError::Failed(NOT_A_TICKET.to_string()))?;
        match step("Joining the hub", || cmd_join::join(ticket)) {
            Ok(hub) => return Ok(hub),
            Err(e) => {
                dialog::log::error(dialog::sentence(&format!("{e:#}")))?;
                if let Some(fix) = guidance(&e) {
                    dialog::log::remark(fix)?;
                }
            }
        }
    }
}

/// What the ticket prompt says of text that is no ticket.
const NOT_A_TICKET: &str = "This is not a ticket. Paste the full ticket.";

/// The sources that the user can choose from: those whose agent is
/// installed, and those that have sessions.
fn candidates(config: &Config) -> Vec<Candidate> {
    let installed = agent::installed();
    let (sources, _) = collect::known(config);
    let mut found = Vec::new();
    for source in sources {
        let agent = agent::named(source.collector.session_type());
        let is_default = source.name == source.collector.session_type();
        let is_installed = is_default && agent.is_some_and(|agent| installed.contains(&agent));
        if !source.is_present() && !is_installed {
            continue;
        }
        // A source that cannot be read has no sessions to copy.
        let sessions = source.sessions().unwrap_or_default();
        found.push(Candidate {
            source,
            agent,
            sessions,
        });
    }
    found
}

/// Ask which of `found` to copy, and keep the answer as `connect.sources`.
/// Returns those chosen. When it is not asked, they are the ones that the
/// config chooses, which is all of them unless it says otherwise.
fn choose_sources(
    is_asked: bool,
    config: &mut Config,
    mut found: Vec<Candidate>,
    place: Place,
) -> Result<Vec<Candidate>, DialogError> {
    let earlier = config.connect.sources.clone();
    if !is_asked {
        found.retain(|candidate| earlier.has(&candidate.source.name));
        return Ok(found);
    }
    if found.is_empty() {
        let none = "No coding agent was found on this computer.";
        // A hub with no sources still keeps the sessions of other computers.
        if place == Place::Elsewhere {
            return Err(DialogError::Failed(none.to_string()));
        }
        dialog::log::warning(format!(
            "{none} The hub will keep the sessions of the computers that join it."
        ))?;
        config.connect.sources = Sources::Named(Vec::new());
        return Ok(found);
    }
    let chosen = found.iter().enumerate();
    let chosen = chosen.filter(|(_, candidate)| earlier.has(&candidate.source.name));
    let mut selected: Vec<usize> = chosen.map(|(at, _)| at).collect();
    if selected.is_empty() {
        selected = (0..found.len()).collect();
    }
    let mut prompt = cli::multiselect("Which sources do you want Gage to copy?")
        .initial_values(selected)
        // A hub can run with no source of its own.
        .required(place == Place::Elsewhere);
    let width = found.iter().map(|candidate| candidate.name().len()).max();
    let width = width.unwrap_or(0);
    for (at, candidate) in found.iter().enumerate() {
        let row = counted(&candidate.name(), width, candidate.sessions.len());
        prompt = prompt.item(at, row, "");
    }
    let picked = prompt.interact()?;
    let mut at = 0;
    found.retain(|_| {
        at += 1;
        picked.contains(&(at - 1))
    });
    let names = found.iter().map(|c| c.source.name.clone()).collect();
    config.connect.sources = Sources::Named(names);
    Ok(found)
}

/// How many projects the list shows at once.
const PROJECT_ROWS: usize = 15;

/// The columns of a row of the project list that are not its directory:
/// the gutter and the box, and the count of sessions.
const ROW_MARGIN: usize = 7 + 16;

/// Ask which projects to copy, and keep the answer as `connect.projects`.
/// All projects is an empty list, which also takes in projects that come
/// later. A project is the directory that sessions ran in, by itself: one
/// that is selected takes in none below it.
fn choose_projects(config: &mut Config, chosen: &[Candidate]) -> Result<(), DialogError> {
    let total: usize = chosen.iter().map(|c| c.sessions.len()).sum();
    let earlier: Vec<PathBuf> = config
        .connect
        .projects
        .iter()
        .map(|path| expand_home(path))
        .collect();
    if total == 0 && earlier.is_empty() {
        return Ok(());
    }
    let is_selected = cli::select("Which projects do you want Gage to copy?")
        .item(false, "All projects", "")
        .item(true, "Selected projects", "")
        .initial_value(!earlier.is_empty())
        .interact()?;
    if !is_selected {
        config.connect.projects.clear();
        return Ok(());
    }
    // Each session says its project in its first records.
    let mut projects: BTreeMap<PathBuf, usize> = BTreeMap::new();
    {
        let mut indicator = Indicator::start("Reading your projects");
        let mut done = 0;
        for candidate in chosen {
            for session in &candidate.sessions {
                if dialog::interrupted() {
                    return Err(DialogError::Canceled);
                }
                if let Ok(Some(directory)) = candidate.source.directory(session) {
                    *projects.entry(directory).or_default() += 1;
                }
                done += 1;
                indicator.set(done, total);
            }
        }
    }
    // What was selected before stays in the list, also with no sessions.
    for directory in &earlier {
        projects.entry(directory.clone()).or_default();
    }
    if projects.is_empty() {
        dialog::log::warning("No session says its project yet, so all projects are copied.")?;
        return Ok(());
    }
    // The largest first, since those are the ones the user knows.
    let mut rows: Vec<(PathBuf, usize)> = projects.into_iter().collect();
    rows.sort_by(|(a, a_sessions), (b, b_sessions)| b_sessions.cmp(a_sessions).then(a.cmp(b)));
    let names: Vec<String> = rows.iter().map(|(directory, _)| shown(directory)).collect();
    // A long directory is cut short, so that its count stays on the screen.
    let room = (Term::stderr().size().1 as usize).saturating_sub(ROW_MARGIN);
    let width = names.iter().map(String::len).max().unwrap_or(0);
    let width = width.min(room.max(20));
    let labels: Vec<String> = names
        .iter()
        .zip(&rows)
        .map(|(name, (_, sessions))| counted(&truncate_str(name, width, "…"), width, *sessions))
        .collect();
    let is_earlier = |directory: &PathBuf| earlier.is_empty() || earlier.contains(directory);
    let selected = rows.iter().map(|(directory, _)| is_earlier(directory));
    let selected = pick::pick(
        "Which projects?",
        &labels,
        selected.collect(),
        "project",
        PROJECT_ROWS,
    )?;
    let picked = names.into_iter().zip(selected);
    config.connect.projects = picked
        .filter(|(_, is_selected)| *is_selected)
        .map(|(name, _)| name)
        .collect();
    Ok(())
}

/// How far back sessions are copied.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Back {
    /// As the config says already.
    Current,
    Everything,
    Days(u32),
    /// Only what changes from now on.
    New,
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Ask how far back to copy, and keep the answer as `connect.since`. The
/// command line answers in place of the user when it says.
fn choose_since(
    args: &InitArgs,
    is_asked: bool,
    config: &mut Config,
    chosen: &[Candidate],
) -> Result<(), DialogError> {
    let now = SystemTime::now();
    if let Some(since) = args.from.since(now) {
        config.connect.copy_since(since);
        return Ok(());
    }
    if !is_asked {
        return Ok(());
    }
    // Only the sessions of the projects that are copied count.
    let places = Places::new(config);
    let modified: Vec<SystemTime> = step("Counting your sessions", || {
        let sessions = chosen
            .iter()
            .flat_map(|c| c.sessions.iter().map(move |session| (&c.source, session)));
        sessions
            .filter(|(source, session)| places.has(source, session))
            .map(|(_, session)| session.modified)
            .collect()
    });
    let earlier = config.connect.since;
    if modified.is_empty() && earlier.is_none() {
        return Ok(());
    }
    let since = |time: SystemTime| modified.iter().filter(|m| **m >= time).count();
    let days = |days: u32| now.checked_sub(DAY * days).unwrap_or(UNIX_EPOCH);
    let mut choices = Vec::new();
    if let Some(earlier) = earlier {
        let label = format!("Current setting: since {}", earlier.date_naive());
        choices.push((Back::Current, label, since(SystemTime::from(earlier))));
    }
    choices.extend([
        (
            Back::Everything,
            "Everything".to_string(),
            since(UNIX_EPOCH),
        ),
        (
            Back::Days(30),
            "The last 30 days".to_string(),
            since(days(30)),
        ),
        (Back::Days(7), "The last 7 days".to_string(), since(days(7))),
    ]);
    let width = choices.iter().map(|(_, label, _)| label.len()).max();
    let width = width.unwrap_or(0);
    let mut prompt = cli::select("How far back do you want Gage to copy?");
    for (back, label, sessions) in &choices {
        prompt = prompt.item(*back, counted(label, width, *sessions), "");
    }
    let back = prompt.item(Back::New, "Only new sessions", "").interact()?;
    match back {
        Back::Current => {}
        Back::Everything => config.connect.since = None,
        Back::Days(n) => config.connect.copy_since(days(n)),
        Back::New => config.connect.copy_since(now),
    }
    Ok(())
}

/// Start what keeps Gage running, as a service of this program: the hub,
/// which copies the sessions of its own computer when there are sources,
/// or the connector on a computer that joined a hub.
fn start(place: Place) -> anyhow::Result<()> {
    match place {
        Place::Here => {
            // The hub copies, and only one connector can run.
            cmd_connector::remove_service()?;
            cmd_hub::start_as_service()
        }
        Place::Elsewhere => {
            // A hub that ran here gives way to the one that was joined.
            cmd_hub::remove_service()?;
            cmd_connector::start_as_service()
        }
    }
}

/// The agents of `chosen` that are installed, each once.
fn agents_of(chosen: &[Candidate]) -> Vec<Agent> {
    let installed = agent::installed();
    let mut agents: Vec<Agent> = Vec::new();
    for agent in chosen.iter().filter_map(|candidate| candidate.agent) {
        if installed.contains(&agent) && !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    agents
}

/// Give Gage to each of `agents` that does not have it as this program.
/// Returns the agents that were given it, and what to tell the user of
/// those for which that failed. A failure does not stop setup, since
/// copying works without it.
fn give_hub_to(agents: &[Agent]) -> (Vec<Agent>, Vec<String>) {
    let (mut added, mut failed) = (Vec::new(), Vec::new());
    for agent in agents {
        if agent.has_gage() == Has::This {
            continue;
        }
        match agent.add_server() {
            Ok(()) => added.push(*agent),
            Err(e) => failed.push(format!("{} cannot use Gage: {e:#}", agent.label())),
        }
    }
    (added, failed)
}

/// How the first copy ended.
enum Copied {
    /// The hub has all sessions but those that `failed`, of which `sent`
    /// were sent in this run.
    UpToDate { sent: usize, failed: usize },
    /// The user pressed Ctrl+C. The copying goes on in the background.
    Left,
}

/// How long the connector has to start copying.
const COPY_START: Duration = Duration::from_secs(60);

/// How often the connector is asked how the copying stands.
const COPY_LOOK: Duration = Duration::from_millis(200);

/// Show how the copying stands until the hub has all sessions. Only what
/// the connector said since `started` counts, since what it said before is
/// of an earlier run.
fn wait_for_copy(started: SystemTime) -> Result<Copied, DialogError> {
    let started = started
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let started = i64::try_from(started).unwrap_or(0);
    let mut indicator = Indicator::start("Copying sessions");
    let mut lacked = None;
    let waited = Instant::now();
    loop {
        if dialog::interrupted() {
            return Ok(Copied::Left);
        }
        let said = Activity::load().context("reading how the connector stands")?;
        match said
            .filter(|said| said.updated >= started)
            .map(|said| said.phase)
        {
            Some(Phase::Copying { done, total }) => {
                lacked.get_or_insert(total.saturating_sub(done));
                indicator.set(done, total);
            }
            Some(Phase::UpToDate { failed, .. }) => {
                let sent = lacked.unwrap_or(0).saturating_sub(failed);
                return Ok(Copied::UpToDate { sent, failed });
            }
            Some(Phase::Failed { reason }) => {
                let reason = reason.lines().next().unwrap_or_default();
                return Err(DialogError::Failed(format!(
                    "Sessions are not copied: {reason}"
                )));
            }
            // It has not started, or the hub does not answer it yet.
            _ if lacked.is_none() && waited.elapsed() > COPY_START => {
                return Err(DialogError::Failed(
                    "Sessions are not copied yet. Run 'gage status' for the details.".to_string(),
                ));
            }
            _ => {}
        }
        thread::sleep(COPY_LOOK);
    }
}

/// How long what was just started has to say that it is healthy.
const SETTLE_TIME: Duration = Duration::from_secs(20);

/// Check what `gage status` checks, one after the other behind one
/// spinner. Returns what is wrong, each as one line.
fn check(client: &Client, agents: &[Agent]) -> Vec<String> {
    let spinner = cli::spinner();
    spinner.start("Checking the hub");
    let hub = cmd_hub::report();
    let mcp = cmd_mcp::report(client);
    spinner.set_message("Checking the background service");
    let waited = Instant::now();
    let mut connector = cmd_connector::report();
    // What was just started takes a moment to say how it stands.
    while connector.as_ref().is_ok_and(|said| said.level != Level::Ok)
        && waited.elapsed() < SETTLE_TIME
    {
        thread::sleep(Duration::from_millis(250));
        connector = cmd_connector::report();
    }
    let mut problems = Vec::new();
    let hub_is_ok = match hub {
        Ok(hub) => {
            let found = problems_of(hub.lines, |_| true);
            let is_ok = found.is_empty();
            problems.extend(found);
            is_ok
        }
        Err(e) => {
            problems.push(format!("Hub: {e:#}"));
            false
        }
    };
    match connector {
        Ok(connector) => problems.extend(problems_of(connector.lines, |_| true)),
        Err(e) => problems.push(format!("Background service: {e:#}")),
    }
    // That the hub does not answer is said once.
    if hub_is_ok {
        problems.extend(problems_of(mcp.lines.clone(), |label| label == "Hub"));
    }
    for agent in agents {
        spinner.set_message(format!("Checking {}", agent.label()));
        problems.extend(problems_of(mcp.lines.clone(), |label| {
            label == agent.label()
        }));
    }
    spinner.clear();
    problems
}

/// What is wrong in the rows of `lines` whose label `is_wanted`, each as
/// one line.
fn problems_of(lines: Vec<StatusLine>, is_wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let rows = lines.into_iter().filter_map(|line| match line {
        StatusLine::Row(row) => Some(row),
        StatusLine::Heading(_) | StatusLine::Blank => None,
    });
    rows.filter(|row| row.tone == Some(Tone::Bad) && is_wanted(&row.label))
        .map(|row| format!("{}: {}", row.label, row.value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_that_is_set_up_is_said_to_be_a_hub_or_connected_to_one() {
        let hub = HubName {
            id: "d70a4108da".to_string(),
            site: Some("ada@box".to_string()),
        };
        assert_eq!(
            role_line(Place::Elsewhere, Some(&hub)),
            "This computer is connected to hub d70a4108da (ada@box)"
        );
        assert_eq!(
            role_line(Place::Here, Some(&hub)),
            "This computer is running as hub d70a4108da (ada@box)"
        );
        // A hub that does not say what it is called is known by its id.
        let hub = HubName::of("d70a4108da");
        assert_eq!(
            role_line(Place::Elsewhere, Some(&hub)),
            "This computer is connected to hub d70a4108da"
        );
        assert_eq!(
            role_line(Place::Here, None),
            "This computer is running as hub"
        );
    }

    #[test]
    fn an_upgrade_says_what_runs_in_the_background() {
        let same = running_line(Some("0.6.1"), "0.6.1");
        assert_eq!(same, "Gage 0.6.1 is running in the background.");
        let earlier = running_line(Some("0.6.0"), "0.6.1");
        assert!(earlier.starts_with("Gage 0.6.0 is running"), "{earlier}");
        assert!(earlier.ends_with("until it is restarted."), "{earlier}");
        assert!(running_line(None, "0.6.1").starts_with("An earlier Gage"));
    }

    #[test]
    fn the_settings_are_said_as_the_user_reads_them() {
        let mut config = Config::default();
        assert_eq!(projects_said(&config), "All");
        assert_eq!(history_said(&config), "Everything");
        config.connect.projects = vec!["~/a".to_string(), "~/b".to_string()];
        assert_eq!(projects_said(&config), "2 selected");
        let row = setting("Sources", "None");
        assert_eq!(console::strip_ansi_codes(&row), "Sources    None");
    }

    #[test]
    fn only_the_settings_that_changed_are_listed() {
        let earlier = Config::default();
        let mut now = earlier.clone();
        assert!(setting_changes(&earlier, &now).is_empty());
        now.connect.sources = Sources::Named(vec!["claude".to_string()]);
        now.connect.projects = vec!["~/a".to_string()];
        assert_eq!(
            setting_changes(&earlier, &now),
            ["Sources: All → claude", "Projects: All → 1 selected"]
        );
        // Another project in a list of the same length is a change.
        let mut other = now.clone();
        other.connect.projects = vec!["~/b".to_string()];
        assert_eq!(
            setting_changes(&now, &other),
            ["Projects: 1 selected → 1 selected"]
        );
    }

    #[test]
    fn the_counts_of_a_list_are_in_a_column() {
        assert_eq!(
            counted("Claude Code", 11, 2540),
            "Claude Code   2540 sessions"
        );
        assert_eq!(counted("Codex", 11, 1), "Codex            1 session");
    }

    #[test]
    fn stopping_the_hub_says_how_many_sites_lose_it() {
        assert!(!stopping_hub(0).contains("joined site"));
        assert!(stopping_hub(1).contains("1 joined site will"));
        assert!(stopping_hub(3).contains("3 joined sites will"));
        assert!(stopping_hub(3).ends_with("will NOT be deleted."));
    }

    #[test]
    fn only_the_rows_that_are_wrong_and_wanted_are_problems() {
        let row = |label: &str, value: &str, tone| {
            StatusLine::Row(crate::table::StatusRow {
                label: label.to_string(),
                value: value.to_string(),
                tone,
                fix: None,
            })
        };
        let lines = vec![
            row("Hub", "Running", Some(Tone::Good)),
            StatusLine::Blank,
            row("Codex", "Not installed", Some(Tone::Bad)),
            row("Claude Code", "Not installed", Some(Tone::Bad)),
            row("Site", "ada@box", None),
        ];
        assert_eq!(
            problems_of(lines.clone(), |_| true),
            ["Codex: Not installed", "Claude Code: Not installed"]
        );
        assert_eq!(
            problems_of(lines, |label| label == "Codex"),
            ["Codex: Not installed"]
        );
    }
}
