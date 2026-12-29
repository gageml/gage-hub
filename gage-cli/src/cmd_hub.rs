//! The `hub` commands: the hub of this computer.

use std::env;
use std::io::{self, ErrorKind, IsTerminal};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, bail};
use clap::{Args, Subcommand};
use cliclack as cli;
use gage_connector::client::Client;
use gage_connector::config::{self, Config};
use gage_connector::credential::{self, Credential};
use gage_connector::error::guided;
use gage_connector::run::Shows;
use gage_connector::site;
use gage_connector::state::Phase;
use gage_hub::sites::{Removed, Site, SiteRef, Standing};
use gage_hub::{Hub, Status};

use crate::checks::{Level, Report, tone};
use crate::cmd_auth;
use crate::cmd_connector::{self, FromArgs, Quiet, Terminal};
use crate::cmd_join::short;
use crate::dialog::{self, DialogError, DialogResult};
use crate::error;
use crate::error::CliError;
use crate::link;
use crate::relay_login;
use crate::service::{self, State};
use crate::stop;
use crate::table::{self, StatusLine, StatusRow, format_elapsed, format_size};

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

    /// Restart hub
    ///
    /// Stops the service and starts it again, as after a change to the
    /// config. A hub that does not run is started.
    Restart,

    /// Show hub status
    ///
    /// Says whether the hub of this computer runs, where it is reached,
    /// and what it keeps. Ends with 1 when it does not run.
    Status,

    /// Invite another computer to join the hub
    ///
    /// Shows a ticket to paste into 'gage init' on the other computer, and
    /// waits for that computer to join. The ticket is good once, and for
    /// ten minutes. Without a terminal it prints the ticket alone.
    Invite {
        /// Address at which the other computer reaches the hub [default:
        /// those the hub listens on]
        #[arg(long, value_name = "ADDR:PORT")]
        address: Vec<SocketAddr>,
    },

    /// List the sites of the hub
    ///
    /// A site is a computer whose sessions the hub has. Shows for each
    /// whether it joined, how many sessions the hub has of it, and what
    /// its connector last said.
    Sites,

    /// Remove a site from the hub
    ///
    /// The hub no longer answers the computer of the site, which can join
    /// again with a new ticket. The sessions that the hub has of the site
    /// stay, unless you use --delete.
    Remove(RemoveArgs),

    /// Use the relay of gage.io, so that computers reach the hub anywhere
    ///
    /// A relay passes what a computer sends to the hub when the computer
    /// cannot reach the hub directly, as when the hub is behind a home
    /// router. What they send is encrypted between them, and the relay
    /// cannot read it.
    Relay {
        #[command(subcommand)]
        command: RelayCommand,
    },
}

#[derive(Subcommand)]
pub enum RelayCommand {
    /// Log the hub in, and use the relay from then on
    ///
    /// Opens a browser, where you log in and approve the hub. The relay
    /// then serves the hub and each computer that joins it. A hub that
    /// runs as a service is restarted.
    Login {
        /// Server to log in at
        #[arg(long, value_name = "URL", default_value = gage_hub::account::SERVER)]
        server: String,
    },

    /// Log the hub out, and use the relay no longer
    ///
    /// Computers then reach the hub only where they can directly. A hub
    /// that runs as a service is restarted.
    Logout,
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
pub struct RemoveArgs {
    /// Name of the site, or the start of its id, as 'gage hub sites' shows
    /// them
    site: String,

    /// Delete the sessions that the hub has of the site
    #[arg(long)]
    delete: bool,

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

    /// Relay through which computers that cannot reach this one reach the
    /// hub [default: as before, or none]
    #[arg(long, value_name = "URL", conflicts_with = "no_relay")]
    relay: Option<String>,

    /// Token that the relay asks for
    #[arg(long, value_name = "TOKEN", requires = "relay")]
    relay_token: Option<String>,

    /// Use no relay from now on
    #[arg(long)]
    no_relay: bool,

    /// Listen for other computers at a port of this one, besides the
    /// relay [default: as hub.direct in the config says, or so]
    #[arg(long, conflicts_with = "no_direct")]
    direct: bool,

    /// Listen for other computers at no port, so that they reach the hub
    /// through the relay alone
    #[arg(long)]
    no_direct: bool,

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
        HubCommand::Restart => Ok(restart()?),
        HubCommand::Status => status(),
        HubCommand::Invite { address } => invite(address),
        HubCommand::Sites => Ok(sites()?),
        HubCommand::Remove(args) => remove(args),
        HubCommand::Relay { command } => match command {
            RelayCommand::Login { server } => relay_login(server),
            RelayCommand::Logout => Ok(relay_logout()?),
        },
    }
}

