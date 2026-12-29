//! The tray on Windows. It is in the Start menu, and in what the user
//! manages as Startup in Settings.
//!
//! This program is one of the console, so both run it through the console
//! host of Windows without a window, as the services are run.

use std::env;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::Context;
use gage_connector::ending;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface};
use windows_registry::CURRENT_USER;

use super::stop;
use crate::service;

/// What users of the system call the place of the icon.
pub const PLACE: &str = "system tray";

/// What Windows shows it as.
const NAME: &str = "Gage";

/// Where Windows keeps what starts when this user logs on.
const STARTUP: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// A process that is made with this has no console window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Whether the tray starts at logon.
pub fn is_installed() -> bool {
    shortcut().is_ok_and(|path| path.exists())
}

/// Add the tray to the Start menu and to what starts at logon. It is not
/// shown, and one that is shown is ended.
pub fn install() -> anyhow::Result<()> {
    let (host, arguments) = command()?;
    let line = format!("{} {arguments}", service::quote(&host));
    CURRENT_USER
        .create(STARTUP)
        .and_then(|key| key.set_string(NAME, &line))
        .context("having the tray start at logon")?;
    add_shortcut(&host, &arguments)?;
    stop()
}

/// Show the tray, apart from this process and with no console.
pub fn start() -> anyhow::Result<()> {
    let program = env::current_exe().context("finding this program")?;
    let mut command = Command::new(program);
    for (name, value) in service::variables() {
        command.args(["--set", &format!("{name}={value}")]);
    }
    command
        .args(super::SHOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("starting the tray")?;
    Ok(())
}

pub fn ask_to_end(pid: u32) -> io::Result<()> {
    ending::ask(pid).map(|_| ())
}

/// End the tray and remove it from the desktop. Returns whether it was
/// there.
pub fn uninstall() -> anyhow::Result<bool> {
    let was_installed = is_installed();
    stop()?;
    if let Ok(key) = CURRENT_USER.options().write().open(STARTUP) {
        // One that is not there is as good as removed.
        drop(key.remove_value(NAME));
    }
    let shortcut = shortcut()?;
    match fs::remove_file(&shortcut) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("removing {}", shortcut.display()));
        }
        _ => {}
    }
    Ok(was_installed)
}

/// The console host, and what it is given to run the tray of this program
/// with no window.
fn command() -> anyhow::Result<(String, String)> {
    let program = env::current_exe().context("finding this program")?;
    let program = program
        .to_str()
        .with_context(|| format!("{} is not UTF-8", program.display()))?;
    let host = service::console_host()?;
    let host = host
        .to_str()
        .with_context(|| format!("{} is not UTF-8", host.display()))?;
    let mut arguments = vec!["--headless".to_string(), program.to_string()];
    for (name, value) in service::variables() {
        arguments.extend(["--set".to_string(), format!("{name}={value}")]);
    }
    arguments.extend(super::SHOW.map(str::to_string));
    Ok((host.to_string(), service::command_line(&arguments)))
}

fn shortcut() -> anyhow::Result<PathBuf> {
    let data = env::var_os("APPDATA").context("APPDATA is not set")?;
    let menu = PathBuf::from(data).join(r"Microsoft\Windows\Start Menu\Programs");
    Ok(menu.join(format!("{NAME}.lnk")))
}

fn add_shortcut(host: &str, arguments: &str) -> anyhow::Result<()> {
    let path = shortcut()?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let icon = env::current_exe().context("finding this program")?;
    // SAFETY: the strings are valid for the length of each call. This thread
    // keeps COM until it ends.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED);
        if initialized != RPC_E_CHANGED_MODE {
            initialized.ok().context("starting COM")?;
        }
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .context("making a shortcut")?;
        link.SetPath(&HSTRING::from(host))
            .context("making a shortcut")?;
        link.SetArguments(&HSTRING::from(arguments))
            .context("making a shortcut")?;
        // The icon of this program, and not that of the console host.
        link.SetIconLocation(&HSTRING::from(icon.as_path()), 0)
            .context("making a shortcut")?;
        link.SetDescription(&HSTRING::from("Search your coding agent sessions"))
            .context("making a shortcut")?;
        link.cast::<IPersistFile>()
            .context("making a shortcut")?
            .Save(&HSTRING::from(path.as_path()), true)
            .with_context(|| format!("writing {}", path.display()))
    }
}
