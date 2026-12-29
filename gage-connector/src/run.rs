//! Copying sessions to a hub for as long as the program runs.
//!
//! A connector sends what the hub lacks, as `gage session push` does, and
//! then goes on: it hears what changes in the sources (see [`crate::watch`])
//! and sends that, and it looks through all of them now and then for what
//! it did not hear of. It says how the copying stands in a file, which
//! `gage connector status` reads (see [`crate::state`]).
//!
//! One connector runs at a time for a Gage home.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;

use crate::client::Client;
use crate::collect::{At, Found, Places, Session, Source, select, sources_named};
use crate::config::{self, Config};
use crate::error::guided;
use crate::push::{Error, Pushed, Site};
use crate::site;
use crate::state::{Activity, Phase};
use crate::watch::{self, Changes};
use crate::wire::Held;

/// How long a change is waited for to be whole. An agent writes a line in
/// more than one step.
const CHANGE_WAIT: Duration = Duration::from_millis(25);

/// Numbers alone are told at most this often.
const LOOK: Duration = Duration::from_secs(1);

/// A connector that was at something and was not heard of for this long is
/// stuck: a request that gets no answer ends before that. A status then
/// says so.
const STUCK: Duration = Duration::from_secs(2 * 60);

/// A connector that has been stuck for this long is given up: the program
/// ends with a failure, so that what keeps it running starts it again. It
/// is longer than [`STUCK`], since ending a program that was only slow
/// loses what it was at.
const GIVE_UP: Duration = Duration::from_secs(5 * 60);

/// How often the connector is looked at for whether it is stuck.
const STUCK_LOOK: Duration = Duration::from_secs(5);

/// Whether the connector is stuck: it is at something, and has not been
/// heard of for `limit` or longer. One that waits for a change is not.
fn is_stuck(is_busy: bool, unheard: Duration, limit: Duration) -> bool {
    is_busy && unheard >= limit
}

/// Whether the copying goes on, as it says each time it gets somewhere.
struct Pulse {
    /// When it last got somewhere.
    at: Mutex<Instant>,
    /// Whether it is at something, and not waiting for a change.
    is_busy: AtomicBool,
    /// Whether it was said to be stuck since the copying last looked.
    was_stuck: AtomicBool,
}

impl Pulse {
    fn new() -> Self {
        Self {
            at: Mutex::new(Instant::now()),
            is_busy: AtomicBool::new(false),
            was_stuck: AtomicBool::new(false),
        }
    }

    /// The copying got somewhere.
    fn beat(&self) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn unheard(&self) -> Duration {
        let at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        at.elapsed()
    }

    /// Say that the copying is at something, or waits for a change.
    fn busy(&self, is_busy: bool) {
        self.beat();
        self.is_busy.store(is_busy, Ordering::Relaxed);
    }
}

/// Look at the copying until the process ends, from a thread of its own,
/// since a copying that is stuck does nothing. One that is stuck is said to
/// be, by `said` for a status and on `screen`. One that stays stuck ends
/// the process with a failure.
fn watch_pulse(pulse: Arc<Pulse>, said: Activity, screen: Arc<dyn Shows>) {
    thread::spawn(move || {
        loop {
            thread::sleep(STUCK_LOOK);
            let is_busy = pulse.is_busy.load(Ordering::Relaxed);
            let unheard = pulse.unheard();
            if is_stuck(is_busy, unheard, GIVE_UP) {
                let minutes = GIVE_UP.as_secs() / 60;
                let reason = format!("the connector did not respond for {minutes} minutes");
                screen.note(&format!("Ending: {reason}"));
                drop(said.save(Phase::Failed { reason }));
                std::process::exit(1);
            }
            if is_stuck(is_busy, unheard, STUCK) && !pulse.was_stuck.swap(true, Ordering::Relaxed) {
                screen.note("The connector is not responding");
                drop(said.save(Phase::NotResponding));
            }
        }
    });
}