/// Whether this Gage home has a hub of its own that runs or is installed
/// to. One that never had a hub has no directory of one, whatever runs for
/// another home.
pub fn runs_here() -> anyhow::Result<bool> {
    let root = root();
    Ok(root.is_dir() && (service_state()? != State::NotInstalled || answers(&root)))
}

/// Fail on a computer that joined a hub on another, which has the token of
/// that hub and its agents there.
fn check_not_joined() -> anyhow::Result<()> {
    if link::Joined::load()
        .context("reading the hub that was joined")?
        .is_some()
    {
        return Err(guided(
            "this computer joined a hub on another computer",
            "To run as a hub, first leave the joined hub by running 'gage leave' here.",
        ));
    }
    Ok(())
}

/// What stands for the key of the hub's own computer in the list of sites.
/// It reaches the hub on its own computer, and has no key that joined.
const THIS_HUB: &str = "(this hub)";

/// Keep whether the computer of the hub under `root` is a site, which it
/// is when the hub copies its sessions. The hub then lists it, and tells
/// the server of its relay of it, as of a computer that joined.
fn keep_own_site(root: &Path, config: &Config, has_connector: bool) -> anyhow::Result<()> {
    let site = if has_connector {
        Some(gage_hub::net::Joined {
            key: link::key()
                .context("reading the key of this computer")?
                .id(),
            name: config.site().context("naming this site")?,
            site_id: Some(site::id().context("reading the id of this site")?),
            token_id: None,
        })
    } else {
        None
    };
    gage_hub::net::keep_own_site(root, site.as_ref()).context("keeping the site of the hub")
}

/// How much of the id of a site a list shows, which is enough to tell
/// one from another.
fn short_site(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// The sites of the hub of this computer. A computer with no hub has none.
fn hub_sites(root: &Path) -> anyhow::Result<Vec<Site>> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    gage_hub::sites::list_at(root).context("reading the sites of the hub")
}

fn sites() -> anyhow::Result<()> {
    let sites = hub_sites(&root())?;
    if sites.is_empty() {
        println!("No sites");
        return Ok(());
    }
    let rows = sites.iter().map(|site| {
        let joined = match site.standing {
            Standing::Hub => THIS_HUB,
            Standing::Joined => "yes",
            Standing::NotJoined => "no",
        };
        let report = site.report.as_ref();
        let seen = report
            .map(|report| format_elapsed(SystemTime::UNIX_EPOCH + Duration::from_secs(report.at)));
        let version = report.map(|report| report.version.clone());
        // What a connector of a later Gage is at may not be known here.
        let state =
            report.map(
                |report| match serde_json::from_value::<Phase>(report.phase.clone()) {
                    Ok(phase) => cmd_connector::copying(&phase).0,
                    Err(_) => "Unknown".to_string(),
                },
            );
        [
            site.site.name.clone(),
            short_site(&site.site.id).to_string(),
            joined.to_string(),
            site.sessions.to_string(),
            seen.unwrap_or_default(),
            version.unwrap_or_default(),
            state.unwrap_or_default(),
        ]
    });
    table::print_names(
        [
            "Name",
            "Site",
            "Joined",
            "Sessions",
            "Last seen",
            "Version",
            "Connector",
        ],
        rows.collect(),
    );
    Ok(())
}

/// The one of `sites` that `named` is: the site of that name, or the one
/// whose id starts with it.
fn site_named<'a>(sites: &'a [Site], named: &str) -> anyhow::Result<&'a Site> {
    let is_named = |site: &&Site| {
        site.site.name == named || (!site.site.id.is_empty() && site.site.id.starts_with(named))
    };
    let mut found = sites.iter().filter(is_named);
    match (found.next(), found.next()) {
        (Some(site), None) => Ok(site),
        (None, _) => Err(guided(
            format!("no site '{named}'"),
            "Use 'gage hub sites' to list the sites.",
        )),
        (Some(_), Some(_)) => Err(guided(
            format!("more than one site is '{named}'"),
            "Give the start of the id of the site, as 'gage hub sites' shows it.",
        )),
    }
}

fn remove(args: &RemoveArgs) -> Result<(), CliError> {
    let root = root();
    let sites = hub_sites(&root)?;
    let site = site_named(&sites, &args.site)?;
    if site.standing == Standing::Hub {
        return Err(anyhow::anyhow!("cannot remove hub site {}", site.site.name).into());
    }
    let is_joined = site.standing == Standing::Joined;
    let name = &site.site.name;
    dialog::run("Remove site", || {
        if !args.yes {
            let named = match short_site(&site.site.id) {
                "" => name.clone(),
                id => format!("{id} ({name})"),
            };
            dialog::log::warning(dialog::about_to(format!("remove site {named}")))?;
        }
        let question = "Do you want to delete site sessions?";
        if !dialog::confirm_delete(args.yes, args.delete, question)? {
            if !is_joined {
                return Ok(format!("Site {name} has not joined. Nothing was removed").into());
            }
            gage_hub::sites::forget(&root, &site.site).context("removing the site")?;
            tell_relay(&root)?;
            return Ok(format!("Removed site {name}").into());
        }
        let spinner = cli::spinner();
        spinner.start("Deleting sessions");
        let removed = remove_site(&root, &site.site);
        spinner.clear();
        let removed = removed?;
        tell_relay(&root)?;
        Ok(format!(
            "Removed site {name} and deleted {}",
            dialog::count(removed.sessions, "session")
        )
        .into())
    })
}

