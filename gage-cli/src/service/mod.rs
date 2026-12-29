//! The hub as a background service: the `hub start` command, kept running
//! for this user alone by what the operating system has for that. It is
//! systemd on Linux and launchd on macOS. Other systems have none yet.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::env;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

/// What the user can have set to say where things are. The service manager
/// does not run the user's shell, so the service is given what is set now.
const VARIABLES: [&str; 5] = [
    "GAGE_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "PI_CODING_AGENT_DIR",
    "XDG_DATA_HOME",
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    NotInstalled,
    Stopped,
    Running,
}

/// Those of the variables that are set, with their values.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos")),
    expect(dead_code, reason = "for the systems that have a service")
)]
fn variables() -> Vec<(&'static str, String)> {
    VARIABLES
        .iter()
        .filter_map(|name| Some((*name, env::var(name).ok().filter(|v| !v.is_empty())?)))
        .collect()
}

/// Whether the hub can be kept running in the background here.
pub fn is_available() -> bool {
    system::is_available()
}

pub fn state() -> anyhow::Result<State> {
    system::state()
}

/// The program that the service is installed to run, or `None` when that is
/// not known.
pub fn program() -> anyhow::Result<Option<PathBuf>> {
    system::program()
}

/// Install the service for the program at `program`, in place of an earlier
/// one, to run from each login on. It is not started. One that runs is
/// stopped, since it is the program as it was before.
pub fn install(program: &Path) -> anyhow::Result<()> {
    system::install(program)
}

pub fn start() -> anyhow::Result<()> {
    system::start()
}

/// Stop the service until the next login.
pub fn stop() -> anyhow::Result<()> {
    system::stop()
}

/// Stop and remove the service. Returns whether there was one.
pub fn uninstall() -> anyhow::Result<bool> {
    system::uninstall()
}

/// A system that has nothing to keep the hub running with.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod system {
    use std::path::{Path, PathBuf};

    use anyhow::bail;

    use super::State;

    const NONE: &str = "this system has no background services";

    pub fn is_available() -> bool {
        false
    }

    #[expect(clippy::unnecessary_wraps, reason = "as it is on the others")]
    pub fn state() -> anyhow::Result<State> {
        Ok(State::NotInstalled)
    }

    #[expect(clippy::unnecessary_wraps, reason = "as it is on the others")]
    pub fn program() -> anyhow::Result<Option<PathBuf>> {
        Ok(None)
    }

    pub fn install(_: &Path) -> anyhow::Result<()> {
        bail!(NONE)
    }

    pub fn start() -> anyhow::Result<()> {
        bail!(NONE)
    }

    pub fn stop() -> anyhow::Result<()> {
        bail!(NONE)
    }

    pub fn uninstall() -> anyhow::Result<bool> {
        bail!(NONE)
    }
}
