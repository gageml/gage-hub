//! The desktops of Linux. The icon is shown over D-Bus by a thread of its
//! own, so this has no event loop of a desktop.

use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};

use anyhow::{Context, bail};
use tray_icon::{Icon, NativeIcon, TrayIconBuilder};

use super::{
    Answer, CANCEL_LABEL, LOOK, Next, QUIT_LABEL, QUIT_TEXT, QUIT_TITLE, STOP_LABEL, Tray,
};
use crate::program;

pub const ICON: &[u8] = include_bytes!("../../../assets/gage.png");

pub fn with_icon(builder: TrayIconBuilder, icon: Icon) -> TrayIconBuilder {
    let builder = builder.with_title("Gage");
    if is_icon_installed() {
        builder.with_native_icon(NativeIcon::from_name(SYMBOLIC))
    } else {
        builder.with_icon(icon)
    }
}

/// The icon by its name in the icon theme, which a desktop gives the color
/// of its other icons.
const SYMBOLIC: &str = "gage-symbolic";

/// Whether setup put the icon where a desktop looks for it. A desktop shows
/// nothing for a name that it does not find.
fn is_icon_installed() -> bool {
    let data = match env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir,
        _ => match env::home_dir() {
            Some(home) => home.join(".local/share"),
            None => return false,
        },
    };
    data.join(format!("icons/hicolor/symbolic/apps/{SYMBOLIC}.svg"))
        .is_file()
}

/// Whether the desktop has a system tray. Every desktop that shows icons of
/// the StatusNotifierItem kind says so at the same address, so there is no
/// need to know which desktop it is.
pub fn has_tray() -> bool {
    let asked: anyhow::Result<bool> = pollster::block_on(async {
        let connection = zbus::Connection::session().await?;
        let watcher = zbus::Proxy::new(
            &connection,
            "org.kde.StatusNotifierWatcher",
            "/StatusNotifierWatcher",
            "org.kde.StatusNotifierWatcher",
        )
        .await?;
        Ok(watcher
            .get_property("IsStatusNotifierHostRegistered")
            .await?)
    });
    asked.unwrap_or(false)
}

/// Show the tray until it ends.
pub fn run() -> anyhow::Result<()> {
    let (send, chosen) = mpsc::channel();
    let mut tray = Tray::show(move |id| {
        // Fails only when the tray ends.
        drop(send.send(id));
    })?;
    loop {
        match chosen.recv_timeout(LOOK) {
            Ok(id) => {
                if tray.choose(&id) == Next::End {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("the menu ended"),
        }
        tray.tick()?;
    }
}

pub fn open_url(url: &str) -> anyhow::Result<()> {
    let status = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("running xdg-open")?;
    if !status.success() {
        bail!("the browser did not open");
    }
    Ok(())
}

/// Ask whether to quit, with the program for dialogs that the desktop has.
/// A desktop with none cannot ask, and the icon is then removed with Gage
/// left running, which stops nothing that the user did not ask to stop.
pub fn ask_to_quit() -> Answer {
    if program::find("zenity").is_some() {
        return with_zenity();
    }
    if program::find("kdialog").is_some() {
        return with_kdialog();
    }
    Answer::KeepGage
}

/// zenity puts its own OK button last and Cancel before it, which would
/// have Cancel in the middle. So its own buttons are left out, and the
/// three are extra buttons, which it shows in the order given: Cancel is
/// last, at the far right. It prints the text of the one that was chosen.
/// A dialog that is closed prints none, and is a Cancel.
fn with_zenity() -> Answer {
    let asked = Command::new("zenity")
        .args(["--question", "--switch"])
        .args(["--title", QUIT_TITLE, "--text", QUIT_TEXT])
        .args(["--extra-button", STOP_LABEL])
        .args(["--extra-button", QUIT_LABEL])
        .args(["--extra-button", CANCEL_LABEL])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let chosen = asked.map(|asked| String::from_utf8_lossy(&asked.stdout).trim().to_string());
    answer_of(chosen.as_deref().unwrap_or_default())
}

/// What the button with the text `chosen` answers.
fn answer_of(chosen: &str) -> Answer {
    match chosen {
        QUIT_LABEL => Answer::KeepGage,
        STOP_LABEL => Answer::StopGage,
        _ => Answer::Cancel,
    }
}

/// kdialog ends with 0 for yes, 1 for no, and 2 for cancel.
fn with_kdialog() -> Answer {
    let asked = Command::new("kdialog")
        .args(["--title", QUIT_TITLE, "--yesnocancel", QUIT_TEXT])
        .args(["--yes-label", QUIT_LABEL, "--no-label", STOP_LABEL])
        .args(["--cancel-label", CANCEL_LABEL])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match asked.ok().and_then(|status| status.code()) {
        Some(0) => Answer::KeepGage,
        Some(1) => Answer::StopGage,
        _ => Answer::Cancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_that_is_closed_is_a_cancel() {
        assert_eq!(answer_of("Quit"), Answer::KeepGage);
        assert_eq!(answer_of("Stop Gage and Quit"), Answer::StopGage);
        assert_eq!(answer_of("Cancel"), Answer::Cancel);
        assert_eq!(answer_of(""), Answer::Cancel);
    }
}
