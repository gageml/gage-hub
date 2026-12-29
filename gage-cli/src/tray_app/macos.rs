//! The icon in the menu bar of macOS.
//!
//! A user looks for programs among the applications. So the tray has a
//! small application of its own, which this puts together and which runs
//! `gage tray`. An agent of launchd starts the tray at login, as it does
//! the services.

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::launchd::{self, Agent, Spec};
use crate::service;

const AGENT: Agent = Agent("io.gage.menu-bar");

/// What the application is called by macOS. It is not shown.
const IDENTIFIER: &str = "io.gage.app";

/// What macOS shows the application as.
const NAME: &str = "Gage";

/// What the application runs, which runs the tray.
const LAUNCHER: &str = "gage-menu-bar";

/// What users of the system call the place of the icon.
pub const PLACE: &str = "menu bar";

const ICON: &[u8] = include_bytes!("../../../assets/gage.icns");

/// Whether the icon starts at login.
pub fn is_installed() -> bool {
    AGENT.is_installed()
}

/// Add Gage to the applications and to what starts at login. The icon is
/// not shown, and one that is shown is ended.
pub fn install() -> anyhow::Result<()> {
    AGENT.stop().context("ending the icon")?;
    super::stop()?;
    let program = env::current_exe().context("finding this program")?;
    let program = program
        .to_str()
        .with_context(|| format!("{} is not UTF-8", program.display()))?;
    make_application(program)?;
    AGENT
        .write(&Spec {
            command: [program]
                .into_iter()
                .chain(super::SHOW)
                .map(str::to_string)
                .collect(),
            variables: service::variables(),
            restarts: false,
            is_background: false,
            log: None,
        })
        .context("installing the icon")
}

/// Show the icon. launchd starts it, so it has to be installed.
pub fn start() -> anyhow::Result<()> {
    if !AGENT.is_installed() {
        return Err(gage_connector::error::guided(
            "Gage is not installed in your menu bar",
            "Use 'gage tray install'.",
        ));
    }
    AGENT.start().context("starting the icon")
}

/// End the icon and remove it and the application. Returns whether it was
/// there.
pub fn uninstall() -> anyhow::Result<bool> {
    let was_installed = AGENT.uninstall().context("removing the icon")?;
    super::stop()?;
    remove_application(&application()?)?;
    Ok(was_installed)
}

/// Ask the process with this pid to end.
pub fn ask_to_end(pid: u32) -> io::Result<()> {
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: kill has no memory effects. The tray holds the lock that its
    // pid is kept beside, so the pid is its own.
    if unsafe { libc::kill(pid, libc::SIGTERM) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The application among the user's own, which need no administrator.
fn application() -> anyhow::Result<PathBuf> {
    let home = env::home_dir().context("finding the home directory")?;
    Ok(home.join(format!("Applications/{NAME}.app")))
}

/// Put the application together, in place of an earlier one. What it runs
/// is a script that runs the tray of the program at `program`.
fn make_application(program: &str) -> anyhow::Result<()> {
    let application = application()?;
    let is_other = application.exists() && !is_ours(&application)?;
    if is_other {
        bail!("{} is another program", application.display());
    }
    remove_application(&application)?;
    let contents = application.join("Contents");
    let making = || format!("making {}", application.display());
    let (programs, resources) = (contents.join("MacOS"), contents.join("Resources"));
    for dir in [&programs, &resources] {
        fs::create_dir_all(dir).with_context(making)?;
    }
    fs::write(contents.join("Info.plist"), info()).with_context(making)?;
    fs::write(resources.join("gage.icns"), ICON).with_context(making)?;
    let launcher = programs.join(LAUNCHER);
    fs::write(&launcher, launcher_script(program)).with_context(making)?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).with_context(making)
}

/// The script that the application runs.
fn launcher_script(program: &str) -> String {
    let quoted = program.replace('\'', r"'\''");
    format!("#!/bin/sh\nexec '{quoted}' {}\n", super::SHOW.join(" "))
}

/// Whether `application` is one that this makes.
fn is_ours(application: &Path) -> anyhow::Result<bool> {
    let info = application.join("Contents/Info.plist");
    match fs::read_to_string(&info) {
        Ok(text) => Ok(text.contains(&format!("<string>{IDENTIFIER}</string>"))),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => Ok(false),
        Err(e) => Err(e).with_context(|| format!("reading {}", info.display())),
    }
}

/// Remove `application` when it is one that this makes.
fn remove_application(application: &Path) -> anyhow::Result<()> {
    if !is_ours(application)? {
        return Ok(());
    }
    fs::remove_dir_all(application).with_context(|| format!("removing {}", application.display()))
}

/// The properties of the application. It has no icon in the Dock. The
/// variables are for when the user opens it, since launchd gives them only
/// to what it starts itself.
fn info() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key>
  <string>{IDENTIFIER}</string>
  <key>CFBundleName</key>
  <string>{NAME}</string>
  <key>CFBundleExecutable</key>
  <string>{LAUNCHER}</string>
  <key>CFBundleIconFile</key>
  <string>gage</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>{version}</string>
  <key>CFBundleVersion</key>
  <string>{version}</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>LSEnvironment</key>
  <dict>
{variables}  </dict>
</dict>
</plist>
"#,
        version = env!("CARGO_PKG_VERSION"),
        variables = launchd::variables(&service::variables()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_application_runs_the_tray_of_this_program() {
        assert_eq!(
            launcher_script("/Users/ada/.local/bin/gage"),
            "#!/bin/sh\nexec '/Users/ada/.local/bin/gage' tray show --foreground\n"
        );
        assert!(launcher_script("/a'b/gage").contains(r"'/a'\''b/gage'"));
    }
}