/// Tell the server of the relay that the hub has a computer no longer, so
/// that the relay serves it no longer. A hub that runs says so again in a
/// while, when the server did not answer now.
fn tell_relay(root: &Path) -> io::Result<()> {
    if let Err(e) = gage_hub::account::tell(root) {
        dialog::log::warning(format!("The relay server was not told: {e}"))?;
    }
    Ok(())
}

/// How long a hub has to delete the sessions of a site.
const REMOVE_TIME: Duration = Duration::from_secs(120);

/// Remove `site` from the hub under `root`, with its sessions. A hub that
/// runs is asked to, so that it brings its index up to date. Otherwise the
/// files are removed here, and the hub finds that when it starts.
fn remove_site(root: &Path, site: &SiteRef) -> anyhow::Result<Removed> {
    if !answers(root) {
        return gage_hub::sites::remove_at(root, site).context("removing the site");
    }
    let url = format!("http://{}", listening(root));
    let credential = cmd_auth::load()?
        .filter(|credential| credential.server == url)
        .ok_or_else(|| gage_connector::client::not_logged_in(&url))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(REMOVE_TIME))
        .http_status_as_error(false)
        .build()
        .into();
    let mut answer = agent
        .delete(format!("{url}/v1{}", gage_hub::sites::SITES))
        .query("id", &site.id)
        .query("name", &site.name)
        .header("Authorization", format!("Bearer {}", credential.token))
        .call()
        .context("the hub did not answer")?;
    match answer.status().as_u16() {
        200 => Ok(answer
            .body_mut()
            .read_json()
            .context("reading what the hub removed")?),
        // A hub that runs as an earlier Gage does not remove a site.
        404 => Err(guided(
            "the hub that runs does not remove sites",
            "Use 'gage hub restart' to run it as this program.",
        )),
        status => bail!("the hub answered {status}"),
    }
}

/// What to say when the server of the relay did not do what was asked.
fn relay_problem(problem: gage_hub::account::Problem) -> anyhow::Error {
    use gage_hub::account::Problem;
    match problem {
        Problem::NotLoggedIn => guided(
            "the relay login is no longer valid",
            "Run 'gage hub relay login'.",
        ),
        problem => anyhow::anyhow!("relay server: {problem}"),
    }
}

fn relay_login(server: &str) -> Result<(), CliError> {
    dialog::run("Use the relay", || {
        let (text, is_applied) = use_relay(server)?;
        if is_applied {
            Ok(text.into())
        } else {
            Ok(format!("{text}\nRestart the hub to use the relay.").into())
        }
    })
}

/// Log the hub in at `server` and have it use the relay from then on.
/// Returns what to say of the login, and whether the hub uses the relay
/// already. A hub that runs in a terminal does not until it is restarted.
fn use_relay(server: &str) -> Result<(String, bool), DialogError> {
    check_not_joined()?;
    let root = root();
    // The key of a hub that never ran is made now, to be told.
    gage_hub::net::key(&root).context("making the key of the hub")?;
    let account = relay_login::log_in(server)?;
    gage_hub::account::keep(&root, &account).context("keeping the login")?;
    let told = gage_hub::account::tell(&root).map_err(relay_problem)?;
    let Some((relay, _)) = told else {
        return Err(anyhow::anyhow!("the login was not kept").into());
    };
    let text = format!("Logged in as {}. Relay: {}", account.login, relay.url);
    let spinner = cli::spinner();
    spinner.start("Restarting the hub");
    let applied = apply_relay(&root);
    spinner.clear();
    Ok((text, applied?))
}

/// Have the hub under `root` use the relay that it was just told, or none.
/// A hub that runs as a service is restarted. Returns `false` for one that
/// runs in a terminal, which its user restarts.
fn apply_relay(root: &Path) -> anyhow::Result<bool> {
    if service_state()? == State::Running {
        service::HUB.stop()?;
        start_service()?;
        return Ok(true);
    }
    Ok(!answers(root))
}

