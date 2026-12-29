//! macOS, where the icon is in the menu bar.

use std::process::Command;

use anyhow::{Context, bail};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::{Icon, TrayIconBuilder};

use super::event_loop;
use super::{Answer, CANCEL_LABEL, QUIT_LABEL, QUIT_TEXT, QUIT_TITLE, STOP_LABEL};

/// The letter alone
pub const ICON: &[u8] = include_bytes!("../../../assets/gage-menu-bar.png");

/// macOS draws the icon dark or light, as the menu bar needs. A title would
/// be text beside it.
pub fn with_icon(builder: TrayIconBuilder, icon: Icon) -> TrayIconBuilder {
    builder.with_icon_templated(icon)
}

/// There is always a menu bar.
pub fn has_tray() -> bool {
    true
}

/// Show the tray until it ends, which ends the process.
pub fn run() -> anyhow::Result<()> {
    let mut events = event_loop::new();
    // Neither an icon in the Dock nor a menu of its own
    events.set_activation_policy(ActivationPolicy::Accessory);
    event_loop::run(events)
}

pub fn open_url(url: &str) -> anyhow::Result<()> {
    let status = Command::new("open")
        .arg(url)
        .status()
        .context("running open")?;
    if !status.success() {
        bail!("the browser did not open");
    }
    Ok(())
}

/// Ask whether to quit. macOS places the buttons by what each is for.
pub fn ask_to_quit() -> Answer {
    let buttons = MessageButtons::YesNoCancelCustom(
        QUIT_LABEL.to_string(),
        STOP_LABEL.to_string(),
        CANCEL_LABEL.to_string(),
    );
    let answer = MessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(QUIT_TITLE)
        .set_description(QUIT_TEXT)
        .set_buttons(buttons)
        .show();
    match answer {
        MessageDialogResult::Yes => Answer::KeepGage,
        MessageDialogResult::No => Answer::StopGage,
        MessageDialogResult::Custom(label) if label == QUIT_LABEL => Answer::KeepGage,
        MessageDialogResult::Custom(label) if label == STOP_LABEL => Answer::StopGage,
        _ => Answer::Cancel,
    }
}
