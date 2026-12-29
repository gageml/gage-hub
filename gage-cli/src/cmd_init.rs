//! The `init` command: set up Gage on this computer in one dialog.
//!
//! It asks where the hub is, which agents and projects to copy, and how
//! far back. It then starts the hub or the connector as a service, gives
//! the hub to the agents, waits for the first copy, and runs the checks of
//! `gage status`. Every answer is kept in the config, so a later run
//! starts from the earlier answers.
//!
//! The `installed` command is what the install script runs: `init` on a
//! computer that was never set up, and a restart of the services on one
//! that was.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use clap::Args;
use cliclack as cli;
use console::style;
use gage_connector::client::Client;
use gage_connector::collect::{self, Places, Session, Source, expand_home};
use gage_connector::config::{self, Config, Sources};
use gage_connector::error::{guidance, guided};
use gage_connector::state::{Activity, Phase};

use crate::agent::{self, Agent};
use crate::checks::Level;
use crate::cmd_connector::{self, FromArgs};
use crate::cmd_hub;
use crate::cmd_join::{self, short};
use crate::cmd_source::shown;
use crate::cmd_status;
use crate::dialog::{self, DialogError, DialogResult, count};
use crate::error::CliError;
use crate::link::{self, Joined};
use crate::progress::{self, Indicator};
use crate::service;
use crate::table::{StatusLine, Tone};

#[derive(Args, Default)]
pub struct InitArgs {
    /// Skip the questions and keep the earlier answers
    ///
    /// A first run starts a hub on this computer and copies the sessions
    /// of every agent found.
    #[arg(short, long)]
    yes: bool,

    #[command(flatten)]
    from: FromArgs,
}

pub fn run(args: &InitArgs, version: &str) -> Result<(), CliError> {
    dialog::run("Set up Gage", || set_up(args, version))
}

/// What the install script runs once the program is in place.
pub fn installed(version: &str) -> Result<(), CliError> {
    if !is_set_up()? {
        // An install that is piped to a shell has no terminal to ask in.
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            return run(&InitArgs::default(), version);
        }
        println!("Gage is installed. Run 'gage init' to set it up.");
        return Ok(());
    }
    // The services run the program as it was before.
    let restarted = progress::busy("Restarting Gage", || -> anyhow::Result<bool> {
        let hub = cmd_hub::restart_if_running()?;
        let connector = cmd_connector::restart_if_running()?;
        Ok(hub || connector)
    })?;
    if restarted {
        println!("Gage is restarted");
    }
    Ok(())
}

/// Whether this computer has a hub of its own, joined one, or runs a
/// connector as a service.
fn is_set_up() -> anyhow::Result<bool> {
    let is_joined = Joined::load()
        .context("reading the hub that was joined")?
        .is_some();
    Ok(is_joined || cmd_hub::root().is_dir() || cmd_connector::is_installed())
}

/// Where the hub of this computer is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Here,
    Elsewhere,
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

    fn label(&self) -> String {
        let agent = match self.agent {
            Some(agent) => agent.label(),
            None => self.source.collector.session_type(),
        };
        let name = if self.is_default() {
            agent.to_string()
        } else {
            format!("{}: {agent}", self.source.name)
        };
        format!("{name} ({})", count(self.sessions.len(), "session"))
    }
}

fn set_up(args: &InitArgs, version: &str) -> Result<DialogResult, DialogError> {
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

    let place = choose_place(args.yes)?;
    let found = step("Looking for coding agents", || candidates(&config));
    let chosen = choose_agents(args.yes, &mut config, found, place)?;
    if !args.yes {
        choose_projects(&mut config, &chosen)?;
    }
    choose_since(args, &mut config, &chosen)?;

    let has_sources = !chosen.is_empty();
    if place == Place::Here && config.hub.connector != has_sources {
        config.hub.connector = has_sources;
        config.hub.save(&path)?;
    }
    if config.connect != earlier.connect {
        config.connect.save(&path)?;
    }

    // What the connector says from here on is of this run.
    let started = SystemTime::now();
    let url = start(place, has_sources)?;
    if let Some(hint) = service::linger_hint("Gage") {
        cli::log::info(hint)?;
    }
    let client = Client::new(&url);
    let has_all_agents = give_hub_to_agents(&client, &chosen)?;
    if has_sources {
        report_copy(wait_for_copy(started)?)?;
    }
    check(&client, version, has_all_agents)?;
    cli::log::info(next_steps(place))?;
    Ok("Gage is running without issues".into())
}

