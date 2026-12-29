use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use gage_connector::client::{Client, LOG_IN};
use gage_connector::error::{guidance, guided};

use crate::error::CliError;
use crate::link::Joined;

mod agent;
mod checks;
mod cmd_auth;
mod cmd_config;
mod cmd_connector;
mod cmd_delete;
mod cmd_hub;
mod cmd_init;
mod cmd_join;
mod cmd_mcp;
mod cmd_move;
mod cmd_query;
mod cmd_sessions;
mod cmd_source;
mod cmd_status;
mod cmd_tray;
mod cmd_uninstall;
mod dialog;
mod error;
#[cfg(target_os = "macos")]
mod launchd;
mod link;
mod pick;
mod program;
mod progress;
mod relay_login;
mod server;
mod service;
mod stop;
mod style;
mod summary;
mod table;
mod tray;
mod tray_app;
mod upgrade;
#[cfg(windows)]
mod windows_program;

/// A pre-release build is given its version when it is built: the version
/// in `Cargo.toml`, then `+pre.` and the commit. A build made with the
/// justfile has `+dev.` in place of `+pre.`.
const VERSION: &str = match option_env!("GAGE_DEV_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Connect coding agent sessions on this machine to Gage
#[derive(Parser)]
#[command(name = "gage", version = VERSION, arg_required_else_help = true)]
struct Cli {
    /// Hub URL [default: the hub of this computer]
    ///
    /// Given before the command, as in `gage --server URL session list`, so
    /// that the help of a command lists only what that command takes.
    #[arg(long, env = "GAGE_SERVER", hide_env = true, value_name = "URL")]
    server: Option<String>,

    /// What the agents on Windows give, where GAGE_HOME cannot be set
    #[arg(long, value_name = "DIR", hide = true)]
    gage_home: Option<PathBuf>,

    /// What the service on Windows gives: a variable of the shell that
    /// installed it, which Windows does not give to what it starts
    #[arg(long, value_name = "NAME=VALUE", hide = true)]
    set: Vec<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up Gage
    ///
    /// Asks where your hub is, which coding agents and projects to copy,
    /// and how far back. It then starts Gage in the background, gives the
    /// hub to your agents, and copies your sessions. Run it again to
    /// change an answer.
    Init(cmd_init::InitArgs),

    /// Show how Gage stands on this computer
    ///
    /// Says in one box what 'gage hub status', 'gage connector status', and
    /// 'gage mcp status' say. Ends with 1 when any of them has a problem.
    Status,

    /// Manage sessions
    Session {
        #[command(subcommand)]
        command: cmd_sessions::SessionCommand,
    },

    /// Manage session sources
    ///
    /// A source is a directory of coding agent sessions on this computer.
    Source {
        #[command(subcommand)]
        command: cmd_source::SourceCommand,
    },

    /// Start query REPL / run SQL
    ///
    /// Reads statements from a prompt when none is given. Type \? there for
    /// help.
    Query(cmd_query::QueryArgs),

    /// Show or edit the Gage config
    Config(cmd_config::ConfigArgs),

    /// Manage the Gage connector
    ///
    /// The connector copies the sessions of this computer to the hub as
    /// they are written.
    Connector {
        #[command(subcommand)]
        command: cmd_connector::ConnectorCommand,
    },

    /// Manage Gage MCP
    Mcp {
        #[command(subcommand)]
        command: cmd_mcp::McpCommand,
    },

    /// Manage a hub on this computer
    ///
    /// A hub keeps the sessions of your computers and answers the queries
    /// of your agents, on a computer of your own.
    Hub {
        #[command(subcommand)]
        command: cmd_hub::HubCommand,
    },

    /// Join a hub on another computer
    ///
    /// Has this computer use the hub that made the ticket. 'gage hub invite'
    /// on the hub's computer shows the ticket. A ticket is good once, and
    /// for ten minutes. 'gage init' asks for the ticket and sets up the rest.
    Join {
        /// The ticket that 'gage hub invite' made [default: asked for]
        ticket: Option<String>,
    },

    /// Leave the hub that this computer joined
    ///
    /// This computer no longer uses the hub. The sessions that it sent
    /// stay there, unless you use --delete.
    Leave {
        /// Have the hub delete the sessions of this site
        #[arg(long)]
        delete: bool,

        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// Upgrade Gage
    ///
    /// Downloads a release from GitHub, checks it, and installs it in place
    /// of this program. Your settings and session data stay. Gage then asks
    /// before it restarts what runs in the background.
    Upgrade {
        /// Version to install [default: latest]
        version: Option<String>,
    },

    /// Uninstall Gage
    ///
    /// Stops Gage, leaves the hub that this computer joined, removes Gage
    /// from your coding agents, and removes the program. Your settings and
    /// session data stay.
    Uninstall {
        /// Skip confirmation
        #[arg(short, long)]
        yes: bool,
    },

    /// What the installer runs
    #[command(hide = true)]
    Installed,

    /// Manage the Gage icon in the system tray
    ///
    /// The icon says how Gage stands, with a menu to stop and start it.
    /// Gage runs in the background with or without it.
    Tray {
        #[command(subcommand)]
        command: cmd_tray::TrayCommand,
    },
}

fn main() -> ExitCode {
    // Every spinner and bar renders with the Gage theme
    dialog::install_theme();
    let matches = Cli::command()
        .try_get_matches()
        .unwrap_or_else(|e| without_hidden(e, &Cli::command()).exit());
    error::set_command(command_path(&matches));
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    if let Some(home) = &cli.gage_home {
        // SAFETY: no other thread was started yet
        unsafe { env::set_var("GAGE_HOME", home) };
    }
    for (name, value) in cli.set.iter().filter_map(|set| set.split_once('=')) {
        // SAFETY: no other thread was started yet
        unsafe { env::set_var(name, value) };
    }
    let result = run(&cli);
    // The hub that this computer joined is told that the program ends.
    link::close();
    exit_code(result)
}

fn run(cli: &Cli) -> Result<(), CliError> {
    let command = match &cli.command {
        Command::Init(args) => return cmd_init::run(args),
        Command::Installed => return cmd_init::installed(VERSION),
        Command::Uninstall { yes } => return cmd_uninstall::run(*yes),
        Command::Upgrade { version } => return upgrade::run(version.as_deref(), VERSION),
        Command::Tray { command } => return Ok(cmd_tray::run(command)?),
        // What runs a hub does not ask one.
        Command::Hub { command } => return cmd_hub::run(command, VERSION),
        Command::Source { command } => return cmd_source::run(command),
        Command::Config(args) => return cmd_config::run(args),
        Command::Join { ticket } => return cmd_join::run(ticket.as_deref()),
        Command::Leave { delete, yes } => return cmd_join::leave(*delete, *yes),
        command => command,
    };
    // A computer that joined a hub has it at an address of its own, for as
    // long as the pipe to it is there. The connector keeps the pipe.
    let joined = Joined::load().context("reading the hub that was joined")?;
    // A command that manages the connector asks no hub, and would have the
    // address of the pipe when the connector that it starts wants it.
    let keeps = matches!(command, Command::Connector { command } if command.runs());
    if keeps || !matches!(command, Command::Connector { .. }) {
        link::start(keeps)?;
    }
    let joined = joined.map(|joined| joined.url());
    let is_joined = joined.is_some();
    let named = cli.server.clone().or(joined);
    let client = Client::new(&server::url(named.as_deref(), &cmd_hub::root()));
    let result = match command {
        Command::Status => cmd_status::run(&client, VERSION),
        Command::Session { command } => cmd_sessions::run(command, &client),
        Command::Query(args) => cmd_query::run(&client, args),
        Command::Mcp { command } => cmd_mcp::run(command, &client),
        Command::Connector { command } => cmd_connector::run(command, &client, VERSION),
        // These were run above, before a hub was asked.
        Command::Init(_)
        | Command::Installed
        | Command::Uninstall { .. }
        | Command::Upgrade { .. }
        | Command::Tray { .. }
        | Command::Hub { .. }
        | Command::Source { .. }
        | Command::Config(_)
        | Command::Join { .. }
        | Command::Leave { .. } => Ok(()),
    };
    // A hub that a computer joined issues it no token again when it starts,
    // so what the error of a hub on this computer advises is of no use.
    match result {
        Err(CliError::Other(e)) if is_joined && guidance(&e) == Some(LOG_IN) => Err(guided(
            "the hub does not take the token of this computer",
            "The computer may have been removed from the hub. Run 'gage hub invite' on the hub \
             computer, and run the command that it shows here.",
        )
        .into()),
        result => result,
    }
}

/// `error` without the commands that are hidden among those it suggests
/// in place of one that is not a command. A hidden command is not for the
/// user to run, so it is not offered.
fn without_hidden(mut error: clap::Error, command: &clap::Command) -> clap::Error {
    use clap::error::{ContextKind, ContextValue};

    let Some(ContextValue::Strings(suggested)) = error.get(ContextKind::SuggestedSubcommand) else {
        return error;
    };
    let hidden = hidden_commands(command);
    let shown: Vec<String> = suggested
        .iter()
        .filter(|name| !hidden.contains(name))
        .cloned()
        .collect();
    if shown.is_empty() {
        drop(error.remove(ContextKind::SuggestedSubcommand));
    } else {
        let shown = ContextValue::Strings(shown);
        drop(error.insert(ContextKind::SuggestedSubcommand, shown));
    }
    error
}

/// The names of the commands of `command` that are hidden, at every level.
fn hidden_commands(command: &clap::Command) -> Vec<String> {
    let mut hidden = Vec::new();
    for subcommand in command.get_subcommands() {
        if subcommand.is_hide_set() {
            hidden.push(subcommand.get_name().to_string());
        }
        hidden.extend(hidden_commands(subcommand));
    }
    hidden
}

/// The command that `matches` is of, as the user gave it without its
/// arguments, such as `gage session list`.
fn command_path(matches: &ArgMatches) -> String {
    let mut path = env!("CARGO_BIN_NAME").to_string();
    let mut matches = matches;
    while let Some((name, command)) = matches.subcommand() {
        path.push(' ');
        path.push_str(name);
        matches = command;
    }
    path
}

/// The one place a command's outcome becomes process state.
fn exit_code(result: Result<(), CliError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Exit { code, message }) => {
            if let Some(message) = message {
                eprintln!("{message}");
            }
            ExitCode::from(code)
        }
        Err(CliError::Other(e)) => {
            error::report(&e);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn an_error_starts_with_the_command_and_not_its_arguments() {
        let path = |args: &[&str]| {
            let args = ["gage"].iter().chain(args);
            command_path(&Cli::command().try_get_matches_from(args).unwrap())
        };
        assert_eq!(path(&["hub", "status"]), "gage hub status");
        assert_eq!(
            path(&["session", "list", "-s", "claude"]),
            "gage session list"
        );
        assert_eq!(
            path(&["--server", "http://x", "session", "push"]),
            "gage session push"
        );
    }

    #[test]
    fn a_hidden_command_is_not_suggested() {
        let said = |args: &[&str]| {
            let args = ["gage"].iter().chain(args);
            let error = Cli::command().try_get_matches_from(args).unwrap_err();
            without_hidden(error, &Cli::command()).to_string()
        };
        let install = said(&["install"]);
        assert!(install.contains("'init'"), "{install}");
        assert!(!install.contains("installed"), "{install}");
        // With nothing left to suggest, there is no tip.
        let headers = said(&["mcp", "header"]);
        assert!(!headers.contains("headers"), "{headers}");
        assert!(hidden_commands(&Cli::command()).contains(&"installed".to_string()));
    }

    #[test]
    fn command_definitions_are_consistent() {
        Cli::command().debug_assert();
    }

    fn parses(args: &[&str]) -> bool {
        Cli::try_parse_from(["gage"].iter().chain(args)).is_ok()
    }

    #[test]
    fn push_takes_named_sessions_or_a_selection() {
        let parse = |args: &[&str]| parses(&[&["session", "push"], args].concat());
        assert!(parse(&[]));
        assert!(parse(&["claude", "abc", "def"]));
        assert!(parse(&["-d", "7", "-n", "10"]));
        assert!(parse(&["--all"]));
        assert!(parse(&["--all", "--yes"]));
        assert!(parse(&["claude", "-a"]));
        assert!(!parse(&["--all", "-n", "10"]));
        assert!(!parse(&["claude", "abc", "--all"]));
        assert!(!parse(&["claude", "abc", "--days", "7"]));
        assert!(!parse(&["claude", "abc", "--limit", "1"]));
    }

    #[test]
    fn list_takes_a_source_as_an_option_and_one_way_to_say_how_many() {
        let parse = |args: &[&str]| parses(&[&["session", "list"], args].concat());
        assert!(parse(&[]));
        assert!(parse(&[
            "-s",
            "claude",
            "-mm",
            "--since",
            "7d",
            "-p",
            "-home-ada-x"
        ]));
        assert!(parse(&[
            "--hub",
            "--source",
            "claude",
            "-n",
            "5",
            "--full-id"
        ]));
        assert!(parse(&["--empty", "--all"]));
        assert!(!parse(&["claude"]));
        assert!(!parse(&["--all", "-n", "5"]));
        assert!(!parse(&["--since", "soon"]));
        assert!(!parse(&["--hub", "--empty"]));
        assert!(parse(&["-H"]));
        assert!(!parse(&["--stored"]));
    }

    #[test]
    fn a_service_is_given_variables_before_its_command() {
        let args = [
            "--set",
            "GAGE_HOME=C:\\my gage",
            "hub",
            "start",
            "--service",
        ];
        assert!(parses(&args));
        let args = [
            "--set",
            "A=1",
            "--set",
            "B=2",
            "connector",
            "start",
            "--service",
        ];
        assert!(parses(&args));
    }

    #[test]
    fn the_tray_is_installed_shown_and_quit() {
        let parse = |args: &[&str]| parses(&[&["tray"], args].concat());
        assert!(!parse(&[]));
        assert!(parse(&["install"]));
        assert!(parse(&["uninstall"]));
        assert!(parse(&["show"]));
        assert!(parse(&["show", "--foreground"]));
        assert!(parse(&["quit"]));
        assert!(!parse(&["start"]));
    }

    #[test]
    fn init_takes_yes_and_how_far_back() {
        let parse = |args: &[&str]| parses(&[&["init"], args].concat());
        assert!(parse(&[]));
        assert!(parse(&["--yes"]));
        assert!(parse(&["-y", "--new"]));
        assert!(parse(&["-y", "--days", "30"]));
        assert!(!parse(&["--new", "--days", "7"]));
        assert!(!parse(&["--ticket", "x"]));
    }

    #[test]
    fn a_connector_copies_from_now_on_or_from_some_days_back() {
        let parse = |args: &[&str]| parses(&[&["connector", "start", "-f"], args].concat());
        assert!(parse(&[]));
        assert!(parse(&["--new"]));
        assert!(parse(&["--days", "7"]));
        assert!(!parse(&["--new", "--days", "7"]));
        assert!(!parse(&["--days", "soon"]));
    }

    #[test]
    fn a_hub_is_started_in_the_foreground_at_an_address() {
        let parse = |args: &[&str]| parses(&[&["hub", "start"], args].concat());
        assert!(parse(&[]));
        assert!(parse(&["--foreground", "--listen", "127.0.0.1:8000"]));
        assert!(parse(&["-f", "--connector", "--new"]));
        assert!(parse(&["-f", "--connector", "--days", "7"]));
        assert!(parse(&["-f", "--no-connector"]));
        assert!(!parse(&["-f", "--connector", "--no-connector"]));
        assert!(!parse(&["-f", "--connector", "--new", "--days", "7"]));
        assert!(!parse(&["--listen", "8000"]));
    }
}
