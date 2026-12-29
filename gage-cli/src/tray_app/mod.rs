//! The tray as something that is installed: in the applications of the
//! desktop, so that the user can open it, and in what starts at login.
//!
//! The tray itself is this program run as `gage tray` (see `crate::tray`).
//! One runs at a time for a Gage home.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use gage_connector::site;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

pub use system::{PLACE, install, is_installed, start, uninstall};

/// What this program is given to show the tray until it is quit.
const SHOW: [&str; 3] = ["tray", "show", "--foreground"];

fn lock_path() -> PathBuf {
    site::root().join("run").join("tray.lock")
}

/// Where the tray keeps its process id. Windows lets no other program read
/// a file that is locked, so it is not in the lock.
fn pid_path() -> PathBuf {
    site::root().join("run").join("tray.pid")
}

/// Take the lock that one tray at a time can have, or `None` when another
/// has it. It is given up when the file is closed, which the end of the
/// process does in any case.
pub fn lock() -> io::Result<Option<File>> {
    let path = lock_path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = File::create(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    fs::write(pid_path(), std::process::id().to_string())?;
    Ok(Some(file))
}

/// The process id of the tray, when one is shown.
fn pid() -> io::Result<Option<u32>> {
    let file = match File::options().write(true).open(lock_path()) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    match file.try_lock() {
        // No tray has it.
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => {
            let text = fs::read_to_string(pid_path())?;
            Ok(text.trim().parse().ok())
        }
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Whether a tray is shown.
pub fn is_shown() -> bool {
    matches!(pid(), Ok(Some(_)))
}

/// End the tray that is shown, when there is one.
pub fn stop() -> anyhow::Result<()> {
    let Some(shown) = pid().context("looking for the tray")? else {
        return Ok(());
    };
    system::ask_to_end(shown).context("ending the tray")?;
    // The next one needs the lock.
    for _ in 0..50 {
        if pid().context("looking for the tray")?.is_none() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("the tray did not end")
}