/// What a connector that runs in a terminal shows.
pub trait Shows: Send + Sync {
    /// A session was sent. `line` says which, and how much of it.
    fn copied(&self, line: &str);

    /// Something went wrong that does not stop the copying.
    fn note(&self, line: &str);

    /// The hub has all sessions, after some were sent.
    fn caught_up(&self, sessions: usize);
}

/// Copy the sessions of this computer to the hub of `client` until the
/// process ends, with the `token` that the hub issued. It returns only when
/// that cannot go on. `version` is that of this program.
///
/// A session that did not change since `since` is passed over until it
/// does. With none, it is as the config says, which is every session unless
/// it says otherwise. `in_hub` is whether the hub of this computer runs the
/// connector, which a status then says.
pub fn run(
    client: &Client,
    token: &str,
    version: &str,
    since: Option<SystemTime>,
    screen: Arc<dyn Shows>,
    in_hub: bool,
) -> anyhow::Result<()> {
    let Some(_lock) = lock(&lock_path())? else {
        return Err(guided(
            "a connector is already running",
            "Use 'gage connector status' to see how it stands.",
        ));
    };
    let config = Config::load(&config::path())?;
    let sources = sources_named(&config, &[])?;
    let site_name = config.site()?;
    let id = site::id().context("reading the id of this site")?;
    let said = Activity::new(version, client.server(), &site_name, in_hub);
    said.save(Phase::Starting)?;

    // What changes in a source is heard of at once.
    let changes = Arc::new(Changes::default());
    let (changed, heard) = mpsc::channel();
    let directories: Vec<_> = sources.iter().map(Source::watched).collect();
    // A send fails only when this has ended.
    let _watch = watch::start(&directories, &changes, move || {
        let _unheard = changed.send(());
    });

    let interval = config.connect.scan_interval();
    // What looks whether the copying goes on.
    let pulse = Arc::new(Pulse::new());
    watch_pulse(Arc::clone(&pulse), said.clone(), Arc::clone(&screen));
    let beating = Arc::clone(&pulse);
    let site = Site::new(client, token, &site_name)
        .identified(id)
        .ticking(move || beating.beat());
    let mut sender = Sender::new(site, &sources, Arc::clone(&screen));
    sender.changes = Arc::clone(&changes);
    sender.places = Places::new(&config);
    // A choice for this run is in place of the one in the config.
    sender.since = since.or(config.connect.since.map(SystemTime::from));
    sender.often = interval;
    sender.all_often = config.connect.full_scan_interval();
    sender.version = version.to_string();
    sender.report_often = config.connect.report_interval();
    // Whether sessions were sent since the hub last had all of them.
    let is_behind = Arc::new(Mutex::new(false));
    sender.progress = {
        let (screen, is_behind) = (Arc::clone(&screen), Arc::clone(&is_behind));
        let said = said.clone();
        Box::new(move |phase| {
            let mut is_behind = is_behind.lock().expect("no holder panics");
            match &phase {
                Phase::Copying { .. } => *is_behind = true,
                Phase::UpToDate { total, .. } if std::mem::take(&mut *is_behind) => {
                    screen.caught_up(*total);
                }
                _ => {}
            }
            // What cannot be saved is not shown, and the copying goes on.
            drop(said.save(phase));
        })
    };
    let mut is_offline = false;
    loop {
        // A status said that it was stuck, so it is told how it stands now.
        if pulse.was_stuck.swap(false, Ordering::Relaxed) {
            sender.told = None;
        }
        pulse.busy(true);
        let passed = sender.pass(SystemTime::now());
        pulse.busy(false);
        match passed {
            // Sessions may have changed since they were listed.
            Ok(Pass::CutShort) => {
                sender.report();
                continue;
            }
            Ok(Pass::Complete) => {
                is_offline = false;
                sender.report();
            }
            Err(Error::Unavailable(e)) => {
                if !std::mem::replace(&mut is_offline, true) {
                    screen.note(&format!("{e:#}. Trying again"));
                }
                sender.tell(Phase::Offline);
            }
            Err(e) => {
                let reason = e.to_string();
                sender.tell(Phase::Failed { reason });
                sender.report();
                return Err(e.into());
            }
        }
        changes.heard();
        match heard.recv_timeout(interval) {
            // The rest of what is being written comes at once.
            Ok(()) => thread::sleep(CHANGE_WAIT),
            Err(RecvTimeoutError::Timeout) => {}
            // Nothing is watched, so the sources are looked through.
            Err(RecvTimeoutError::Disconnected) => thread::sleep(interval),
        }
    }
}