/// Show a spinner with `label` while `f` runs.
fn step<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let spinner = cli::spinner();
    spinner.start(label);
    let result = f();
    spinner.clear();
    result
}

/// Show a spinner with `label` while `f` runs, and leave `done` when it
/// worked.
fn step_done<T>(
    label: &str,
    done: &str,
    f: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let spinner = cli::spinner();
    spinner.start(label);
    let result = f();
    match &result {
        Ok(_) => spinner.stop(done),
        Err(_) => spinner.clear(),
    }
    result
}

/// Ask where the hub is, and join one on another computer when that is the
/// answer. A computer that joined a hub is not asked.
fn choose_place(yes: bool) -> Result<Place, DialogError> {
    if let Some(joined) = Joined::load().context("reading the hub that was joined")? {
        cli::log::info(format!(
            "This computer joined hub {} on another computer. To use another hub, run 'gage \
             leave' first.",
            short(&joined.hub.id)
        ))?;
        return Ok(Place::Elsewhere);
    }
    if yes {
        return Ok(Place::Here);
    }
    let has_hub = cmd_hub::runs_here()?;
    let here_hint = if has_hub {
        "The hub that runs here now"
    } else {
        "For your first computer, or your only one"
    };
    let place = cli::select("Where is your hub?")
        .item(Place::Here, "Start a hub on this computer", here_hint)
        .item(
            Place::Elsewhere,
            "Join a hub on another computer",
            "You already run a hub there",
        )
        .interact()?;
    if place == Place::Here {
        return Ok(place);
    }
    if has_hub {
        if cmd_hub::runs_in_terminal()? {
            return Err(guided(
                "the hub of this computer is running in a terminal",
                "Press Ctrl+C there to stop it, and run 'gage init' again.",
            )
            .into());
        }
        cli::log::warning(
            "Joining stops the hub on this computer. Computers that joined it will have no \
             hub. The sessions that it keeps are not deleted.",
        )?;
        dialog::confirm_prompt(false, "Continue?", false)?;
    }
    ask_ticket_and_join()?;
    if has_hub {
        step_done(
            "Stopping the hub on this computer",
            "Stopped the hub on this computer",
            cmd_hub::remove_service,
        )?;
    }
    Ok(place)
}

/// Ask for a ticket and join its hub. A ticket that does not work is asked
/// for again, with what to do on the hub's computer, so nothing has to be
/// run again here.
fn ask_ticket_and_join() -> Result<(), DialogError> {
    cli::log::step(format!(
        "On the hub's computer, run:\n\n{}\n\nIt shows a line that starts with 'gage join'. \
         Paste that line here.",
        style("gage hub invite").cyan()
    ))?;
    loop {
        let text: String = cli::input("Ticket")
            .placeholder("gage join gage-...")
            .validate(|text: &String| cmd_join::ticket_in(text).map(|_| ()).map_err(not_a_ticket))
            .interact()?;
        let ticket =
            cmd_join::ticket_in(&text).map_err(|e| DialogError::Failed(not_a_ticket(e)))?;
        match step("Joining the hub", || cmd_join::join(ticket)) {
            Ok(hub) => {
                cli::log::success(format!("Joined hub {hub}"))?;
                return Ok(());
            }
            Err(e) => {
                cli::log::error(dialog::sentence(&format!("{e:#}")))?;
                if let Some(fix) = guidance(&e) {
                    cli::log::remark(dialog::wrap_text(&console::Term::stdout(), fix))?;
                }
            }
        }
    }
}

