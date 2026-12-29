//! The `tray` commands: the Gage icon in the system tray, or in the menu
//! bar of macOS.

use std::thread;
use std::time::{Duration, Instant};

use clap::Subcommand;
use gage_connector::error::guided;

use crate::tray;
use crate::tray_app::{self, PLACE};

#[derive(Subcommand)]
pub enum TrayCommand {
    /// Add Gage to your system tray
    ///
    /// Adds Gage to your applications and to what starts when you log in,
    /// and shows the icon. The icon says how Gage stands, with a menu to
    /// stop and start it.
    Install,

    /// Remove Gage from your system tray
    ///
    /// Removes the icon, and Gage from your applications and from what
    /// starts when you log in. Gage keeps running in the background.
    Uninstall,

    /// Show the icon
    ///
    /// Shows the icon again after it was quit. With --foreground, it runs
    /// in this terminal until it is quit, which is what your desktop runs
    /// when you log in.
    Show {
        /// Run in foreground
        #[arg(short, long)]
        foreground: bool,
    },

    /// Remove the icon
    ///
    /// Gage keeps running in the background. The icon is back at your next
    /// login, or with 'gage tray show'.
    Quit,
}

pub fn run(command: &TrayCommand) -> anyhow::Result<()> {
    match command {
        TrayCommand::Install => install(),
        TrayCommand::Uninstall => uninstall(),
        TrayCommand::Show { foreground: true } => tray::run_tray(),
        TrayCommand::Show { foreground: false } => show(),
        TrayCommand::Quit => quit(),
    }
}

/// Fail on a desktop that has no place for the icon, as on a server.
fn check_has_tray() -> anyhow::Result<()> {
    if tray::has_tray() {
        return Ok(());
    }
    Err(guided(
        format!("this desktop has no {PLACE}"),
        "Gage runs in the background without it. Use 'gage status' to see how it stands.",
    ))
}

fn install() -> anyhow::Result<()> {
    check_has_tray()?;
    tray_app::install()?;
    tray_app::start()?;
    wait_until_shown()?;
    println!("Gage is in your {PLACE}");
    Ok(())
}

fn uninstall() -> anyhow::Result<()> {
    if tray_app::uninstall()? {
        println!("Gage is removed from your {PLACE}");
    } else {
        println!("Gage is not in your {PLACE}");
    }
    Ok(())
}

fn show() -> anyhow::Result<()> {
    if tray_app::is_shown() {
        println!("Gage is already in your {PLACE}");
        return Ok(());
    }
    check_has_tray()?;
    tray_app::start()?;
    wait_until_shown()?;
    println!("Gage is in your {PLACE}");
    Ok(())
}

fn quit() -> anyhow::Result<()> {
    if !tray_app::is_shown() {
        println!("Gage is not in your {PLACE}");
        return Ok(());
    }
    tray_app::stop()?;
    println!("Gage is removed from your {PLACE}. It keeps running in the background.");
    Ok(())
}

/// How long the icon has to be shown once it is started.
const SHOW_TIME: Duration = Duration::from_secs(10);

/// Return once the icon is shown, so that the command says what is so.
fn wait_until_shown() -> anyhow::Result<()> {
    let started = Instant::now();
    while !tray_app::is_shown() {
        if started.elapsed() > SHOW_TIME {
            return Err(guided(
                "the icon was not shown",
                "Use 'gage tray show --foreground' to see why.",
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
