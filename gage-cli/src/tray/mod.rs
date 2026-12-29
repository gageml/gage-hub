//! The tray: an icon in the system tray, or in the menu bar of macOS,
//! that says how Gage stands, with a menu to stop and start it.
//!
//! It is this program run as `gage tray`, apart from the hub and the
//! connector. Whether it is shown says nothing of whether Gage runs: Gage
//! runs in the background with no icon, and the icon stays when Gage is
//! stopped.
//!
//! The menu has no windows. What it knows is in its lines, and the one
//! question that it asks, on Quit, is a dialog of the system.

#[cfg(any(target_os = "macos", windows))]
mod event_loop;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::io;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Context;
use gage_connector::state::Activity;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

use crate::checks::Level;
use crate::cmd_connector;
use crate::cmd_hub;
use crate::cmd_init::{self, Place};
use crate::service;
use crate::tray_app;

pub use system::has_tray;

/// How often it is looked how Gage stands.
pub const LOOK: Duration = Duration::from_secs(1);

/// How often what takes longer to find out is looked at: whether the
/// service runs, and which hub this computer uses.
const SLOW_LOOK: Duration = Duration::from_secs(5);

/// Where the user is sent for help.
const HELP: &str = "https://gage.io/docs";

/// Whether the tray goes on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    GoOn,
    End,
}

/// What the menu shows.
#[derive(Debug, Clone, PartialEq)]
struct View {
    /// How Gage stands, in a few words. It is also what the icon says when
    /// the pointer is on it.
    status: String,
    /// Which hub this computer uses.
    hub: Option<String>,
    /// How the copying stands.
    copying: Option<String>,
    is_running: bool,
}

impl View {
    /// Whether the menu of `other` has the same items, so that only their
    /// text is to be changed.
    fn has_items_of(&self, other: &Self) -> bool {
        self.hub.is_some() == other.hub.is_some()
            && self.copying.is_some() == other.copying.is_some()
            && self.is_running == other.is_running
    }
}

/// What is known of Gage that takes a while to find out, and when it was.
struct Slow {
    at: Instant,
    place: Option<Place>,
    hub: Option<String>,
    is_running: bool,
}

/// Find out what takes a while.
fn look_slowly() -> Slow {
    let place = cmd_init::role().ok().flatten();
    let is_running = match place {
        Some(Place::Here) => cmd_hub::is_service_running(),
        Some(Place::Elsewhere) => gage_connector::run::is_running().unwrap_or(false),
        None => false,
    };
    let hub = place.and_then(|place| {
        let hub = cmd_init::hub_name(place)?;
        Some(match place {
            Place::Here => format!("Running as hub {hub}"),
            Place::Elsewhere => format!("Connected to hub {hub}"),
        })
    });
    Slow {
        at: Instant::now(),
        place,
        hub,
        is_running,
    }
}

/// What a command of the menu is doing, or what went wrong with the last
/// one. It is the first line of the menu for as long as it is there.
static SAID: Mutex<Option<String>> = Mutex::new(None);

fn say(text: Option<String>) {
    if let Ok(mut said) = SAID.lock() {
        *said = text;
    }
}

/// What the menu shows of `slow` and of what the connector last said.
fn view(slow: &Slow, activity: Option<&Activity>) -> View {
    let said = SAID.lock().ok().and_then(|said| said.clone());
    // What a connector that does not run last said is not how it stands.
    let copying = activity
        .filter(|_| slow.is_running)
        .map(|activity| cmd_connector::copying(&activity.phase));
    let status = match (&said, slow.place, slow.is_running, &copying) {
        (Some(said), ..) => said.clone(),
        (None, None, ..) => "Gage is not set up".to_string(),
        (None, _, false, _) => "Gage is stopped".to_string(),
        (None, _, true, Some((_, Level::Problem))) => "Gage has a problem".to_string(),
        (None, _, true, _) => "Gage is running without issues".to_string(),
    };
    View {
        status,
        hub: slow.hub.clone(),
        copying: copying.map(|(text, _)| text),
        is_running: slow.is_running,
    }
}

/// The icon with its menu, as it is shown.
pub struct Tray {
    icon: TrayIcon,
    items: Items,
    shown: View,
    slow: Slow,
}