/// What the ticket prompt says of text that is no ticket.
fn not_a_ticket(_: String) -> String {
    "This is not a ticket. Paste the whole line that 'gage hub invite' shows.".to_string()
}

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
/// Returns those chosen. With `yes`, they are the ones that the config
/// chooses, which is all of them unless it says otherwise.
fn choose_agents(
    yes: bool,
    config: &mut Config,
    mut found: Vec<Candidate>,
    place: Place,
) -> Result<Vec<Candidate>, DialogError> {
    let earlier = config.connect.sources.clone();
    if yes {
        found.retain(|candidate| earlier.has(&candidate.source.name));
        return Ok(found);
    }
    if found.is_empty() {
        let none = "No coding agent was found on this computer. Gage works with Claude Code and \
                    Codex.";
        // A hub with no agents still keeps the sessions of other computers.
        if place == Place::Elsewhere {
            return Err(DialogError::Failed(none.to_string()));
        }
        cli::log::warning(format!(
            "{none} The hub will keep the sessions of the computers that join it."
        ))?;
        config.connect.sources = Sources::Named(Vec::new());
        return Ok(found);
    }
    let earlier = found.iter().enumerate();
    let earlier =
        earlier.filter(|(_, candidate)| config.connect.sources.has(&candidate.source.name));
    let mut selected: Vec<usize> = earlier.map(|(at, _)| at).collect();
    if selected.is_empty() {
        selected = (0..found.len()).collect();
    }
    let mut prompt = cli::multiselect("Which agents do you want to use with Gage?")
        .initial_values(selected)
        // A hub can run with no agent of its own.
        .required(place == Place::Elsewhere);
    for (at, candidate) in found.iter().enumerate() {
        prompt = prompt.item(at, candidate.label(), "");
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

/// Ask which projects to copy, and keep the answer as `connect.include`
/// and `connect.exclude`. All projects is an empty list, which also takes
/// in projects that come later. A list of projects stays as it is until
/// the user adds to it.
fn choose_projects(config: &mut Config, chosen: &[Candidate]) -> Result<(), DialogError> {
    let total: usize = chosen.iter().map(|c| c.sessions.len()).sum();
    let earlier = Places::new(config);
    if total == 0 && !earlier.is_limited() {
        return Ok(());
    }
    let is_chosen = cli::select("Which projects do you want Gage to copy?")
        .item(false, "All projects", "Also the ones you start later")
        .item(
            true,
            "Only the projects I choose",
            "A new project is not copied until you add it",
        )
        .initial_value(earlier.is_limited())
        .interact()?;
    if !is_chosen {
        config.connect.include.clear();
        config.connect.exclude.clear();
        return Ok(());
    }
    // Each session says its project in its first records.
    let mut projects: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut unknown = 0;
    {
        let mut indicator = Indicator::start("Reading your projects");
        let mut done = 0;
        for candidate in chosen {
            for session in &candidate.sessions {
                if dialog::interrupted() {
                    return Err(DialogError::Canceled);
                }
                match candidate.source.directory(session) {
                    Ok(Some(directory)) => *projects.entry(directory).or_default() += 1,
                    _ => unknown += 1,
                }
                done += 1;
                indicator.set(done, total);
            }
        }
    }
    // What the config included before stays in the list, also with no
    // sessions of its own.
    for directory in config.connect.include.iter().map(|path| expand_home(path)) {
        projects.entry(directory).or_default();
    }
    if projects.is_empty() {
        cli::log::warning("No session says its project yet, so all projects are copied.")?;
        return Ok(());
    }
    let listed: Vec<PathBuf> = projects.keys().cloned().collect();
    let selected = listed.iter().filter(|d| earlier.has_directory(d)).cloned();
    let mut prompt = cli::multiselect("Which projects? Each takes in the directories below it.")
        .initial_values(selected.collect())
        .required(true)
        .max_rows(PROJECT_ROWS);
    for (directory, sessions) in &projects {
        let label = format!("{} ({})", shown(directory), count(*sessions, "session"));
        prompt = prompt.item(directory.clone(), label, "");
    }
    let picked = prompt.interact()?;
    let (include, mut exclude) = places_of(&listed, &picked);
    // What the config excluded before and the list does not show stays.
    let kept = config.connect.exclude.iter().map(|path| expand_home(path));
    exclude.extend(kept.filter(|directory| !listed.contains(directory)));
    let names = |directories: Vec<PathBuf>| directories.iter().map(|d| shown(d)).collect();
    config.connect.include = names(include);
    config.connect.exclude = names(exclude);
    if unknown > 0 {
        cli::log::remark(format!(
            "{} not say their project, and are not copied.",
            match unknown {
                1 => "1 session does".to_string(),
                n => format!("{n} sessions do"),
            }
        ))?;
    }
    Ok(())
}

/// What to include and what to exclude so that, of the projects `listed`,
/// those `picked` are copied and the others are not. A directory takes in
/// those below it, so a project below one that is picked is included
/// already, and one that is not picked there has to be excluded.
fn places_of(listed: &[PathBuf], picked: &[PathBuf]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let is_below_picked = |directory: &PathBuf| {
        picked
            .iter()
            .any(|above| above != directory && directory.starts_with(above))
    };
    let include = picked.iter().filter(|d| !is_below_picked(d)).cloned();
    let exclude = listed
        .iter()
        .filter(|d| !picked.contains(d) && is_below_picked(d))
        .cloned();
    (include.collect(), exclude.collect())
}

/// How far back sessions are copied.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Back {
    /// As the config says already.
    AsBefore,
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
    config: &mut Config,
    chosen: &[Candidate],
) -> Result<(), DialogError> {
    let now = SystemTime::now();
    if let Some(since) = args.from.since(now) {
        config.connect.copy_since(since);
        return Ok(());
    }
    if args.yes {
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
    let since = |time: SystemTime| {
        let sessions = modified
            .iter()
            .filter(|modified| **modified >= time)
            .count();
        count(sessions, "session")
    };
    let days = |days: u32| now.checked_sub(DAY * days).unwrap_or(UNIX_EPOCH);
    let mut prompt = cli::select("How far back do you want Gage to copy?");
    if let Some(earlier) = earlier {
        let label = format!(
            "As before: since {} ({})",
            earlier.date_naive(),
            since(SystemTime::from(earlier))
        );
        prompt = prompt.item(Back::AsBefore, label, "");
    }
    let back = prompt
        .item(
            Back::Everything,
            format!("Everything ({})", since(UNIX_EPOCH)),
            "",
        )
        .item(
            Back::Days(30),
            format!("The last 30 days ({})", since(days(30))),
            "",
        )
        .item(
            Back::Days(7),
            format!("The last 7 days ({})", since(days(7))),
            "",
        )
        .item(
            Back::New,
            "Only new sessions",
            "What your agents write from now on",
        )
        .interact()?;
    match back {
        Back::AsBefore => {}
        Back::Everything => config.connect.since = None,
        Back::Days(n) => config.connect.copy_since(days(n)),
        Back::New => config.connect.copy_since(now),
    }
    Ok(())
}

/// Start what keeps Gage running, as a service of this program: the hub,
/// which copies the sessions of its own computer when there are sources,
/// or the connector on a computer that joined a hub. Returns where the hub
/// is for what runs here.
fn start(place: Place, has_sources: bool) -> anyhow::Result<String> {
    match place {
        Place::Here => {
            // The hub copies, and only one connector can run.
            if cmd_connector::is_installed() {
                step(
                    "Removing the separate connector",
                    cmd_connector::remove_service,
                )?;
            }
            let done = if has_sources {
                "Hub is running, and copies the sessions of this computer"
            } else {
                "Hub is running"
            };
            step_done("Starting the hub", done, cmd_hub::start_as_service)?;
            Ok(cmd_hub::url())
        }
        Place::Elsewhere => {
            step_done(
                "Starting the connector",
                "Connector is running",
                cmd_connector::start_as_service,
            )?;
            // The connector has the pipe to the hub. This program has one
            // of its own only when the connector does not.
            link::start(false)?;
            let joined = Joined::load().context("reading the hub that was joined")?;
            let joined = joined.context("this computer has not joined a hub")?;
            Ok(joined.url())
        }
    }
}

/// Give the hub of `client` to each agent of `chosen` that is installed.
/// Returns whether each has it. What failed is said, and setup goes on.
fn give_hub_to_agents(client: &Client, chosen: &[Candidate]) -> Result<bool, DialogError> {
    let installed = agent::installed();
    let mut agents: Vec<Agent> = Vec::new();
    for agent in chosen.iter().filter_map(|candidate| candidate.agent) {
        if installed.contains(&agent) && !agents.contains(&agent) {
            agents.push(agent);
        }
    }
    let mut has_all = true;
    for agent in agents {
        let spinner = cli::spinner();
        spinner.start(format!("Installing Gage MCP in {}", agent.label()));
        match agent.add_server(client.server()) {
            Ok(()) => spinner.stop(format!("{} can ask the hub", agent.label())),
            Err(e) => {
                has_all = false;
                spinner.clear();
                cli::log::error(format!(
                    "Gage MCP is not installed in {}: {e:#}",
                    agent.label()
                ))?;
            }
        }
    }
    Ok(has_all)
}

/// How the first copy ended.
enum Copied {
    /// The hub has all `total` sessions but those that `failed`. `sent` is
    /// how many it lacked before, when any.
    UpToDate {
        sent: Option<usize>,
        total: usize,
        failed: usize,
    },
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
    let mut indicator = Indicator::start("Copying your sessions");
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
            Some(Phase::UpToDate { total, failed }) => {
                return Ok(Copied::UpToDate {
                    sent: lacked,
                    total,
                    failed,
                });
            }
            Some(Phase::Failed { reason }) => {
                return Err(DialogError::Failed(format!(
                    "Sessions are not copied: {reason}"
                )));
            }
            // It has not started, or the hub does not answer it yet.
            _ if lacked.is_none() && waited.elapsed() > COPY_START => {
                return Err(DialogError::Failed(
                    "The copying did not start. Run 'gage status' for the details.".to_string(),
                ));
            }
            _ => {}
        }
        thread::sleep(COPY_LOOK);
    }
}