/// Whether a connector runs for this Gage home.
pub fn is_running() -> anyhow::Result<bool> {
    Ok(lock(&lock_path())?.is_none())
}

fn lock_path() -> PathBuf {
    site::root().join("run").join("lock")
}

/// Take the lock that one connector at a time can have, or `None` when
/// another has it. It is given up when the file is closed, which the end of
/// the process does in any case.
fn lock(path: &Path) -> anyhow::Result<Option<File>> {
    let locking = || format!("locking {}", path.display());
    site::create_private_dir(&site::root()).with_context(locking)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(locking)?;
    }
    let file = File::create(path).with_context(locking)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e).with_context(locking),
    }
}

/// A session's type and id.
type Key = (&'static str, String);

struct Sender<'a> {
    site: Site<'a>,
    sources: &'a [Source],
    /// What the server has, as of `refresh_at` and what was sent since.
    /// Asking for it at each pass would have the server read the
    /// attributes of every session each few seconds.
    held: HashMap<(String, String), Held>,
    /// The time and size of each session that needs nothing until one of
    /// them changes.
    settled: HashMap<Key, (SystemTime, u64)>,
    /// The sessions that failed since what the server has was asked for.
    /// They are passed over until it is asked for again.
    failed: HashSet<Key>,
    /// The last failure logged for each source or session that has not
    /// worked since.
    logged: HashMap<Key, String>,
    screen: Arc<dyn Shows>,
    /// Sessions that did not change since this time are passed over.
    since: Option<SystemTime>,
    /// Sessions that ran in a directory that is not one of these are passed
    /// over.
    places: Places,
    /// Is told how the copying stands, when that changes.
    progress: Box<dyn Fn(Phase) + 'a>,
    /// What was told last, and when.
    told: Option<(Phase, Instant)>,
    /// When to ask for what the server has.
    refresh_at: Option<Instant>,
    /// What changed in the sources that are watched.
    changes: Arc<Changes>,
    /// The sessions of each source, as they were when it was last looked
    /// through and with what was found since, by the URL of the source.
    known: HashMap<String, Known>,
    /// When all sources are to be looked through again.
    look_at: Instant,
    /// How often a source is looked through when a change to it can go
    /// unheard.
    often: Duration,
    /// How often all sources are looked through, also those that are
    /// watched.
    all_often: Duration,
    /// The sources with a session that has more to send once it is
    /// finished, which can be with no change to it.
    unfinished: HashSet<String>,
    /// Whether the number of sessions can be another since this was last
    /// set to `false`.
    is_recounted: bool,
    /// The version of this program, which the hub is told.
    version: String,
    /// How often the hub is told how the copying stands.
    report_often: Duration,
    /// What the hub was last told, and when.
    reported: Option<(Phase, Instant)>,
}

/// The ids of the sessions of a source.
#[derive(Default)]
struct Known {
    /// When the source was last looked through.
    at: Option<Instant>,
    all: HashSet<String>,
    /// Those that are to be copied.
    chosen: HashSet<String>,
}

/// How a pass over the sessions ended.
#[derive(Debug, PartialEq)]
enum Pass {
    Complete,
    /// It took long, and sessions may have changed since they were listed.
    CutShort,
}