fn relay_logout() -> anyhow::Result<()> {
    let root = root();
    if gage_hub::account::account(&root).is_some() {
        check_relay_spared()?;
    }
    let Some(account) = gage_hub::account::log_out(&root).context("forgetting the login")? else {
        println!("The hub is not logged in for a relay");
        return Ok(());
    };
    println!("Logged out of {}", account.server);
    if !apply_relay(&root)? {
        println!("Restart the hub to use the relay no longer.");
    }
    Ok(())
}

/// A ticket with which another computer joins the hub under `root`. The
/// hub is reached at `addresses`, or where it listens.
fn ticket(root: &Path, addresses: &[SocketAddr]) -> anyhow::Result<gage_net::Ticket> {
    if !answers(root) {
        return Err(guided("the hub is not running", "Use 'gage hub start'."));
    }
    let wait = gage_hub::net::OPEN_TIME;
    // A hub that is up to date listens within a moment of the ticket.
    let ticket = gage_hub::net::invite(root, addresses, wait).map_err(|e| match e.kind() {
        ErrorKind::NotFound => guided(
            "the hub is not listening for other computers",
            format!(
                "Use 'gage hub restart' if you upgraded Gage. Otherwise {} for the hub logs.",
                service_log()
            ),
        ),
        _ => anyhow::Error::new(e).context("making a ticket"),
    })?;
    // The relay of a hub that is logged in serves the other computer only
    // once it showed a pass, which the ticket carries.
    let mut ticket = ticket;
    if let Some(relay) = &mut ticket.hub.relay
        && relay.account.is_some()
    {
        relay.pass = gage_hub::account::pass(root).map_err(relay_problem)?;
    }
    Ok(ticket)
}

fn invite(addresses: &[SocketAddr]) -> Result<(), CliError> {
    let minutes = gage_hub::net::TICKET_TIME.as_secs() / 60;
    // What a script reads is the ticket alone.
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        let ticket = ticket(&root(), addresses)?;
        println!("{}", ticket.encode());
        eprintln!(
            "Paste the ticket into 'gage init' on the other computer within {minutes} minutes"
        );
        return Ok(());
    }
    dialog::run("Invite a computer", || {
        let root = root();
        if !answers(&root) {
            return Err(guided("the hub is not running", "Use 'gage hub start'.").into());
        }
        // A ticket carries the relay, so the relay is set up first.
        if gage_hub::net::relay(&root).is_none() {
            ask_network()?;
        }
        let spinner = cli::spinner();
        spinner.start("Making a ticket");
        let made = ticket(&root, addresses);
        spinner.clear();
        let ticket = made?;
        // The ticket is on a line of its own, so that it can be copied. A
        // dialog line breaks only between words, so the ticket stays whole.
        dialog::log::info(format!(
            "Paste this ticket on the other computer within {minutes} minutes:\n\n{}",
            ticket.encode()
        ))?;
        wait_for_join(&root, &ticket)
    })
}

/// Ask whether the computer to invite reaches this one directly, and set
/// up the relay of gage.io when it may not.
fn ask_network() -> Result<(), DialogError> {
    let is_always_near = cli::select(NETWORK_QUESTION)
        .item(true, "Yes", "")
        .item(false, "No or unsure", "")
        .interact()?;
    if is_always_near {
        return Ok(());
    }
    let (text, is_applied) = use_relay(gage_hub::account::SERVER)?;
    dialog::log::success(text)?;
    if !is_applied {
        return Err(DialogError::Failed(
            "Restart the hub where it runs, and run 'gage hub invite' again.".to_string(),
        ));
    }
    Ok(())
}

/// What `gage hub invite` asks of a hub that has no relay.
const NETWORK_QUESTION: &str = "Will the other computer always be on the same network as this one?";

/// How often the hub is looked at for the computer that joins.
const JOIN_LOOK: Duration = Duration::from_millis(500);

