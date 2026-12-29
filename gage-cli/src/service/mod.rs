//! The background services: the `hub start` command and the `connector
//! start` command, each kept running for this user alone by what the
//! operating system has for that. It is systemd on Linux, launchd on
//! macOS, and Task Scheduler on Windows, whose own services are for the
//! whole computer and need an administrator. Other systems have none.
//!
//! A unit is one of the two. Its `install` installs the service for a
//! program, in place of an earlier one, to run from each login on. It is
//! not started, and one that runs is stopped, since it is the program as it
//! was before. Its `stop` stops the service until the next login, and its
//! `uninstall` stops and removes it and returns whether there was one.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::env;

use gage_connector::error::guided;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

/// What the user can have set to say where things are. The service manager
/// does not run the user's shell, so the service is given what is set now.
const VARIABLES: [&str; 8] = [
    "GAGE_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GROK_HOME",
    "GEMINI_CLI_HOME",
    "COPILOT_HOME",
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
    not(any(target_os = "linux", target_os = "macos", windows)),
    expect(dead_code, reason = "for the systems that have a service")
)]
pub fn variables() -> Vec<(&'static str, String)> {
    VARIABLES
        .iter()
        .filter_map(|name| Some((*name, env::var(name).ok().filter(|v| !v.is_empty())?)))
        .collect()
}

pub use system::{CONNECTOR, HUB, is_available};
#[cfg(windows)]
pub use windows::{command_line, console_host, log_to, quote};

/// The error of a system that cannot keep `what` running in the background,
/// as `the hub`. `foreground` is the command that runs it in a terminal.
///
/// On Linux, a shell that was not started by a login does not say where
/// the user's systemd is, as one of `su` does not. The system then has
/// what is needed, and the shell does not find it.
pub fn unavailable(what: &str, foreground: &str) -> anyhow::Error {
    let is_lost = cfg!(target_os = "linux") && env::var_os("XDG_RUNTIME_DIR").is_none();
    if is_lost {
        return guided(
            format!("this shell cannot use systemd to run {what} in the background"),
            "To fix this, log in as this user (e.g. using 'ssh' or 'machinectl shell') or run \
             'export XDG_RUNTIME_DIR=/run/user/$(id -u)' and try again.",
        );
    }
    guided(
        format!("this system cannot run {what} in the background"),
        format!("Use '{foreground}' to run it."),
    )
}

/// What a user is told whose services end when they log out, as those of
/// a server do unless it is told otherwise, or `None` when theirs go on.
/// `what` is the service, as a sentence starts with it. The command is on a
/// line of its own and in the color of a command, to be copied.
pub fn linger_hint(what: &str) -> Option<String> {
    if lingers() {
        return None;
    }
    let command = console::style("loginctl enable-linger").cyan();
    Some(format!(
        "{what} runs while you're logged in. To run it when the computer starts, run:\n\n\
         {command}"
    ))
}

/// Whether the services of this user go on when the user is not logged in.
/// What cannot be asked is taken to be so, and nothing is said.
#[cfg(target_os = "linux")]
fn lingers() -> bool {
    use std::process::{Command, Stdio};

    let shown = Command::new("loginctl")
        .args(["show-user", "--property", "Linger", "--value"])
        .arg(env::var_os("USER").unwrap_or_default())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    shown.map_or(true, |shown| {
        String::from_utf8_lossy(&shown.stdout).trim() != "no"
    })
}

/// Only systemd ends the services of a user who logs out.
#[cfg(not(target_os = "linux"))]
fn lingers() -> bool {
    true
}

/// A system that has nothing to keep the hub running with.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    use std::path::{Path, PathBuf};

    use anyhow::bail;

    use super::State;

    const NONE: &str = "this system has no background services";

    /// A service of this program, which this system cannot have.
    pub struct Unit;

    pub const CONNECTOR: Unit = Unit;
    pub const HUB: Unit = Unit;

    pub fn is_available() -> bool {
        false
    }

    #[expect(clippy::unused_self, reason = "as it is on the others")]
    impl Unit {
        #[expect(clippy::unnecessary_wraps, reason = "as it is on the others")]
        pub fn state(&self) -> anyhow::Result<State> {
            Ok(State::NotInstalled)
        }

        #[expect(clippy::unnecessary_wraps, reason = "as it is on the others")]
        pub fn program(&self) -> anyhow::Result<Option<PathBuf>> {
            Ok(None)
        }

        pub fn install(&self, _: &Path) -> anyhow::Result<()> {
            bail!(NONE)
        }

        pub fn start(&self) -> anyhow::Result<()> {
            bail!(NONE)
        }

        pub fn stop(&self) -> anyhow::Result<()> {
            bail!(NONE)
        }

        pub fn uninstall(&self) -> anyhow::Result<bool> {
            bail!(NONE)
        }
    }
}
