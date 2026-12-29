//! The services as agents of launchd.

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{State, variables};
pub use crate::launchd::is_available;
use crate::launchd::{Agent, Spec};

/// A service of this program.
pub struct Unit {
    agent: Agent,
    /// What the program is run with.
    arguments: [&'static str; 3],
    /// Whether it gives way to what the user does.
    is_background: bool,
    /// Where its output goes.
    log: fn() -> PathBuf,
}

/// The connector, which copies in the background and so gives way.
pub const CONNECTOR: Unit = Unit {
    agent: Agent("io.gage.connector"),
    arguments: ["connector", "start", "--service"],
    is_background: true,
    log: crate::cmd_connector::log_path,
};

/// The hub, which answers agents and so does not give way.
pub const HUB: Unit = Unit {
    agent: Agent("io.gage.hub"),
    arguments: ["hub", "start", "--service"],
    is_background: false,
    log: crate::cmd_hub::log_path,
};

impl Unit {
    pub fn state(&self) -> anyhow::Result<State> {
        self.agent.state()
    }

    pub fn program(&self) -> anyhow::Result<Option<PathBuf>> {
        self.agent.program()
    }

    pub fn install(&self, program: &Path) -> anyhow::Result<()> {
        let program = program
            .to_str()
            .with_context(|| format!("{} is not UTF-8", program.display()))?;
        let command = [program].into_iter().chain(self.arguments);
        self.agent
            .write(&Spec {
                command: command.map(str::to_string).collect(),
                variables: variables(),
                restarts: true,
                is_background: self.is_background,
                log: Some((self.log)()),
            })
            .context("installing the service")
    }

    pub fn start(&self) -> anyhow::Result<()> {
        self.agent.start().context("starting the service")
    }

    pub fn stop(&self) -> anyhow::Result<()> {
        self.agent.stop().context("stopping the service")
    }

    pub fn uninstall(&self) -> anyhow::Result<bool> {
        self.agent.uninstall().context("removing the service")
    }
}