fn report_copy(copied: Copied) -> io::Result<()> {
    match copied {
        Copied::Left => cli::log::info("Gage keeps copying in the background."),
        Copied::UpToDate {
            sent,
            total,
            failed,
        } => {
            let sent = sent.map(|sent| sent.saturating_sub(failed));
            match sent {
                Some(sent) if sent > 0 => cli::log::success(format!(
                    "Copied {}. The hub has {total} of this computer.",
                    count(sent, "session")
                ))?,
                _ => cli::log::success(format!(
                    "The hub is up to date with {} of this computer",
                    count(total, "session")
                ))?,
            }
            if failed > 0 {
                cli::log::warning(format!(
                    "{} could not be copied. Run 'gage session list' to see which.",
                    count(failed, "session")
                ))?;
            }
            Ok(())
        }
    }
}

/// Run the checks of `gage status`, and fail with what is wrong.
fn check(client: &Client, version: &str, has_all_agents: bool) -> Result<(), DialogError> {
    let report = step("Checking the setup", || cmd_status::report(client, version))?;
    if report.level == Level::Ok && has_all_agents {
        return Ok(());
    }
    for line in report.lines {
        let StatusLine::Row(row) = line else { continue };
        if row.tone != Some(Tone::Bad) {
            continue;
        }
        let fix = row.fix.map(|fix| format!(" To fix it, run '{fix}'."));
        cli::log::error(format!(
            "{}: {}.{}",
            row.label,
            row.value,
            fix.unwrap_or_default()
        ))?;
    }
    Err(DialogError::Failed(
        "Gage has a problem. Run 'gage status' for the details.".to_string(),
    ))
}