/// Wait until a computer joined the hub under `root` with `ticket`, or the
/// ticket is good no longer, and say which it was.
fn wait_for_join(root: &Path, ticket: &gage_net::Ticket) -> Result<DialogResult, DialogError> {
    let before = gage_hub::net::joined(root).context("reading the computers that joined")?;
    let spinner = cli::spinner();
    spinner.start("Waiting for the computer to join");
    let started = Instant::now();
    while gage_hub::net::is_pending(root, ticket) {
        if dialog::interrupted() {
            spinner.clear();
            return Ok(
                "Stopped waiting. The ticket stays good until it is used or expires.".into(),
            );
        }
        if started.elapsed() > gage_hub::net::TICKET_TIME {
            spinner.clear();
            return Err(DialogError::Failed(
                "The ticket expired. Run 'gage hub invite' for a new one.".to_string(),
            ));
        }
        thread::sleep(JOIN_LOOK);
    }
    spinner.clear();
    // The hub removes the ticket before it records who came with it.
    let mut name = None;
    let looked = Instant::now();
    while name.is_none() && looked.elapsed() < START_TIME {
        let joined = gage_hub::net::joined(root).context("reading the computers that joined")?;
        let new = joined.into_iter().find(|joined| !before.contains(joined));
        name = new.map(|joined| joined.name);
        if name.is_none() {
            thread::sleep(JOIN_LOOK);
        }
    }
    Ok(match name {
        Some(name) => format!("{name} joined hub"),
        // One that joined before is there as it was.
        None => "Joined hub".to_string(),
    }
    .into())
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
#[cfg(any(target_os = "macos", windows))]
pub fn log_path() -> PathBuf {
    root().join("run").join("hub.log")
}

/// Whether the hub under `root` answers where it listens. A refusal is
/// also the answer of a hub that runs. A hub of another Gage home, as of
/// another user, can answer at the same address, and is not this one: a
/// hub that never ran has no directory.
fn answers(root: &Path) -> bool {
    if !root.is_dir() {
        return false;
    }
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

/// Whether the hub runs a connector, as `connector` and `no_connector` say
/// on top of the config. Which sessions to copy, as `from` says, is only
/// for a hub that runs one. `doing` is what the command does to the hub, as
/// `installing`.
fn connector_asked(
    config: &Config,
    connector: bool,
    no_connector: bool,
    from: &FromArgs,
    doing: &str,
) -> anyhow::Result<bool> {
    let has_connector = !no_connector && (connector || config.hub.connector);
    if from.is_given() && !has_connector {
        bail!("--new and --days require --connector when {doing} a hub");
    }
    Ok(has_connector)
}

fn install(args: &InstallArgs) -> Result<(), CliError> {
    dialog::run("Install hub", || {
        check_not_joined()?;
        if !service::is_available() {
            return Err(service::unavailable("the hub", FOREGROUND).into());
        }
        let path = config::path();
        let mut config = Config::load(&path)?;
        let has_connector = connector_asked(
            &config,
            args.connector,
            args.no_connector,
            &args.from,
            "installing",
        )?;
        let state = service::HUB.state()?;
        if state != State::Running && answers(&root()) {
            return Err(in_terminal().into());
        }
        if !args.yes {
            dialog::log::info("This will install the Gage hub as a service.")?;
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
        service::HUB.install(&program)?;
        if let Some(hint) = service::linger_hint("The hub") {
            dialog::log::info(hint)?;
        }
        // One that ran was the program as it was before.
        if state == State::Running {
            start_service()?;
            return Ok("Hub is installed and restarted".into());
        }
        Ok("Hub is installed. Use 'gage hub start' to start it.".into())
    })
}

fn uninstall(yes: bool) -> Result<(), CliError> {
    dialog::run("Uninstall hub", || {
        if service_state()? == State::NotInstalled {
            return Ok("Hub is not installed".into());
        }
        if !yes {
            let text = format!(
                "This will uninstall the Gage hub service. Your sessions in {} are not deleted.",
                root().display()
            );
            dialog::log::info(text)?;
        }
        dialog::confirm_prompt(yes, "Continue?", false)?;
        service::HUB.uninstall()?;
        Ok("Hub is uninstalled".into())
    })
}

/// How the service that keeps the hub running stands. A system that has
/// none has none installed.
fn service_state() -> anyhow::Result<State> {
    if !service::is_available() {
        return Ok(State::NotInstalled);
    }
    service::HUB.state()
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
    let installed = service::HUB.program().ok().flatten();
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

/// The error of a hub under `root` that other computers could not reach:
/// one that is to listen at no port, as `is_direct` says, and that has no
/// relay.
fn check_reachable(root: &Path, is_direct: bool) -> anyhow::Result<()> {
    if is_direct || gage_hub::net::relay(root).is_some() {
        return Ok(());
    }
    Err(guided(
        "the hub is to use the relay alone, and has no relay",
        "Use 'gage hub relay login' or --relay for a relay, or 'gage config set hub.direct \
         true' to listen at a port.",
    ))
}

/// The error of taking the relay from a hub that uses it alone.
fn check_relay_spared() -> anyhow::Result<()> {
    if Config::load(&config::path())?.hub.direct {
        return Ok(());
    }
    Err(guided(
        "the hub uses the relay alone, as hub.direct says",
        "Run 'gage config set hub.direct true' first.",
    ))
}

/// Start the hub as a service, and return once it answers, so that what
/// the user runs next finds it.
fn start_service() -> anyhow::Result<()> {
    let root = root();
    // The service would end at once, and say why only in its log.
    check_reachable(&root, Config::load(&config::path())?.hub.direct)?;
    service::HUB.start()?;
    let started = Instant::now();
    while !answers(&root) {
        if started.elapsed() > START_TIME {
            return Err(guided(
                "the hub did not start",
                format!("For more information, {}.", service_log()),
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Install the hub as a service of this program and start it, in place of
/// one that runs.
pub fn start_as_service() -> anyhow::Result<()> {
    check_not_joined()?;
    if service::HUB.state()? != State::Running && answers(&root()) {
        return Err(in_terminal());
    }
    let program = env::current_exe().context("finding this program")?;
    service::HUB.install(&program)?;
    start_service()
}

/// Whether a hub of this Gage home runs in a terminal, which only its user
/// can stop.
pub fn runs_in_terminal() -> anyhow::Result<bool> {
    Ok(service_state()? != State::Running && answers(&root()))
}

/// Stop the hub service and remove it, when there is one. What the hub
/// keeps stays.
pub fn remove_service() -> anyhow::Result<()> {
    if service_state()? != State::NotInstalled {
        service::HUB.uninstall()?;
    }
    Ok(())
}

/// Start the hub service again as this program, when it runs. Returns
/// whether it ran.
pub fn restart_if_running() -> anyhow::Result<bool> {
    if service_state()? != State::Running {
        return Ok(false);
    }
    start_as_service()?;
    Ok(true)
}

/// Whether the hub of this computer runs as a service now.
pub fn is_service_running() -> bool {
    matches!(service_state(), Ok(State::Running))
}

/// The start of the id of the hub of this computer, when it has a key.
pub fn own_id() -> Option<String> {
    let root = root();
    let key = root.is_dir().then(|| gage_hub::net::key(&root).ok())??;
    Some(short(&key.id()).to_string())
}

/// How many computers joined the hub of this computer.
pub fn joined_count() -> usize {
    gage_hub::net::joined(&root()).map_or(0, |joined| joined.len())
}

/// Where the hub of this computer is for what runs here.
pub fn url() -> String {
    format!("http://{}", listening(&root()))
}

/// Where to look for what a hub that runs as a service logged, as what
/// follows `For more information,` or `Otherwise`.
#[cfg(any(target_os = "macos", windows))]
fn service_log() -> String {
    format!("see {}", log_path().display())
}

/// systemd keeps what the service logs.
#[cfg(not(any(target_os = "macos", windows)))]
fn service_log() -> String {
    "run 'journalctl --user -u gage-hub'".to_string()
}

/// Whether the hub of this computer is installed as a service that runs a
/// connector, so that no other is to be installed beside it.
pub fn copies_as_service() -> anyhow::Result<bool> {
    let config = Config::load(&config::path())?;
    Ok(config.hub.connector && service_state()? != State::NotInstalled)
}

/// Start the service that is installed, as after it was stopped.
fn start_installed(args: &StartArgs, is_relay_told: bool) -> anyhow::Result<()> {
    let is_direct_told = args.direct || args.no_direct;
    if args.connector || args.no_connector || args.from.is_given() || is_direct_told {
        return Err(guided(
            "a hub that runs as a service takes these from the config",
            format!("Use 'gage hub install' with them, or '{FOREGROUND}' to run it here."),
        ));
    }
    check_installed()?;
    let root = root();
    if service::HUB.state()? == State::Running {
        if args.listen.is_some_and(|asked| asked != listening(&root)) {
            return Err(guided(
                "the hub is running at another address",
                "Use 'gage hub stop' first.",
            ));
        }
        println!("Hub is already running");
        if is_relay_told {
            println!("Use 'gage hub restart' for the hub to use what you said of the relay.");
        }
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

fn restart() -> anyhow::Result<()> {
    // Before it is stopped, so that what cannot start goes on running.
    check_installed()?;
    let root = root();
    if service::HUB.state()? == State::Running {
        service::HUB.stop()?;
    } else if answers(&root) {
        return Err(in_terminal());
    }
    start_service()?;
    println!("Hub is restarted");
    Ok(())
}

fn stop() -> anyhow::Result<()> {
    if service_state()? == State::Running {
        service::HUB.stop()?;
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

/// Keep the relay that `args` tells the hub under `root` to use, or that
/// it is to use none. Returns whether they said either. A hub that runs
/// uses what it was told once it is restarted.
fn keep_relay(root: &Path, args: &StartArgs) -> anyhow::Result<bool> {
    if let Some(url) = &args.relay {
        let relay = gage_net::Relay::new(url, args.relay_token.clone()).map_err(|e| {
            guided(
                e.to_string(),
                "Give the URL of a relay, such as https://relay.example.com.",
            )
        })?;
        gage_hub::net::keep_relay(root, Some(&relay)).context("keeping the relay")?;
    } else if args.no_relay {
        if !args.direct {
            check_relay_spared()?;
        }
        gage_hub::net::keep_relay(root, None).context("forgetting the relay")?;
    }
    Ok(args.relay.is_some() || args.no_relay)
}

/// How the hub under `root` stands with its relay, as a row and how grave
/// that is, when it was told to use one. `is_running` is whether the hub
/// runs. A hub that no other computer uses is connected to no relay.
fn relay_row(root: &Path, is_running: bool) -> Option<(StatusRow, Level)> {
    let relay = gage_hub::net::relay(root)?;
    let relayed = gage_hub::net::relayed(root).filter(|_| is_running);
    // A hub that listens for other computers says where, and one that
    // does not is as its config says.
    let listening = gage_hub::net::listening(root).filter(|_| is_running);
    let is_relay_only = match listening {
        Some(hub) => hub.addrs.is_empty(),
        None => Config::load(&config::path()).is_ok_and(|config| !config.hub.direct),
    };
    let only = if is_relay_only { ", relay only" } else { "" };
    let (stands, level) = match relayed {
        Some(relayed) if relayed.is_connected => ("connected", Some(Level::Ok)),
        Some(relayed) => match relayed.problem {
            Some(problem) => {
                let value = format!("{} (not connected: {problem})", relay.url);
                let row = StatusRow {
                    label: "Relay".to_string(),
                    value,
                    tone: Some(tone(Level::Problem)),
                    fix: None,
                };
                return Some((row, Level::Problem));
            }
            // A hub that just began to listen has not heard of its relay.
            None => ("connecting", None),
        },
        None => ("not in use", None),
    };
    let row = StatusRow {
        label: "Relay".to_string(),
        value: format!("{} ({stands}{only})", relay.url),
        tone: level.map(tone),
        fix: None,
    };
    Some((row, Level::Ok))
}

fn start(args: &StartArgs, version: &str) -> anyhow::Result<()> {
    check_not_joined()?;
    let is_relay_told = keep_relay(&root(), args)?;
    if !args.foreground && !args.service {
        return start_installed(args, is_relay_told);
    }
    // The hub copies the sessions of its computer only when it is asked to.
    let config = Config::load(&config::path())?;
    let has_connector = connector_asked(
        &config,
        args.connector,
        args.no_connector,
        &args.from,
        "starting",
    )?;
    let root = root();
    let is_direct = !args.no_direct && (args.direct || config.hub.direct);
    check_reachable(&root, is_direct)?;
    if args.service {
        // The task has no console that keeps what the hub logs.
        #[cfg(windows)]
        service::log_to(&log_path()).context("opening the log")?;
        gage_hub::log_as_service();
    } else {
        gage_hub::log_to_terminal();
    }
    let mut hub =
        Hub::open(&root, version).with_context(|| format!("opening {}", root.display()))?;
    if !is_direct {
        hub.relay_only();
    }
    // A computer whose name is not known has a hub that says none.
    if let Ok(site) = config.site() {
        hub.at_site(&site);
    }
    keep_own_site(&root, &config, has_connector)?;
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
        gage_connector::run::run(&client, &credential.token, version, since, screen, true)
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
    ask_within(address, token, TIMEOUT)
}

/// As [`ask`], with as long as `timeout` for the answer.
fn ask_within(
    address: SocketAddr,
    token: Option<&str>,
    timeout: Duration,
) -> Result<Status, ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into();
    let request = agent.get(format!("http://{address}/v1/status"));
    let request = match token {
        Some(token) => request.header("Authorization", format!("Bearer {token}")),
        None => request,
    };
    request.call()?.body_mut().read_json()
}

/// What the computer of the hub that this computer `joined` is called.
/// `None` is a hub that does not answer, or one of a version that does not
/// say.
pub fn joined_site(joined: &link::Joined) -> Option<String> {
    // The hub is reached through the pipe, which this program has for as
    // long as it runs when no connector does.
    link::start(false).ok()?;
    let url = joined.url();
    let credential = cmd_auth::load().ok().flatten()?;
    let credential = Some(credential).filter(|credential| credential.server == url)?;
    let status = ask_within(joined.address(), Some(&credential.token), JOINED_TIMEOUT).ok()?;
    status.site
}

/// How long a hub on another computer has to answer, which is first
/// dialed.
const JOINED_TIMEOUT: Duration = Duration::from_secs(10);

/// Show how the hub that this computer `joined` stands, which runs on
/// another computer.
fn report_joined(joined: &link::Joined) -> anyhow::Result<Report> {
    let row = |label: &str, value: String| StatusRow {
        label: label.to_string(),
        value,
        tone: None,
        fix: None,
    };
    // The hub is reached through the pipe, which this program has for as
    // long as it runs when no connector does.
    link::start(false)?;
    let url = joined.url();
    let credential = cmd_auth::load()?.filter(|credential| credential.server == url);
    let token = credential
        .as_ref()
        .map(|credential| credential.token.as_str());
    let hub = |value: &str, level| StatusRow {
        tone: Some(tone(level)),
        ..row("Hub", value.to_string())
    };
    let id = row("Joined", short(&joined.hub.id).to_string());
    let address = row("Address", url.clone());
    let (title, level, rows) = match ask_within(joined.address(), token, JOINED_TIMEOUT) {
        Ok(status) => {
            let mut rows = vec![
                hub("Running on another computer", Level::Ok),
                id,
                address,
                row("Sessions", status.sessions.to_string()),
            ];
            rows.extend(status.disk.map(|disk| row("Disk", format_size(disk))));
            rows.push(row("Version", status.version));
            ("Hub is running without issues", Level::Ok, rows)
        }
        // The hub answers, and no longer has this computer.
        Err(ureq::Error::StatusCode(401)) => {
            let fix = "Run 'gage hub invite' on the hub computer, and the command it shows here";
            let rows = vec![
                hub("Removed this computer", Level::Problem),
                id,
                address,
                row("To fix", fix.to_string()),
            ];
            ("Hub has a problem", Level::Problem, rows)
        }
        Err(_) => {
            let fix = "Check that the hub is running and that this computer can reach it";
            let rows = vec![
                hub("Does not answer", Level::Problem),
                id,
                address,
                row("To fix", fix.to_string()),
            ];
            ("Hub has a problem", Level::Problem, rows)
        }
    };
    Ok(Report {
        title: title.to_string(),
        level,
        lines: rows.into_iter().map(StatusLine::Row).collect(),
    })
}

fn status() -> Result<(), CliError> {
    report()?.print()
}

/// How the hub that this computer uses stands: its own, or the one on
/// another computer that it joined.
pub fn report() -> anyhow::Result<Report> {
    if let Some(joined) = link::Joined::load().context("reading the hub that was joined")? {
        return report_joined(&joined);
    }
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
    // A hub of another Gage home, as of another user, can answer at the
    // same address, and is not this one: a hub that never ran has no
    // directory.
    let asked = if root.is_dir() {
        ask(address, token).map_err(Some)
    } else {
        Err(None)
    };
    let (title, level, rows) = match asked {
        Err(None) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Problem)),
                fix: Some(start.to_string()),
                ..row("Hub", "None on this computer".to_string())
            };
            ("Hub has a problem", Level::Problem, vec![hub, service])
        }
        Ok(status) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Ok)),
                ..row("Hub", "Running".to_string())
            };
            let mut rows = vec![hub, service, row("Address", format!("http://{address}"))];
            // Other computers do not reach a hub whose relay refuses it.
            let relay = relay_row(&root, true);
            let is_unreached = matches!(relay, Some((_, Level::Problem)));
            rows.extend(relay.map(|(row, _)| row));
            rows.extend([
                row("Store", status.root.display().to_string()),
                row("Sessions", status.sessions.to_string()),
            ]);
            rows.extend(status.disk.map(|disk| row("Disk", format_size(disk))));
            rows.push(row("Version", status.version));
            if is_unreached {
                ("Hub has a problem", Level::Problem, rows)
            } else {
                ("Hub is running without issues", Level::Ok, rows)
            }
        }
        // A hub runs there, and this computer has no token that it takes.
        Err(Some(ureq::Error::StatusCode(401))) => {
            let hub = StatusRow {
                tone: Some(tone(Level::Problem)),
                ..row("Hub", "Refuses the token of this computer".to_string())
            };
            let fix = "Stop the hub and start it again".to_string();
            let rows = vec![hub, service, row("Address", url), row("To fix", fix)];
            ("Hub has a problem", Level::Problem, rows)
        }
        Err(Some(e)) => {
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
    Ok(Report {
        title: title.to_string(),
        level,
        lines: rows.into_iter().map(StatusLine::Row).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hub_runs_a_connector_when_the_command_or_the_config_asks() {
        let mut config = Config::default();
        let none = FromArgs::default();
        let asked = |config: &Config, connector, no_connector| {
            connector_asked(config, connector, no_connector, &none, "starting").unwrap()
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
        let asked = |config: &Config, connector, no_connector| {
            connector_asked(config, connector, no_connector, &new, "installing")
        };
        let refused = asked(&config, false, false).unwrap_err().to_string();
        assert_eq!(
            refused,
            "--new and --days require --connector when installing a hub"
        );
        assert!(asked(&config, true, false).unwrap());
        config.hub.connector = true;
        assert!(asked(&config, false, false).unwrap());
        assert!(asked(&config, false, true).is_err());
    }
}
