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

    /// What the installer runs
    #[command(hide = true)]
    Installed,
}

fn main() {
    match Cli::parse().command {
        None | Some(Command::Init | Command::Installed) => println!("Hello, world!"),
    }
}
