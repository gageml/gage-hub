//! The `uninstall` command: take Gage off this computer in one dialog.
//!
//! It stops what runs in the background, leaves the hub that this computer
//! joined, removes Gage from the coding agents, and removes the program.
//! The settings and the session data stay.

use std::env;
use std::path::Path;

use anyhow::Context;
use gage_connector::error::guided;
use gage_connector::site;

use crate::agent::{self, Has};
use crate::cmd_connector;
use crate::cmd_hub;
use crate::cmd_init::{HubName, Outcome, Place, hub_name, labels, step};
use crate::cmd_join;
use crate::cmd_source::shown;
use crate::dialog::{self, DialogError, DialogResult};
use crate::error::CliError;
use crate::link::Joined;
use crate::tray_app;

pub fn run(yes: bool) -> Result<(), CliError> {
    dialog::run("Uninstall Gage", || uninstall(yes))
}

fn uninstall(yes: bool) -> Result<DialogResult, DialogError> {
    if !yes {
        dialog::log::warning(format!(
            "{}\n\nSettings and session data in {} will NOT be deleted.",
            dialog::about_to(
                "stop Gage, remove it from your coding agents, and remove the program"
            ),
            shown(&site::gage_home())
        ))?;
    }
    dialog::confirm_prompt(yes, "Continue?", false)?;
    let joined = Joined::load().context("reading the hub that was joined")?;
    // While the hub can still be asked what it is called.
    let hub = match &joined {
        Some(_) => step("Checking the hub", || hub_name(Place::Elsewhere)),
        None => None,
    };
    let mut outcome = Outcome::default();
    step("Removing Gage", || {
        remove(joined.as_ref(), hub, &mut outcome)
    })?;
    outcome.show()?;
    Ok("Gage is uninstalled".into())
}

/// Remove everything but the settings and the session data, and say in
/// `outcome` what was done.
fn remove(
    joined: Option<&Joined>,
    hub: Option<HubName>,
    outcome: &mut Outcome,
) -> anyhow::Result<()> {
    // Only its user can stop what runs in a terminal.
    if cmd_hub::runs_in_terminal()? {
        return Err(guided(
            "the hub of this computer is running in a terminal",
            "Press Ctrl+C there to stop it, and run 'gage uninstall' again.",
        ));
    }
    let had_hub = cmd_hub::runs_here()?;
    cmd_connector::remove_service()?;
    cmd_hub::remove_service()?;
    if gage_connector::run::is_running()? {
        return Err(guided(
            "a connector is running in a terminal",
            "Press Ctrl+C there to stop it, and run 'gage uninstall' again.",
        ));
    }
    if had_hub {
        let stopped = "Stopped the hub on this computer";
        outcome.changes.push(stopped.to_string());
    }
    if let Some(joined) = joined {
        let stopped = "Stopped copying sessions from this computer";
        outcome.changes.push(stopped.to_string());
        if cmd_join::forget(joined)?.is_err() {
            outcome.problems.push(
                "The hub was not told. It still lists this computer. Use 'gage hub remove' \
                 there to remove it."
                    .to_string(),
            );
        }
        let id = cmd_join::short(&joined.hub.id);
        let hub = hub.map_or_else(|| id.to_string(), |hub| hub.to_string());
        outcome.changes.push(format!("Left hub {hub}"));
    }
    if tray_app::uninstall()? {
        let place = tray_app::PLACE;
        outcome
            .changes
            .push(format!("Removed Gage from your {place}"));
    }
    let mut removed = Vec::new();
    for agent in agent::installed() {
        if agent.has_gage() == Has::No {
            continue;
        }
        match agent.remove_server() {
            Ok(()) => removed.push(agent),
            Err(e) => {
                let label = agent.label();
                outcome
                    .problems
                    .push(format!("Gage was not removed from {label}: {e:#}"));
            }
        }
    }
    if !removed.is_empty() {
        let agents = labels(&removed);
        outcome.changes.push(format!("Removed Gage from {agents}"));
    }
    let program = env::current_exe().context("finding this program")?;
    if is_built_here(&program) {
        // A build in a source tree is its developer's to remove.
        let kept = format!("Kept {}, which was built here", shown(&program));
        outcome.changes.push(kept);
    } else {
        remove_program(&program)?;
        outcome.changes.push(format!("Removed {}", shown(&program)));
    }
    Ok(())
}

/// Whether `program` is in the directory that cargo builds into, and so
/// was not put there by the installer.
fn is_built_here(program: &Path) -> bool {
    let names: Vec<_> = program
        .ancestors()
        .skip(1)
        .take(2)
        .filter_map(|dir| dir.file_name())
        .collect();
    matches!(names.as_slice(), [_, target] if *target == "target")
}

/// Remove the program at `program`, which is this one.
#[cfg(unix)]
fn remove_program(program: &Path) -> anyhow::Result<()> {
    std::fs::remove_file(program).with_context(|| format!("removing {}", program.display()))
}

/// Remove the program at `program`, which is this one, with what the
/// installer put beside it. Windows does not delete a program that runs,
/// so it is gone once this process has ended.
#[cfg(windows)]
fn remove_program(program: &Path) -> anyhow::Result<()> {
    crate::windows_program::remove(program)
}

#[cfg(not(any(unix, windows)))]
fn remove_program(program: &Path) -> anyhow::Result<()> {
    std::fs::remove_file(program).with_context(|| format!("removing {}", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_in_the_build_directory_is_kept() {
        assert!(is_built_here(Path::new("/src/gage-hub/target/debug/gage")));
        assert!(is_built_here(Path::new("/src/gage-hub/target/local/gage")));
        assert!(!is_built_here(Path::new("/home/ada/.local/bin/gage")));
        assert!(!is_built_here(Path::new("/target/gage")));
        assert!(!is_built_here(Path::new("gage")));
    }
}