/// What the user is told at the end: what to try, and where the answers
/// are kept.
fn next_steps(place: Place) -> String {
    let mut lines = vec![
        "Start a new session in your agent and ask it:".to_string(),
        String::new(),
        "  What was I last working on? Is there anything left to do?".to_string(),
        String::new(),
    ];
    if place == Place::Here {
        lines.push("To add another computer, run 'gage hub invite' here.".to_string());
    }
    lines.push(
        "To change what is copied, run 'gage init' again, or see connect.sources, \
         connect.include, connect.exclude and connect.since in 'gage config list'."
            .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_names_the_settings_and_how_to_add_a_computer() {
        let here = next_steps(Place::Here);
        assert!(here.contains("gage hub invite"), "{here}");
        assert!(here.contains("connect.include"), "{here}");
        assert!(!next_steps(Place::Elsewhere).contains("gage hub invite"));
    }

    #[test]
    fn the_projects_that_are_picked_are_copied_and_the_others_are_not() {
        let paths = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(PathBuf::from).collect() };
        let listed = paths(&["/a", "/a/b", "/a/c", "/d", "/e"]);
        // One below a project that is picked needs no entry of its own,
        // and one that is not picked there is excluded.
        let (include, exclude) = places_of(&listed, &paths(&["/a", "/a/b", "/e"]));
        assert_eq!(include, paths(&["/a", "/e"]));
        assert_eq!(exclude, paths(&["/a/c"]));
        // One that is not picked and below nothing picked is left out by
        // not being included.
        let (include, exclude) = places_of(&listed, &paths(&["/a/b", "/d"]));
        assert_eq!(include, paths(&["/a/b", "/d"]));
        assert!(exclude.is_empty());
    }

    #[test]
    fn text_that_is_no_ticket_says_what_to_paste() {
        let said = not_a_ticket("this is not a ticket".to_string());
        assert!(said.contains("gage hub invite"), "{said}");
    }
}