impl Tray {
    /// Show the icon. On macOS this has to be on the main thread, once its
    /// event loop runs.
    ///
    /// `send` is given the id of each item that the user chooses, on some
    /// thread. The event loop then calls `choose` with it.
    pub fn show(send: impl Fn(String) + Send + Sync + 'static) -> anyhow::Result<Self> {
        let send: Arc<dyn Fn(String) + Send + Sync> = Arc::new(send);
        // What a command decides later goes the same way.
        drop(SEND.set(Arc::clone(&send)));
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| send(event.id.0))));
        let slow = look_slowly();
        let shown = view(&slow, Activity::load().ok().flatten().as_ref());
        let items = Items::new(&shown)?;
        let builder = TrayIconBuilder::new()
            .with_id("gage")
            .with_tooltip(&shown.status)
            .with_menu(Box::new(items.menu.clone()));
        let icon = system::with_icon(builder, icon()?)
            .build()
            .context("showing the icon")?;
        Ok(Self {
            icon,
            items,
            shown,
            slow,
        })
    }

    /// Show what has changed. The event loop calls this every `LOOK`.
    pub fn tick(&mut self) -> anyhow::Result<()> {
        if self.slow.at.elapsed() >= SLOW_LOOK || is_stale() {
            self.slow = look_slowly();
        }
        let now = view(&self.slow, Activity::load().ok().flatten().as_ref());
        if now == self.shown {
            return Ok(());
        }
        if now.has_items_of(&self.shown) {
            self.items.set(&now);
        } else {
            self.items = Items::new(&now)?;
            self.icon.set_menu(Some(Box::new(self.items.menu.clone())));
        }
        self.icon
            .set_tooltip(Some(&now.status))
            .context("changing the icon")?;
        self.shown = now;
        Ok(())
    }

    /// Do what the item with this id is for.
    pub fn choose(&self, id: &str) -> Next {
        let (place, is_running) = (self.slow.place, self.slow.is_running);
        match id {
            END => return Next::End,
            HELP_ITEM => {
                if let Err(e) = system::open_url(HELP) {
                    say(Some(format!("Help did not open: {e:#}")));
                }
            }
            // A command takes a while, and the icon must go on.
            MAIN | RESTART | QUIT => {
                let id = id.to_string();
                thread::spawn(move || run(&id, place, is_running));
            }
            _ => {}
        }
        Next::GoOn
    }
}

/// What the event loop is given for the tray to end.
pub const END: &str = "end";

const MAIN: &str = "main";
const RESTART: &str = "restart";
const HELP_ITEM: &str = "help";
const QUIT: &str = "quit";

/// How the event loop is given an id from a thread of a command.
static SEND: OnceLock<Arc<dyn Fn(String) + Send + Sync>> = OnceLock::new();

/// Whether a command changed how Gage stands since it was last looked at.
static STALE: Mutex<bool> = Mutex::new(false);

fn is_stale() -> bool {
    STALE
        .lock()
        .is_ok_and(|mut stale| std::mem::take(&mut *stale))
}

/// Do what the item with this id is for, and say what it is doing in the
/// menu while it does.
fn run(id: &str, place: Option<Place>, is_running: bool) {
    let done = match id {
        MAIN if is_running => during("Stopping Gage", || stop(place)),
        MAIN => during("Starting Gage", || start(place)),
        RESTART => during("Restarting Gage", || start(place)),
        QUIT => quit(place, is_running),
        _ => Ok(()),
    };
    // The menu has no window for what went wrong, so it is the first line.
    say(done.err().map(|e| format!("{e:#}")));
    if let Ok(mut stale) = STALE.lock() {
        *stale = true;
    }
}

/// Run `command`, with `doing` as the first line of the menu meanwhile.
fn during(doing: &str, command: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    say(Some(format!("{doing}…")));
    command()
}

/// Stop what keeps Gage running here.
fn stop(place: Option<Place>) -> anyhow::Result<()> {
    match place {
        Some(Place::Here) => service::HUB.stop(),
        Some(Place::Elsewhere) => service::CONNECTOR.stop(),
        None => Ok(()),
    }
}

/// Start what keeps Gage running here, in place of what runs.
fn start(place: Option<Place>) -> anyhow::Result<()> {
    match place {
        Some(Place::Here) => cmd_hub::start_as_service(),
        Some(Place::Elsewhere) => cmd_connector::start_as_service(),
        None => anyhow::bail!("Gage is not set up. Run 'gage init' in a terminal"),
    }
}

/// What the user answers when asked whether to quit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    /// Remove the icon, and leave Gage running.
    KeepGage,
    /// Stop Gage, and remove the icon.
    StopGage,
    Cancel,
}

/// What the dialog asks, and what its buttons say.
pub const QUIT_TITLE: &str = "Quit Gage?";
pub const QUIT_TEXT: &str = "Gage is running in the background and copying your sessions.";
pub const QUIT_LABEL: &str = "Quit";
pub const STOP_LABEL: &str = "Stop Gage and Quit";
pub const CANCEL_LABEL: &str = "Cancel";

/// Remove the icon, once the user said what is to become of Gage. Gage
/// that is stopped leaves nothing to ask.
fn quit(place: Option<Place>, is_running: bool) -> anyhow::Result<()> {
    let answer = if is_running {
        system::ask_to_quit()
    } else {
        Answer::KeepGage
    };
    match answer {
        Answer::Cancel => return Ok(()),
        Answer::StopGage => during("Stopping Gage", || stop(place))?,
        Answer::KeepGage => {}
    }
    if let Some(send) = SEND.get() {
        send(END.to_string());
    }
    Ok(())
}

