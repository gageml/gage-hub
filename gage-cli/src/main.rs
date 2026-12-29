use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand};
use gage_connector::client::Client;

use crate::error::CliError;

mod agent;
mod checks;
mod cmd_auth;
mod cmd_connector;
mod cmd_hub;
mod cmd_mcp;
mod cmd_query;
mod cmd_sessions;
mod cmd_source;
mod dialog;
mod error;
#[cfg(target_os = "macos")]
mod launchd;
mod program;
mod progress;
mod server;
mod service;
mod stop;
mod style;
mod summary;
mod table;

/// A pre-release build is given its version when it is built: the version
/// in `Cargo.toml`, then `+pre.` and the commit.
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

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set up Gage
    Init,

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

    /// What the installer runs
    #[command(hide = true)]
    Installed,
}

fn main() -> ExitCode {
    // Every spinner and bar renders with the Gage theme
    dialog::install_theme();
    let matches = Cli::command().get_matches();
    error::set_command(command_path(&matches));
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    if let Some(home) = &cli.gage_home {
        // SAFETY: no other thread was started yet
        unsafe { env::set_var("GAGE_HOME", home) };
    }
    exit_code(run(&cli))
}

fn run(cli: &Cli) -> Result<(), CliError> {
    let command = match &cli.command {
        Command::Init | Command::Installed => {
            println!("Hello, world!");
            return Ok(());
        }
        // What runs a hub does not ask one.
        Command::Hub { command } => return cmd_hub::run(command, VERSION),
        Command::Source { command } => return cmd_source::run(command),
        command => command,
    };
    let client = Client::new(&server::url(cli.server.as_deref(), &cmd_hub::root()));
    match command {
        Command::Session { command } => cmd_sessions::run(command, &client),
        Command::Query(args) => cmd_query::run(&client, args),
        Command::Mcp { command } => cmd_mcp::run(command, &client),
        Command::Connector { command } => cmd_connector::run(command, &client, VERSION),
        // These were run above, before a hub was asked.
        Command::Init | Command::Installed | Command::Hub { .. } | Command::Source { .. } => Ok(()),
    }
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
