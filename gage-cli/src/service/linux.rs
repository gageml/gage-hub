//! The service as a unit of systemd.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, anyhow};
use service_manager::{
    RestartPolicy, ServiceInstallCtx, ServiceLabel, ServiceLevel, ServiceManager, ServiceStartCtx,
    ServiceStatus, ServiceStatusCtx, ServiceStopCtx, ServiceUninstallCtx,
};

use super::{State, variables};

/// A service of this program.
pub struct Unit {
    /// systemd knows the service by the last two parts of this name, as
    /// `gage-hub.service`.
    label: &'static str,
    description: &'static str,
    /// What the program is run with.
    arguments: &'static str,
    /// Whether it gives way to what else the computer does.
    is_nice: bool,
}

/// The connector, which copies in the background and so gives way.
pub const CONNECTOR: Unit = Unit {
    label: "io.gage.connector",
    description: "Copy coding agent sessions to Gage",
    arguments: "connector start --service",
    is_nice: true,
};

/// The hub, which answers agents and so does not give way.
pub const HUB: Unit = Unit {
    label: "io.gage.hub",
    description: "Keep coding agent sessions and answer queries of them",
    arguments: "hub start --service",
    is_nice: false,
};

/// Whether this user has a service manager that runs. A container often has
/// none.
pub fn is_available() -> bool {
    Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

impl Unit {
    pub fn state(&self) -> anyhow::Result<State> {
        let status = manager()?
            .status(ServiceStatusCtx {
                label: self.label()?,
            })
            .context("asking for the state of the service")?;
        Ok(match status {
            ServiceStatus::NotInstalled => State::NotInstalled,
            ServiceStatus::Stopped(_) => State::Stopped,
            ServiceStatus::Running => State::Running,
        })
    }

    pub fn program(&self) -> anyhow::Result<Option<PathBuf>> {
        let unit = format!("{}.service", self.label()?.to_script_name());
        let output = Command::new("systemctl")
            .args([
                "--user",
                "show",
                &unit,
                "--property",
                "ExecStart",
                "--value",
            ])
            .stdin(Stdio::null())
            .output()
            .context("asking systemd what the service runs")?;
        Ok(program_in(&String::from_utf8_lossy(&output.stdout)))
    }

    pub fn install(&self, program: &Path) -> anyhow::Result<()> {
        let variables = variables();
        let program = program
            .to_str()
            .with_context(|| format!("{} is not UTF-8", program.display()))?;
        manager()?
            .install(ServiceInstallCtx {
                label: self.label()?,
                program: PathBuf::from(program),
                args: Vec::new(),
                contents: Some(self.unit(program, &variables)),
                username: None,
                working_directory: None,
                environment: None,
                autostart: true,
                restart_policy: RestartPolicy::default(),
            })
            .context("installing the service")?;
        if self.state()? == State::Running {
            self.stop()?;
        }
        Ok(())
    }

    pub fn start(&self) -> anyhow::Result<()> {
        manager()?
            .start(ServiceStartCtx {
                label: self.label()?,
            })
            .context("starting the service")
    }

    pub fn stop(&self) -> anyhow::Result<()> {
        manager()?
            .stop(ServiceStopCtx {
                label: self.label()?,
            })
            .context("stopping the service")
    }

    pub fn uninstall(&self) -> anyhow::Result<bool> {
        let state = self.state()?;
        if state == State::NotInstalled {
            return Ok(false);
        }
        if state == State::Running {
            self.stop()?;
        }
        manager()?
            .uninstall(ServiceUninstallCtx {
                label: self.label()?,
            })
            .context("removing the service")?;
        Ok(true)
    }

    fn label(&self) -> anyhow::Result<ServiceLabel> {
        let label = self.label;
        label.parse().map_err(|e| anyhow!("{label}: {e}"))
    }

    /// The systemd unit.
    fn unit(&self, program: &str, variables: &[(&str, String)]) -> String {
        let environment: String = variables
            .iter()
            .map(|(name, value)| {
                format!("Environment={}\n", unit_quote(&format!("{name}={value}")))
            })
            .collect();
        // systemd replaces $NAME in a command, and $$ stands for a dollar sign.
        let program = unit_quote(program).replace('$', "$$");
        let (description, arguments) = (self.description, self.arguments);
        let nice = if self.is_nice { "Nice=10\n" } else { "" };
        format!(
            "[Unit]\n\
             Description={description}\n\
             \n\
             [Service]\n\
             ExecStart={program} {arguments}\n\
             {environment}\
             Restart=on-failure\n\
             RestartSec=10\n\
             {nice}\
             \n\
             [Install]\n\
             WantedBy=default.target\n"
        )
    }
}

/// The program in what systemd shows of `ExecStart`, which is
/// `{ path=/x/gage ; argv[]=/x/gage hub start --service ; ... }`.
fn program_in(shown: &str) -> Option<PathBuf> {
    let (_, rest) = shown.split_once("path=")?;
    let (path, _) = rest.split_once(" ; ")?;
    Some(PathBuf::from(path))
}

fn manager() -> anyhow::Result<Box<dyn ServiceManager>> {
    let mut manager = <dyn ServiceManager>::native().context("finding the service manager")?;
    manager
        .set_level(ServiceLevel::User)
        .context("asking for a service of this user")?;
    Ok(manager)
}

/// `text` as one word of a unit file.
fn unit_quote(text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{text}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unit_keeps_what_systemd_would_replace() {
        let unit = HUB.unit(
            r#"/home/a b/100%$x"\gage"#,
            &[("GAGE_HOME", "/srv/50% off".to_string())],
        );
        let start = r#"ExecStart="/home/a b/100%%$$x\"\\gage" hub start --service"#;
        assert!(unit.lines().any(|line| line == start), "{unit}");
        let home = r#"Environment="GAGE_HOME=/srv/50%% off""#;
        assert!(unit.lines().any(|line| line == home), "{unit}");
    }

    #[test]
    fn the_program_is_read_from_what_systemd_shows() {
        let shown = "{ path=/home/a b/gage ; argv[]=/home/a b/gage hub start --service ; \
                     ignore_errors=no ; pid=7 }";
        assert_eq!(program_in(shown), Some(PathBuf::from("/home/a b/gage")));
        assert_eq!(program_in(""), None);
    }

    #[test]
    fn the_hub_does_not_give_way_and_the_connector_does() {
        let unit = HUB.unit("/bin/gage", &[]);
        let start = r#"ExecStart="/bin/gage" hub start --service"#;
        assert!(unit.lines().any(|line| line == start), "{unit}");
        assert!(!unit.contains("Nice="), "{unit}");
        let unit = CONNECTOR.unit("/bin/gage", &[]);
        let start = r#"ExecStart="/bin/gage" connector start --service"#;
        assert!(unit.lines().any(|line| line == start), "{unit}");
        assert!(unit.contains("Nice=10\n"), "{unit}");
    }

    #[test]
    fn systemd_knows_the_service_by_its_name() {
        let name = |unit: &Unit| unit.label().unwrap().to_script_name();
        assert_eq!(name(&CONNECTOR), "gage-connector");
        assert_eq!(name(&HUB), "gage-hub");
    }
}