fn icon() -> anyhow::Result<Icon> {
    let mut reader = png::Decoder::new(io::Cursor::new(system::ICON))
        .read_info()
        .context("reading the icon")?;
    let size = reader
        .output_buffer_size()
        .context("the icon is too large")?;
    let mut pixels = vec![0; size];
    let info = reader.next_frame(&mut pixels).context("reading the icon")?;
    pixels.truncate(info.buffer_size());
    Icon::from_rgba(pixels, info.width, info.height).context("making the icon")
}

struct Items {
    menu: Menu,
    status: MenuItem,
    hub: Option<MenuItem>,
    copying: Option<MenuItem>,
}

/// What the item that stops or starts Gage says.
fn main_label(is_running: bool) -> &'static str {
    if is_running {
        "Stop Gage"
    } else {
        "Start Gage"
    }
}

impl Items {
    fn new(view: &View) -> anyhow::Result<Self> {
        let making = "making the menu";
        // What says how Gage stands is read, and not chosen.
        let said = |text: &str| MenuItem::new(text, false, None);
        let status = said(&view.status);
        let hub = view.hub.as_deref().map(said);
        let copying = view.copying.as_deref().map(said);
        let menu = Menu::new();
        menu.append(&status).context(making)?;
        for line in [&hub, &copying].into_iter().flatten() {
            menu.append(line).context(making)?;
        }
        menu.append(&PredefinedMenuItem::separator())
            .context(making)?;
        let main = MenuItem::with_id(MAIN, main_label(view.is_running), true, None);
        menu.append(&main).context(making)?;
        if view.is_running {
            let restart = MenuItem::with_id(RESTART, "Restart Gage", true, None);
            menu.append(&restart).context(making)?;
        }
        menu.append_items(&[
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(HELP_ITEM, "Help", true, None),
            &MenuItem::with_id(QUIT, "Quit", true, None),
        ])
        .context(making)?;
        Ok(Self {
            menu,
            status,
            hub,
            copying,
        })
    }

    fn set(&self, view: &View) {
        self.status.set_text(&view.status);
        if let (Some(item), Some(hub)) = (&self.hub, &view.hub) {
            item.set_text(hub);
        }
        if let (Some(item), Some(copying)) = (&self.copying, &view.copying) {
            item.set_text(copying);
        }
    }
}

/// Show the tray until the user quits it. A second one ends at once, since
/// the first is shown.
pub fn run_tray() -> anyhow::Result<()> {
    let Some(_lock) = tray_app::lock().context("looking for another tray")? else {
        return Ok(());
    };
    system::run()
}

#[cfg(test)]
mod tests {
    use gage_connector::state::Phase;

    use super::*;

    fn slow(place: Option<Place>, is_running: bool) -> Slow {
        Slow {
            at: Instant::now(),
            place,
            hub: place.map(|_| "Connected to hub d70a4108da".to_string()),
            is_running,
        }
    }

    fn said(phase: Phase) -> Activity {
        let mut activity = Activity::new("0.6.0", "http://h", "ada@box", false);
        activity.phase = phase;
        activity
    }

    #[test]
    fn the_menu_says_how_gage_stands() {
        let up = said(Phase::UpToDate {
            total: 3,
            failed: 0,
        });
        let running = view(&slow(Some(Place::Elsewhere), true), Some(&up));
        assert_eq!(running.status, "Gage is running without issues");
        assert_eq!(running.copying.as_deref(), Some("Up to date (3 sessions)"));
        assert!(running.hub.is_some());

        // What a connector that does not run last said is not shown.
        let stopped = view(&slow(Some(Place::Elsewhere), false), Some(&up));
        assert_eq!(stopped.status, "Gage is stopped");
        assert_eq!(stopped.copying, None);

        let offline = view(&slow(Some(Place::Here), true), Some(&said(Phase::Offline)));
        assert_eq!(offline.status, "Gage has a problem");
        assert_eq!(view(&slow(None, false), None).status, "Gage is not set up");
    }

    #[test]
    fn the_menu_is_made_again_only_when_its_items_differ() {
        let up = said(Phase::UpToDate {
            total: 3,
            failed: 0,
        });
        let running = view(&slow(Some(Place::Elsewhere), true), Some(&up));
        let copying = said(Phase::Copying { done: 1, total: 3 });
        let also_running = view(&slow(Some(Place::Elsewhere), true), Some(&copying));
        assert!(running.has_items_of(&also_running));
        let stopped = view(&slow(Some(Place::Elsewhere), false), Some(&up));
        assert!(!running.has_items_of(&stopped));
        assert_eq!(main_label(true), "Stop Gage");
        assert_eq!(main_label(false), "Start Gage");
    }
}
