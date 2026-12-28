mod cmd_hub;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// A pre-release build is given its version when it is built: the version
/// in `Cargo.toml`, then `+pre.` and the commit.
const VERSION: &str = match option_env!("GAGE_DEV_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Connect coding agent sessions on this machine to Gage
#[derive(Parser)]
#[command(name = "gage", version = VERSION)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Set up Gage
    Init,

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
    let done = match Cli::parse().command {
        None | Some(Command::Init | Command::Installed) => {
            println!("Hello, world!");
            Ok(true)
        }
        Some(Command::Hub { command }) => cmd_hub::run(&command, VERSION),
    };
    match done {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("gage: {e:#}");
            ExitCode::from(1)
        }
    }
}