impl<'a> Sender<'a> {
    fn new(site: Site<'a>, sources: &'a [Source], screen: Arc<dyn Shows>) -> Self {
        Self {
            site,
            sources,
            held: HashMap::new(),
            settled: HashMap::new(),
            failed: HashSet::new(),
            logged: HashMap::new(),
            screen,
            since: None,
            places: Places::default(),
            progress: Box::new(|_| {}),
            told: None,
            refresh_at: Some(Instant::now()),
            changes: Arc::default(),
            known: HashMap::new(),
            look_at: Instant::now(),
            often: Duration::ZERO,
            all_often: Duration::from_secs(config::FULL_SCAN_INTERVAL),
            unfinished: HashSet::new(),
            is_recounted: false,
            version: String::new(),
            report_often: Duration::from_secs(config::REPORT_INTERVAL),
            reported: None,
        }
    }

    /// Tell the hub how the copying stands, when it was not told for a
    /// while or the copying is at something else than it was told. Numbers
    /// alone are no reason. A hub that is not told now is told later, so
    /// what fails here is passed over.
    fn report(&mut self) {
        let Some((phase, _)) = &self.told else {
            return;
        };
        let is_due = match &self.reported {
            Some((last, at)) => {
                at.elapsed() >= self.report_often
                    || std::mem::discriminant(last) != std::mem::discriminant(phase)
            }
            None => true,
        };
        if is_due {
            drop(self.site.report(&self.version, phase));
            self.reported = Some((phase.clone(), Instant::now()));
        }
    }

    /// Send what changed since the last pass, the latest modified first.
    /// What fails for one session is logged. An error is one that stops
    /// all of them.
    fn pass(&mut self, now: SystemTime) -> Result<Pass, Error> {
        if self.refresh_at.is_some_and(|at| at <= Instant::now()) {
            self.refresh()?;
        }
        let started = Instant::now();
        let (changed, total) = self.changed(now);
        // What changed is taken now. Unless this comes to its end, some of
        // it is not sent, and the next pass finds it by looking at all.
        let look_at = std::mem::replace(&mut self.look_at, started);
        let count = changed.len();
        for (i, found) in changed.into_iter().enumerate() {
            // One that failed was passed over, and is not done.
            let left = count - i + self.failed.len();
            let done = total.saturating_sub(left);
            self.tell(Phase::Copying { done, total });
            (self.site.tick)();
            // A first pass can send for hours. Listing the sessions again
            // lets one that is in use go ahead of old ones.
            if started.elapsed() > MAX_PASS {
                return Ok(Pass::CutShort);
            }
            self.push(&found)?;
        }
        self.tell(Phase::UpToDate {
            total,
            failed: self.failed.len(),
        });
        self.look_at = look_at;
        Ok(Pass::Complete)
    }

    /// Tell how the copying stands, when it is not as before. Numbers alone
    /// are told at most once a second, since a pass can send many sessions.
    fn tell(&mut self, phase: Phase) {
        if let Some((last, at)) = &self.told {
            let is_count = matches!(
                (last, &phase),
                (Phase::Copying { .. }, Phase::Copying { .. })
            );
            if *last == phase || (is_count && at.elapsed() < LOOK) {
                return;
            }
        }
        (self.progress)(phase.clone());
        self.told = Some((phase, Instant::now()));
    }

    fn refresh(&mut self) -> Result<(), Error> {
        self.held = self
            .site
            .held()?
            .into_iter()
            .map(|h| ((h.attrs.session_type.clone(), h.id.clone()), h))
            .collect();
        self.settled.clear();
        self.failed.clear();
        self.refresh_at = None;
        self.look_at = Instant::now();
        Ok(())
    }

