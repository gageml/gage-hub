//! The service as a unit of systemd.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, anyhow};
use service_manager::{
    RestartPolicy, ServiceInstallCtx, ServiceLabel, ServiceLevel, ServiceManager, ServiceStartCtx,
    ServiceStatus, ServiceStatusCtx, ServiceStopCtx, ServiceUninstallCtx,
};

use super::{State, variables};

/// systemd knows the service by the last two parts of this name, as
/// `gage-hub.service`.
const LABEL: &str = "io.gage.hub";

const DESCRIPTION: &str = "Keep coding agent sessions and answer queries of them";

/// What the program is run with.
const ARGUMENTS: &str = "hub start --service";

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

pub fn state() -> anyhow::Result<State> {
    let status = manager()?
        .status(ServiceStatusCtx { label: label()? })
        .context("asking for the state of the service")?;
    Ok(match status {
        ServiceStatus::NotInstalled => State::NotInstalled,
        ServiceStatus::Stopped(_) => State::Stopped,
        ServiceStatus::Running => State::Running,
    })
}

pub fn program() -> anyhow::Result<Option<PathBuf>> {
    let unit = format!("{}.service", label()?.to_script_name());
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

pub fn install(program: &Path) -> anyhow::Result<()> {
    let variables = variables();
    let program = program
        .to_str()
        .with_context(|| format!("{} is not UTF-8", program.display()))?;
    manager()?
        .install(ServiceInstallCtx {
            label: label()?,
            program: PathBuf::from(program),
            args: Vec::new(),
            contents: Some(unit(program, &variables)),
            username: None,
            working_directory: None,
            environment: None,
            autostart: true,
            restart_policy: RestartPolicy::default(),
        })
        .context("installing the service")?;
    if state()? == State::Running {
        stop()?;
    }
    Ok(())
}

pub fn start() -> anyhow::Result<()> {
    manager()?
        .start(ServiceStartCtx { label: label()? })
        .context("starting the service")
}

pub fn stop() -> anyhow::Result<()> {
    manager()?
        .stop(ServiceStopCtx { label: label()? })
        .context("stopping the service")
}

pub fn uninstall() -> anyhow::Result<bool> {
    let state = state()?;
    if state == State::NotInstalled {
        return Ok(false);
    }
    if state == State::Running {
        stop()?;
    }
    manager()?
        .uninstall(ServiceUninstallCtx { label: label()? })
        .context("removing the service")?;
    Ok(true)
}

fn label() -> anyhow::Result<ServiceLabel> {
    LABEL.parse().map_err(|e| anyhow!("{LABEL}: {e}"))
}

/// The systemd unit. The hub answers agents, so it is not made to give way
/// to what else the computer does.
fn unit(program: &str, variables: &[(&str, String)]) -> String {
    let environment: String = variables
        .iter()
        .map(|(name, value)| format!("Environment={}\n", unit_quote(&format!("{name}={value}"))))
        .collect();
    // systemd replaces $NAME in a command, and $$ stands for a dollar sign.
    let program = unit_quote(program).replace('$', "$$");
    format!(
        "[Unit]\n\
         Description={DESCRIPTION}\n\
         \n\
         [Service]\n\
         ExecStart={program} {ARGUMENTS}\n\
         {environment}\
         Restart=on-failure\n\
         RestartSec=10\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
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
        let unit = unit(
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
    fn systemd_knows_the_service_by_its_name() {
        assert_eq!(label().unwrap().to_script_name(), "gage-hub");
    }
}
