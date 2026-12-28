//! The `hub` commands: the hub of this computer.

use std::env;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args, Subcommand};
use gage_hub::{Hub, Status};

#[derive(Subcommand)]
pub enum HubCommand {
    /// Start hub
    ///
    /// The hub keeps your sessions and answers queries. It runs in this
    /// terminal until interrupted.
    Start(StartArgs),

    /// Show hub status
    ///
    /// Says whether the hub of this computer runs, and where. Ends with 1
    /// when it does not run.
    Status,
}

#[derive(Args)]
pub struct StartArgs {
    /// Run in foreground
    #[arg(short, long)]
    foreground: bool,

    /// Address to listen on [default: as before, or 127.0.0.1:7433]
    #[arg(long, value_name = "ADDR:PORT")]
    listen: Option<SocketAddr>,
}

/// Run `command`. Returns whether all is well: `status` of a hub that does
/// not run says so and is not well.
pub fn run(command: &HubCommand, version: &str) -> anyhow::Result<bool> {
    match command {
        HubCommand::Start(args) => start(args, version).map(|()| true),
        HubCommand::Status => status(),
    }
}

/// The Gage home: `GAGE_HOME` when it is set, and else `.gage` in the home
/// directory of the user.
fn gage_home() -> anyhow::Result<PathBuf> {
    if let Some(home) = env::var_os("GAGE_HOME") {
        return Ok(PathBuf::from(home));
    }
    let home = env::home_dir().context("finding your home directory")?;
    Ok(home.join(".gage"))
}

/// Where the hub of this computer keeps what it has.
fn root() -> anyhow::Result<PathBuf> {
    Ok(gage_home()?.join("hub"))
}

fn start(args: &StartArgs, version: &str) -> anyhow::Result<()> {
    if !args.foreground {
        bail!("the hub cannot run in the background yet. Use 'gage hub start --foreground'.");
    }
    let root = root()?;
    let hub = Hub::open(&root, version).with_context(|| format!("opening {}", root.display()))?;
    let asked = args.listen.or_else(|| gage_hub::listen(&root));
    let asked = asked.unwrap_or_else(gage_hub::default_address);
    let listener = match TcpListener::bind(asked) {
        Ok(listener) => listener,
        Err(e) if e.kind() == ErrorKind::AddrInUse => bail!(
            "{asked} is in use. Use 'gage hub status' to check for a running hub, or \
             'gage hub start --foreground --listen 127.0.0.1:PORT' to use another port."
        ),
        Err(e) => return Err(e).with_context(|| format!("listening on {asked}")),
    };
    // The port that was asked for can be 0, which is any that is free.
    let address = listener.local_addr()?;
    gage_hub::keep_listen(&root, address).context("keeping where the hub listens")?;
    println!("Hub is running at http://{address}");
    println!("Press Ctrl+C to stop it");
    hub.serve(listener).context("the hub ended")?;
    println!("Hub is stopped");
    Ok(())
}

/// How long a hub has to answer.
const TIMEOUT: Duration = Duration::from_secs(2);

/// What the hub at `address` says of itself, or why it did not.
fn ask(address: SocketAddr) -> Result<Status, ureq::Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    agent
        .get(format!("http://{address}/v1/status"))
        .call()?
        .body_mut()
        .read_json()
}

fn status() -> anyhow::Result<bool> {
    let root = root()?;
    let address = gage_hub::listen(&root).unwrap_or_else(gage_hub::default_address);
    let rows = match ask(address) {
        Ok(status) => vec![
            ("Hub", "Running".to_string()),
            ("Address", format!("http://{address}")),
            ("Store", status.root.display().to_string()),
            ("Version", status.version),
        ],
        // Nothing listens there.
        Err(ureq::Error::Io(_) | ureq::Error::ConnectionFailed) => {
            println!("Hub  Not running");
            println!("\nUse 'gage hub start --foreground' to start it.");
            return Ok(false);
        }
        Err(_) => {
            println!("Hub  Not running");
            println!(
                "\nSomething else answers at {address}. Use 'gage hub start --foreground \
                      --listen 127.0.0.1:PORT' to start the hub at another port."
            );
            return Ok(false);
        }
    };
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0);
    for (label, value) in rows {
        println!("{label:width$}  {value}");
    }
    Ok(true)
}