    /// The sessions of `source` to look at: those that one of `paths` is
    /// of, or all when `is_all`, when it is not known what changed, or when
    /// a change can go unheard and it was not looked through for a while.
    fn look(
        &mut self,
        source: &Source,
        is_all: bool,
        paths: &HashSet<PathBuf>,
    ) -> anyhow::Result<Vec<Session>> {
        let url = source.url();
        let watched = source.watched();
        let is_heard = self.changes.is_watched(&watched) && !self.unfinished.contains(&url);
        let known = self.known.entry(url.clone()).or_default();
        let is_due = known.at.is_none_or(|at| at.elapsed() >= self.often);
        if !is_all
            && (is_heard || !is_due)
            && let Some(sessions) = sessions_at(source, paths, &watched)?
        {
            for session in &sessions {
                self.is_recounted |= known.all.insert(session.id.clone());
            }
            return Ok(sessions);
        }
        let at = Instant::now();
        let sessions = source.sessions()?;
        self.is_recounted |= is_all || known.all.len() != sessions.len();
        *known = Known {
            at: Some(at),
            all: sessions.iter().map(|session| session.id.clone()).collect(),
            chosen: HashSet::new(),
        };
        self.unfinished.remove(&url);
        Ok(sessions)
    }

    /// The sessions that may have something to send, and how many there are
    /// with those that do not.
    fn changed(&mut self, now: SystemTime) -> (Vec<Found<'a>>, usize) {
        let taken = self.changes.take();
        let is_all = taken.is_unknown || self.look_at <= Instant::now();
        if is_all {
            self.look_at = Instant::now() + self.all_often;
        }
        let mut found = Vec::new();
        for source in self.sources {
            let key = (source.collector.session_type(), source.url());
            match self.look(source, is_all, &taken.paths) {
                Ok(sessions) => {
                    self.logged.remove(&key);
                    found.extend(
                        sessions
                            .into_iter()
                            .map(|session| Found { source, session }),
                    );
                }
                Err(e) => {
                    self.log_failure(key, &format!("{}: {e:#}", source.name));
                    // What changed there is not known any more.
                    self.unfinished.insert(source.url());
                }
            }
        }
        let mut found = select(found, now, None, None);
        if let Some(since) = self.since {
            found.retain(|found| found.session.modified >= since);
        }
        found.retain(|found| self.places.has(found.source, &found.session));
        for found in &found {
            let known = self.known.entry(found.source.url()).or_default();
            known.chosen.insert(found.session.id.clone());
        }
        let total = self.known.values().map(|known| known.chosen.len()).sum();
        found.retain(|found| {
            let key = key(found);
            let stamp = (found.session.modified, found.session.size);
            !self.failed.contains(&key) && self.settled.get(&key) != Some(&stamp)
        });
        // One that keeps failing must not hold up the others.
        found.sort_by_key(|found| {
            let has_failed = self.logged.contains_key(&key(found));
            (has_failed, Reverse(found.session.modified))
        });
        (found, total)
    }

    fn push(&mut self, found: &Found) -> Result<(), Error> {
        let Found { source, session } = found;
        let key = key(found);
        let held_key = (key.0.to_string(), key.1.clone());
        let mut held = self.held.remove(&held_key);
        let result = self.site.push(source, session, &mut held);
        if let Some(held) = held {
            self.held.insert(held_key, held);
        }
        let name = format!("{}  {}", source.name, session.id);
        let pushed = match result {
            Ok(pushed) => pushed,
            Err(e @ Error::NotLoggedIn(_)) => return Err(e),
            Err(Error::Session(e)) => {
                self.log_failure(key.clone(), &format!("{name}  failed: {e:#}"));
                self.failed.insert(key);
                // What the server has may not be what is kept here, as when
                // the user deleted it.
                self.refresh_at
                    .get_or_insert_with(|| Instant::now() + RETRY_AFTER);
                return Ok(());
            }
            Err(Error::Unavailable(e)) => {
                self.logged.insert(key, format!("{e:#}"));
                self.refresh_at = Some(Instant::now());
                return Err(Error::Unavailable(e));
            }
        };
        self.logged.remove(&key);
        let is_waiting = matches!(pushed, Pushed::Waiting(_));
        match pushed {
            Pushed::Sent(sent) | Pushed::Waiting(sent) if sent.bytes > 0 => {
                let line = format!("{name}  sent {sent}");
                self.screen.copied(&line);
            }
            _ => {}
        }
        if is_waiting {
            self.unfinished.insert(source.url());
        } else {
            self.settled.insert(key, (session.modified, session.size));
        }
        Ok(())
    }

