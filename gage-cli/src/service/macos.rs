//! The service as an agent of launchd.

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{State, variables};
pub use crate::launchd::is_available;
use crate::launchd::{Agent, Spec};

const AGENT: Agent = Agent("io.gage.hub");

pub fn state() -> anyhow::Result<State> {
    AGENT.state()
}

pub fn program() -> anyhow::Result<Option<PathBuf>> {
    AGENT.program()
}

/// The hub answers agents, so it is not made to give way to what the user
/// does.
pub fn install(program: &Path) -> anyhow::Result<()> {
    let program = program
        .to_str()
        .with_context(|| format!("{} is not UTF-8", program.display()))?;
    AGENT
        .write(&Spec {
            command: [program, "hub", "start", "--service"]
                .map(str::to_string)
                .to_vec(),
            variables: variables(),
            restarts: true,
            is_background: false,
            log: Some(crate::cmd_hub::log_path()),
        })
        .context("installing the service")
}

pub fn start() -> anyhow::Result<()> {
    AGENT.start().context("starting the service")
}

pub fn stop() -> anyhow::Result<()> {
    AGENT.stop().context("stopping the service")
}

pub fn uninstall() -> anyhow::Result<bool> {
    AGENT.uninstall().context("removing the service")
}
