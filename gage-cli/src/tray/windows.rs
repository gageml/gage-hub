//! Windows.

use std::io;
use std::ptr;
use std::thread;

use anyhow::Context;
use gage_connector::ending::Ending;
use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use tray_icon::{Icon, TrayIconBuilder};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_SHOWNORMAL};
use windows_sys::w;

use super::event_loop;
use super::{Answer, CANCEL_LABEL, END, QUIT_LABEL, QUIT_TEXT, QUIT_TITLE, STOP_LABEL};

pub const ICON: &[u8] = include_bytes!("../../../assets/gage.png");

pub fn with_icon(builder: TrayIconBuilder, icon: Icon) -> TrayIconBuilder {
    builder.with_icon(icon)
}

/// Whether there is a taskbar, which has the system tray. There is none for
/// a user who is logged in over SSH alone.
pub fn has_tray() -> bool {
    // SAFETY: the class ends with a zero, and the title may be null
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), ptr::null()) };
    !taskbar.is_null()
}

/// Show the tray until it ends, and with it the process.
pub fn run() -> anyhow::Result<()> {
    let events = event_loop::new();
    let ending = Ending::of_this_process().context("preparing to be ended")?;
    let proxy = events.create_proxy();
    // It ends through the loop, which removes the icon. Otherwise that would
    // stay in sight until the pointer is on it.
    thread::spawn(move || {
        if ending.wait().is_ok() {
            // Fails only when the tray ends.
            drop(proxy.send_event(END.to_string()));
        }
    });
    event_loop::run(events)
}

/// Open `url`, which must be a web address, since Windows would also run a
/// program that is named here.
pub fn open_url(url: &str) -> anyhow::Result<()> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        anyhow::bail!("{url} is not a web address");
    }
    let [verb, url] =
        ["open", url].map(|text| format!("{text}\0").encode_utf16().collect::<Vec<_>>());
    // SAFETY: the strings end with a zero, and the others may be null
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            url.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // It says that it worked with a number above 32.
    if result as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error()).context("opening the browser")
    }
}

/// Ask whether to quit. Windows places the buttons by what each is for.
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