    /// Log a failure unless it is the one logged last for `key`.
    fn log_failure(&mut self, key: Key, message: &str) {
        if self.logged.get(&key).is_none_or(|last| last != message) {
            self.screen.note(message);
            self.logged.insert(key, message.to_string());
        }
    }
}

/// The sessions of `source` that those of `paths` in `watched` are of, or
/// `None` when one of them does not tell.
fn sessions_at(
    source: &Source,
    paths: &HashSet<PathBuf>,
    watched: &Path,
) -> anyhow::Result<Option<Vec<Session>>> {
    let mut sessions = HashMap::new();
    for path in paths.iter().filter(|path| path.starts_with(watched)) {
        match source.session_at(path)? {
            At::One(session) => {
                sessions.insert(session.id.clone(), session);
            }
            At::Nothing => {}
            At::Unknown => return Ok(None),
        }
    }
    Ok(Some(sessions.into_values().collect()))
}

fn key(found: &Found) -> Key {
    let session_type = found.source.collector.session_type();
    (session_type, found.session.id.clone())
}

/// How long a pass goes on before the sessions are listed again.
const MAX_PASS: Duration = Duration::from_secs(30);

/// How long a session that failed is left before it is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::collect;
    use crate::fake_server::{FakeServer, TOKEN};

    /// A screen that keeps which sessions were copied, and shows nothing.
    #[derive(Default)]
    struct Seen(Mutex<BTreeMap<String, HashSet<String>>>);

    impl Seen {
        /// How many sessions were copied, by the name of their source.
        fn copied(&self) -> Vec<(String, usize)> {
            let copied = self.0.lock().unwrap();
            let counts = copied.iter().map(|(name, ids)| (name.clone(), ids.len()));
            counts.collect()
        }
    }

    impl Shows for Seen {
        fn copied(&self, line: &str) {
            // A line is the name of the source, the id, and what was sent.
            let mut words = line.split_whitespace();
            let (source, id) = (words.next().unwrap(), words.next().unwrap());
            let mut copied = self.0.lock().unwrap();
            copied
                .entry(source.to_string())
                .or_default()
                .insert(id.to_string());
        }

        fn note(&self, _line: &str) {}

        fn caught_up(&self, _sessions: usize) {}
    }

    fn quiet() -> Arc<dyn Shows> {
        Arc::new(Seen::default())
    }

    fn claude(count: usize) -> Vec<(String, usize)> {
        vec![("claude".to_string(), count)]
    }

    const FIRST: &str = "11111111-a777-460d-8250-d9bf35a538e1";
    const SECOND: &str = "22222222-a777-460d-8250-d9bf35a538e1";

    /// A Claude source with nothing in it.
    fn source(root: &Path) -> Vec<Source> {
        fs::create_dir_all(root.join("projects/p")).unwrap();
        vec![Source {
            name: "claude".to_string(),
            collector: collect::known(&Config::default()).0.remove(0).collector,
            root: root.to_path_buf(),
        }]
    }

    fn file(root: &Path, id: &str) -> PathBuf {
        root.join(format!("projects/p/{id}.jsonl"))
    }

    fn pass(sender: &mut Sender) {
        let pass = sender.pass(SystemTime::now()).unwrap();
        assert_eq!(pass, Pass::Complete);
    }

    #[test]
    fn each_pass_sends_only_what_changed() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let seen = Arc::new(Seen::default());
        let mut sender = Sender::new(Site::new(&client, TOKEN, "box"), &sources, seen.clone());
        fs::write(file(home.path(), FIRST), "one\n").unwrap();
        assert_eq!(seen.copied(), []);
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\n");
        assert_eq!(seen.copied(), claude(1));

        let before = server.requests();
        pass(&mut sender);
        assert_eq!(server.requests(), before);

        fs::write(file(home.path(), FIRST), "one\ntwo\n").unwrap();
        fs::write(file(home.path(), SECOND), "new\n").unwrap();
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\ntwo\n");
        assert_eq!(server.content("claude", SECOND).unwrap(), b"new\n");
        assert_eq!(seen.copied(), claude(2));
        // Two for each session, and the list was not asked for again
        assert_eq!(server.requests(), before + 4);
    }

    #[test]
    fn a_connector_is_stuck_when_it_is_at_something_and_is_not_heard_of() {
        assert!(is_stuck(true, GIVE_UP, GIVE_UP));
        assert!(!is_stuck(true, GIVE_UP - Duration::from_secs(1), GIVE_UP));
        // One that waits for a change is not, however long that is.
        assert!(!is_stuck(false, GIVE_UP * 10, GIVE_UP));
        // It is said to be stuck before it is given up.
        assert!(STUCK < GIVE_UP);
        let pulse = Pulse::new();
        pulse.busy(true);
        assert!(!is_stuck(
            pulse.is_busy.load(Ordering::Relaxed),
            pulse.unheard(),
            STUCK
        ));
    }

    #[test]
    fn of_a_source_that_is_watched_only_what_changed_is_looked_at() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let changes = Arc::new(Changes::watching(&sources[0].watched()));
        let site = Site::new(&client, TOKEN, "box");
        let mut sender = Sender::new(site, &sources, quiet());
        sender.changes = Arc::clone(&changes);
        let (first, second) = (file(home.path(), FIRST), file(home.path(), SECOND));
        let content = |id: &str| server.content("claude", id);
        let count = |sender: &Sender| match &sender.told {
            Some((Phase::UpToDate { total, .. }, _)) => *total,
            told => panic!("{told:?}"),
        };
        fs::write(&first, "one\n").unwrap();
        pass(&mut sender);
        assert_eq!(content(FIRST).unwrap(), b"one\n");
        assert!(std::mem::take(&mut sender.is_recounted));

        // The other is not heard of, which shows that it is not looked at.
        fs::write(&first, "one\ntwo\n").unwrap();
        fs::write(&second, "new\n").unwrap();
        changes.change(&first);
        pass(&mut sender);
        assert_eq!(content(FIRST).unwrap(), b"one\ntwo\n");
        assert_eq!(content(SECOND), None);
        assert_eq!((count(&sender), sender.is_recounted), (1, false));

        changes.change(&second);
        pass(&mut sender);
        assert_eq!(content(SECOND).unwrap(), b"new\n");
        assert_eq!((count(&sender), sender.is_recounted), (2, true));

        // What was not heard of is found when all are looked at.
        fs::write(&first, "one\ntwo\nthree\n").unwrap();
        fs::remove_file(&second).unwrap();
        pass(&mut sender);
        assert_eq!(content(FIRST).unwrap(), b"one\ntwo\n");
        sender.look_at = Instant::now();
        pass(&mut sender);
        assert_eq!(content(FIRST).unwrap(), b"one\ntwo\nthree\n");
        assert_eq!(count(&sender), 1);
    }

    #[test]
    fn a_change_that_could_not_be_sent_is_sent_later() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let changes = Arc::new(Changes::watching(&sources[0].watched()));
        let site = Site::new(&client, TOKEN, "box");
        let mut sender = Sender::new(site, &sources, quiet());
        sender.changes = Arc::clone(&changes);
        pass(&mut sender);

        let path = file(home.path(), FIRST);
        fs::write(&path, "one\n").unwrap();
        changes.change(&path);
        server.answer_all_with(Some(502));
        assert!(sender.pass(SystemTime::now()).is_err());
        server.answer_all_with(None);
        // It is not told of again.
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\n");
    }

    #[test]
    fn it_goes_on_after_the_server_was_away() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let mut sender = Sender::new(Site::new(&client, TOKEN, "box"), &sources, quiet());
        fs::write(file(home.path(), FIRST), "one\n").unwrap();
        pass(&mut sender);

        fs::write(file(home.path(), FIRST), "one\ntwo\n").unwrap();
        server.answer_all_with(Some(502));
        for _ in 0..2 {
            let result = sender.pass(SystemTime::now());
            assert!(matches!(result, Err(Error::Unavailable(_))), "{result:?}");
        }
        server.answer_all_with(None);
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\ntwo\n");
    }

    #[test]
    fn a_session_that_fails_is_tried_again_and_holds_up_no_other() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let mut sender = Sender::new(Site::new(&client, TOKEN, "box"), &sources, quiet());
        fs::write(file(home.path(), FIRST), "one\n").unwrap();
        pass(&mut sender);

        // The hub lost the data, so content cannot be added to it.
        server.delete_all();
        fs::write(file(home.path(), SECOND), "new\n").unwrap();
        fs::write(file(home.path(), FIRST), "one\ntwo\n").unwrap();
        pass(&mut sender);
        assert_eq!(server.content("claude", SECOND).unwrap(), b"new\n");
        assert_eq!(server.content("claude", FIRST).unwrap(), b"");
        let before = server.requests();
        pass(&mut sender);
        assert_eq!(server.requests(), before);

        sender.refresh_at = Some(Instant::now());
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\ntwo\n");
    }

    #[test]
    fn sessions_from_before_the_history_are_passed_over_until_they_change() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let path = file(home.path(), FIRST);
        fs::write(&path, "one\n").unwrap();
        let old = SystemTime::now() - Duration::from_secs(1000);
        let opened = File::options().write(true).open(&path).unwrap();
        opened.set_modified(old).unwrap();
        fs::write(file(home.path(), SECOND), "new\n").unwrap();
        let site = Site::new(&client, TOKEN, "box");
        let mut sender = Sender::new(site, &sources, quiet());
        sender.since = Some(old + Duration::from_secs(500));
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST), None);
        assert!(server.content("claude", SECOND).is_some());
        fs::write(&path, "one\ntwo\n").unwrap();
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST).unwrap(), b"one\ntwo\n");
    }

    #[test]
    fn sessions_of_a_directory_that_is_left_out_are_passed_over() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        fs::write(
            file(home.path(), FIRST),
            "{\"cwd\":\"/home/ada/client/app\"}\n",
        )
        .unwrap();
        fs::write(file(home.path(), SECOND), "{\"cwd\":\"/home/ada/oss\"}\n").unwrap();
        let mut config = Config::default();
        config.connect.exclude = vec!["/home/ada/client".to_string()];
        let site = Site::new(&client, TOKEN, "box");
        let seen = Arc::new(Seen::default());
        let mut sender = Sender::new(site, &sources, seen.clone());
        sender.places = Places::new(&config);
        pass(&mut sender);
        assert_eq!(server.content("claude", FIRST), None);
        assert!(server.content("claude", SECOND).is_some());
        assert_eq!(seen.copied(), claude(1));
    }

    #[test]
    fn a_login_that_is_refused_ends_the_run() {
        let home = tempfile::tempdir().unwrap();
        let (server, sources) = (FakeServer::start(), source(home.path()));
        let client = server.client();
        let mut sender = Sender::new(Site::new(&client, "wrong", "box"), &sources, quiet());
        let result = sender.pass(SystemTime::now());
        assert!(matches!(result, Err(Error::NotLoggedIn(_))), "{result:?}");
    }

    #[test]
    fn one_run_goes_on_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connect/run.lock");
        let first = lock(&path).unwrap();
        assert!(first.is_some());
        assert!(lock(&path).unwrap().is_none());
        drop(first);
        // A program that another test starts at this moment has the file
        // too until it is running, and the lock is held for as long.
        let given_up = (0..200).any(|_| {
            let locked = lock(&path).unwrap().is_some();
            if !locked {
                thread::sleep(Duration::from_millis(5));
            }
            locked
        });
        assert!(given_up);
    }
}
