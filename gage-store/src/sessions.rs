//! The sessions the server holds, as files.
//!
//! ```text
//! <root>/sessions/<session type>/<session id>/
//!     attrs.json                  what the client says of the session
//!     content/<start>-<end>.zst   a piece of the session's content
//! <root>/last-deletion
//! ```
//!
//! The session id is the one the agent gave the session, and is unique
//! among all sessions of the user. It never changes, so neither does where
//! a session is kept. The site is a name the user can change.
//!
//! Content arrives in pieces, and each is written once, compressed, under
//! a name that says which bytes of the session it holds. The pieces in
//! order are the session exactly as the client has it. A session may be
//! held in part. It is whole when its content is as long as `native_size`
//! in its attributes.
//!
//! The file `last-deletion` has the time the user last deleted their data.
//! It stays, so that a computer which has not learned of the deletion
//! cannot send the same sessions again.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::id::check_name;
use crate::user::HUB_USER;
use crate::user::User;

/// What a client says of a session. These are facts about the session
/// where it was found, and nothing here is derived from its content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attrs {
    /// The harness, such as `claude`.
    pub session_type: String,
    /// The layout of the content and its version, such as
    /// `claude-jsonl 1`.
    pub content_format: String,
    /// The name of the site the session is at.
    pub site: String,
    /// What the site is known by whatever it is called, when it says. A
    /// site that was given another name has the id it had.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub site_id: String,
    /// Where the client found the session, such as
    /// `claude:/home/ada/.claude`.
    pub source: String,
    /// What the agent calls the session. The session id is this, unless it
    /// is a name that another session can have too.
    pub native_id: String,
    pub project: String,
    /// UNIX time in milliseconds.
    pub native_mtime: i64,
    pub native_size: u64,
    /// Where the next content starts, in terms of the collector that sent
    /// the last. A session that is a file needs none, since the size says
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// A session the server holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// Identifies an uninterrupted upload. Never sent to connectors.
    #[serde(skip)]
    pub generation: String,
    pub id: String,
    /// How much of the content the server has, in bytes.
    pub size: u64,
    #[serde(flatten)]
    pub attrs: Attrs,
}

impl Held {
    /// Whether all of the content has arrived.
    pub fn is_whole(&self) -> bool {
        self.size >= self.attrs.native_size
    }
}

#[derive(Debug)]
pub enum Error {
    /// The request does not make sense. Carries the reason.
    Invalid(String),
    /// The server holds no such session.
    NotFound,
    /// Content was sent for another place than the end of what the server
    /// has. Carries how much it has.
    Offset(u64),
    /// The user deleted their data, and the client does not know of it yet.
    Deleted,
    /// The content is longer than a request may carry.
    TooLarge,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// The zstd level of a piece. Higher ones are much slower for little gain.
const LEVEL: i32 = 3;

/// How many pieces a session may have before they are merged into one.
const MAX_PIECES: usize = 16;

#[derive(Debug)]
pub struct Sessions {
    root: PathBuf,
    /// Held during each change, so that two requests for one session
    /// cannot both append at the same place.
    changing: Mutex<()>,
    changed: Mutex<Changed>,
    /// Notified of each push.
    pushed: Condvar,
    /// When this was made, in UNIX milliseconds. It is part of each
    /// [`stamp`](Self::stamp), so that none is as one of before a restart.
    started: u128,
    /// How many times what a page shows of the sessions of each user has
    /// changed since this was made. It is not kept.
    shown: Mutex<HashMap<u64, u64>>,
}

/// Which sessions of a user changed.
#[derive(Debug, Clone, PartialEq)]
pub enum ChangedSessions {
    /// Any of them can have, so all are to be looked at.
    Any,
    /// These, each by its type and its id.
    Named(BTreeSet<(String, String)>),
}

impl ChangedSessions {
    fn add(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Named(sessions), Self::Named(others)) => sessions.extend(others),
            (_, Self::Any) => *self = Self::Any,
            (Self::Any, _) => {}
        }
    }
}

/// What changed since the last [`take_changed`](Sessions::take_changed).
#[derive(Debug, Default)]
struct Changed {
    /// The users whose sessions changed, and which of them did.
    users: BTreeMap<u64, ChangedSessions>,
    /// Whether a client sent any of it.
    is_pushed: bool,
}

impl Changed {
    fn add(&mut self, user_id: u64, change: ChangedSessions) {
        match self.users.entry(user_id) {
            Entry::Vacant(entry) => {
                entry.insert(change);
            }
            Entry::Occupied(mut entry) => entry.get_mut().add(change),
        }
    }
}

impl Sessions {
    /// The sessions under `root`, which is made when it is not there. If
    /// there are any, they count as changed, since what was changed before a
    /// restart is not known.
    pub fn new(root: &Path) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let has_sessions = root.join(SESSIONS).try_exists()?;
        let changed = has_sessions.then_some((HUB_USER, ChangedSessions::Any));
        Ok(Self {
            root: root.to_path_buf(),
            changing: Mutex::new(()),
            changed: Mutex::new(Changed {
                users: changed.into_iter().collect(),
                is_pushed: false,
            }),
            pushed: Condvar::new(),
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_millis()),
            shown: Mutex::default(),
        })
    }

    /// Where the files of the hub are.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The users whose sessions changed since the last call, and which of
    /// them did.
    pub fn take_changed(&self) -> BTreeMap<u64, ChangedSessions> {
        std::mem::take(&mut *lock(&self.changed)).users
    }

    /// Have [`take_changed`](Self::take_changed) give this user again, with
    /// `change`. This does not end a [`wait_for_push`](Self::wait_for_push).
    pub fn mark_changed(&self, user_id: u64, change: ChangedSessions) {
        lock(&self.changed).add(user_id, change);
    }

    /// Wait until a client has sent something since the last
    /// [`take_changed`](Self::take_changed), but no longer than `limit`.
    /// Returns whether one has.
    pub fn wait_for_push(&self, limit: Duration) -> bool {
        let (changed, _) = self
            .pushed
            .wait_timeout_while(lock(&self.changed), limit, |changed| !changed.is_pushed)
            .unwrap_or_else(PoisonError::into_inner);
        changed.is_pushed
    }

    fn mark_pushed(&self, user_id: u64, change: ChangedSessions) {
        self.touch(user_id);
        let mut changed = lock(&self.changed);
        changed.add(user_id, change);
        changed.is_pushed = true;
        self.pushed.notify_all();
    }

    /// What tells whether a page that shows the sessions of a user is as
    /// they are now. It is another after each change of them, and after a
    /// restart. Reading it costs next to nothing, where listing the
    /// sessions reads each of them from disk.
    ///
    /// Read it before the sessions that a page is made from. A change in
    /// between then makes the page ask once more than it has to, and not
    /// once less.
    pub fn stamp(&self, user_id: u64) -> String {
        let count = lock(&self.shown).get(&user_id).copied().unwrap_or(0);
        format!("{:x}-{count:x}", self.started)
    }

    /// Give this user another [`stamp`](Self::stamp), as when what a page
    /// shows of their sessions changed.
    pub fn touch(&self, user_id: u64) {
        *lock(&self.shown).entry(user_id).or_default() += 1;
    }

    /// The sessions held for a user, from every site.
    pub fn list(&self, user_id: u64) -> Result<Vec<Held>, Error> {
        let mut sessions = Vec::new();
        for dir in self.session_dirs(user_id)? {
            sessions.extend(held_in(&dir)?);
        }
        Ok(sessions)
    }

    /// The session of a user with this type and id, or `None` when there is
    /// none. This reads nothing of the other sessions.
    pub fn get(&self, user_id: u64, session_type: &str, id: &str) -> Result<Option<Held>, Error> {
        held_in(&self.session_dir(user_id, session_type, id)?)
    }

    /// Have every session of the site with `site_id` say that the site is
    /// called `name`. Returns how many said otherwise.
    ///
    /// A site is one however it is called, so a new name is for all of its
    /// sessions at once: those that the site still has and those that it
    /// deleted since, which it would never name again.
    pub fn name_site(&self, user_id: u64, site_id: &str, name: &str) -> Result<usize, Error> {
        check_site(name).map_err(Error::Invalid)?;
        let changing = lock(&self.changing);
        let mut renamed = 0;
        for dir in self.session_dirs(user_id)? {
            let Some(mut stored) = read_attrs(&dir)? else {
                continue;
            };
            if stored.attrs.site_id == site_id && stored.attrs.site != name {
                stored.attrs.site = name.to_string();
                write_attrs(&dir, &stored)?;
                renamed += 1;
            }
        }
        if renamed > 0 {
            // The index has the name too, and is brought up to date as
            // after a push.
            drop(changing);
            self.mark_pushed(user_id, ChangedSessions::Any);
        }
        Ok(renamed)
    }

    /// When a user last deleted their data, in UNIX milliseconds, or 0 when
    /// they never did. It is greater with each deletion.
    pub fn last_deletion(&self, user_id: u64) -> io::Result<u64> {
        let path = self.last_deletion_path(user_id);
        match fs::read_to_string(&path) {
            Ok(text) => text
                .trim()
                .parse()
                .map_err(|e| io::Error::other(format!("{}: {e}", path.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn last_deletion_path(&self, _user_id: u64) -> PathBuf {
        self.root.join(LAST_DELETION)
    }

    /// Refuse a write of a client that knows of no later deletion than
    /// `known`. One that does not say what it knows is not refused. This is
    /// for a caller that holds `changing`.
    fn check_deletion(&self, user_id: u64, known: Option<u64>) -> Result<(), Error> {
        match known {
            Some(known) if known < self.last_deletion(user_id)? => Err(Error::Deleted),
            _ => Ok(()),
        }
    }

    /// Create a session or replace its attributes. With `restart`, the
    /// content held before is dropped. `deletion` is the last deletion that
    /// the client knows of, when it says so.
    pub fn put(
        &self,
        user: &User,
        id: &str,
        attrs: &Attrs,
        restart: bool,
        deletion: Option<u64>,
    ) -> Result<(), Error> {
        check_site(&attrs.site).map_err(Error::Invalid)?;
        let dir = self.session_dir(user.id, &attrs.session_type, id)?;
        let _changing = lock(&self.changing);
        self.check_deletion(user.id, deletion)?;
        // A query names a session by its id alone.
        let other = subdirs(&self.user_dir(user.id).join("sessions"))?
            .into_iter()
            .map(|of_type| of_type.join(id))
            .find(|other| *other != dir && other.is_dir());
        if let Some(other) = other {
            let other = other.parent().map(file_name).unwrap_or_default();
            return Err(Error::Invalid(format!(
                "{id} is the id of a session of {other}"
            )));
        }
        fs::create_dir_all(&dir)?;
        // The content goes first, and all at once. Cut off here, the
        // session has the earlier attributes and no content, which the
        // client sees as a session to send again.
        let dropped = dir.join("content.dropped");
        remove_dir(&dropped)?;
        if restart {
            match fs::rename(dir.join(CONTENT), &dropped) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                result => result?,
            }
            remove_dir(&dropped)?;
        }
        let generation = if restart {
            uuid::Uuid::new_v4().to_string()
        } else {
            read_attrs(&dir)?.map_or_else(|| uuid::Uuid::new_v4().to_string(), |old| old.generation)
        };
        write_attrs(
            &dir,
            &StoredAttrs {
                generation,
                attrs: attrs.clone(),
            },
        )?;
        self.mark_pushed(user.id, one(&attrs.session_type, id));
        Ok(())
    }

    /// Add `bytes` to the end of a session's content, which the client
    /// believes to be at `offset`, and keep `cursor` when there is one.
    /// Returns how much the server then has. `deletion` is as for
    /// [`put`](Self::put).
    ///
    /// The cursor is kept after the bytes. Cut off in between, the client
    /// sends these bytes again, so content with a cursor can repeat.
    pub fn append(
        &self,
        user: &User,
        (session_type, id): (&str, &str),
        offset: u64,
        cursor: Option<String>,
        bytes: &[u8],
        deletion: Option<u64>,
    ) -> Result<u64, Error> {
        let dir = self.session_dir(user.id, session_type, id)?;
        let _changing = lock(&self.changing);
        self.check_deletion(user.id, deletion)?;
        let mut stored = read_attrs(&dir)?.ok_or(Error::NotFound)?;
        let size = content_size(&pieces(&dir)?);
        if size != offset {
            return Err(Error::Offset(size));
        }
        if bytes.is_empty() {
            return Ok(size);
        }
        let end = size + bytes.len() as u64;
        write_piece(&dir, size, end, bytes)?;
        if cursor.is_some() {
            stored.attrs.cursor = cursor;
            write_attrs(&dir, &stored)?;
        }
        self.mark_pushed(user.id, one(session_type, id));
        Ok(end)
    }

    /// The content of a session as the client sent it. It fails part way
    /// when the session is changed while it is read.
    pub fn content(&self, user_id: u64, session: &Held) -> Result<Content, Error> {
        self.content_from(user_id, session, 0)
    }

    /// The content of a session from its byte `start` on. Pieces that end
    /// before it are not opened, so reading what was added to a session
    /// does not read what it had.
    pub fn content_from(&self, user_id: u64, session: &Held, start: u64) -> Result<Content, Error> {
        let mut pieces = pieces(&self.held_dir(user_id, session)?)?;
        pieces.retain(|piece| piece.end > start);
        let skip = pieces
            .first()
            .map_or(0, |piece| start.saturating_sub(piece.start));
        Ok(Content {
            pieces: pieces.into(),
            current: None,
            skip,
        })
    }

    /// Make one piece of a session that has many, as one that is sent
    /// while it is in use comes to have.
    pub fn merge(&self, user_id: u64, session: &Held) -> Result<(), Error> {
        let dir = self.held_dir(user_id, session)?;
        let _changing = lock(&self.changing);
        let pieces = pieces(&dir)?;
        if pieces.len() <= MAX_PIECES {
            return Ok(());
        }
        let size = content_size(&pieces);
        let content = Content {
            pieces: pieces.clone().into(),
            current: None,
            skip: 0,
        };
        // Once this is written, the pieces it covers are no longer read.
        write_piece(&dir, 0, size, content)?;
        for piece in pieces {
            fs::remove_file(piece.path)?;
        }
        Ok(())
    }

    /// Where all that is kept for a user is. A hub is for one, so that is
    /// the directory of the hub.
    pub fn user_dir(&self, _user_id: u64) -> PathBuf {
        self.root.clone()
    }

    fn held_dir(&self, user_id: u64, session: &Held) -> Result<PathBuf, Error> {
        self.session_dir(user_id, &session.attrs.session_type, &session.id)
    }

    fn session_dir(&self, user_id: u64, session_type: &str, id: &str) -> Result<PathBuf, Error> {
        check_name(session_type).map_err(Error::Invalid)?;
        check_name(id).map_err(Error::Invalid)?;
        let sessions = self.user_dir(user_id).join(SESSIONS);
        Ok(sessions.join(session_type).join(id))
    }

    /// The directories of all sessions of a user.
    fn session_dirs(&self, user_id: u64) -> io::Result<Vec<PathBuf>> {
        let mut dirs = Vec::new();
        for of_type in subdirs(&self.user_dir(user_id).join(SESSIONS))? {
            dirs.extend(subdirs(&of_type)?);
        }
        Ok(dirs)
    }
}

/// The change of one session.
fn one(session_type: &str, id: &str) -> ChangedSessions {
    ChangedSessions::Named(BTreeSet::from([(session_type.to_string(), id.to_string())]))
}

/// The session in the directory `dir`. One whose creation was cut off has
/// no attributes, and is `None`, as one that is not there.
fn held_in(dir: &Path) -> Result<Option<Held>, Error> {
    let Some(StoredAttrs { generation, attrs }) = read_attrs(dir)? else {
        return Ok(None);
    };
    Ok(Some(Held {
        generation,
        id: file_name(dir),
        size: content_size(&pieces(dir)?),
        attrs,
    }))
}

/// The directories in `dir`, which are none when it does not exist.
fn subdirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Earlier attrs.json files belong to the original upload.
#[derive(Serialize, Deserialize)]
struct StoredAttrs {
    #[serde(default)]
    generation: String,
    #[serde(flatten)]
    attrs: Attrs,
}

fn read_attrs(dir: &Path) -> io::Result<Option<StoredAttrs>> {
    let path = dir.join("attrs.json");
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_attrs(dir: &Path, attrs: &StoredAttrs) -> io::Result<()> {
    let partial = dir.join("attrs.json.partial");
    fs::write(&partial, serde_json::to_string_pretty(attrs)?)?;
    fs::rename(partial, dir.join("attrs.json"))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // What is locked is files or a set of ids. Neither is left in a bad
    // state by a panic while it was held.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

const CONTENT: &str = "content";

/// The file with the time of the last deletion.
const LAST_DELETION: &str = "last-deletion";

/// The directory with the sessions.
const SESSIONS: &str = "sessions";

/// The file of some of a session's content.
#[derive(Debug, Clone)]
struct Piece {
    start: u64,
    end: u64,
    path: PathBuf,
}

/// The pieces that make up the content of the session in `dir`, in order.
///
/// A merge that was cut off leaves pieces that a longer one covers. They
/// are passed over.
fn pieces(dir: &Path) -> io::Result<Vec<Piece>> {
    let entries = match fs::read_dir(dir.join(CONTENT)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let range = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix(".zst")?.split_once('-'))
            .and_then(|(start, end)| Some((start.parse().ok()?, end.parse().ok()?)));
        // What is not named as a piece is one that was cut off.
        if let Some((start, end)) = range {
            found.push(Piece { start, end, path });
        }
    }
    found.sort_by_key(|piece| (piece.start, std::cmp::Reverse(piece.end)));
    let mut end = 0;
    found.retain(|piece| {
        let follows = piece.start == end;
        if follows {
            end = piece.end;
        }
        follows
    });
    Ok(found)
}

fn content_size(pieces: &[Piece]) -> u64 {
    pieces.last().map_or(0, |piece| piece.end)
}

/// Write the piece that holds the bytes from `start` to `end`. It appears
/// under its name only once complete.
fn write_piece(dir: &Path, start: u64, end: u64, bytes: impl Read) -> io::Result<()> {
    let dir = dir.join(CONTENT);
    fs::create_dir_all(&dir)?;
    let partial = dir.join("partial");
    let file = File::create(&partial)?;
    zstd::stream::copy_encode(bytes, &file, LEVEL)?;
    file.sync_all()?;
    fs::rename(partial, dir.join(format!("{start:012}-{end:012}.zst")))
}

/// Reads the pieces of a session one after another.
pub struct Content {
    pieces: VecDeque<Piece>,
    current: Option<zstd::Decoder<'static, BufReader<File>>>,
    /// How many bytes of the first piece come before what is read.
    skip: u64,
}

impl Content {
    /// Pass over the bytes of the first piece that come before what is
    /// read. A piece is compressed, so they are read to get past them.
    fn pass_over(&mut self) -> io::Result<()> {
        let skip = std::mem::take(&mut self.skip);
        if skip == 0 {
            return Ok(());
        }
        let passed = io::copy(&mut self.by_ref().take(skip), &mut io::sink())?;
        if passed < skip {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the content ends before where it is read from",
            ));
        }
        Ok(())
    }
}

impl Read for Content {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.pass_over()?;
        loop {
            if let Some(current) = &mut self.current {
                let read = current.read(buf)?;
                if read > 0 || buf.is_empty() {
                    return Ok(read);
                }
            }
            let Some(piece) = self.pieces.pop_front() else {
                return Ok(0);
            };
            self.current = Some(zstd::Decoder::new(File::open(piece.path)?)?);
        }
    }
}

/// Reads lines of one user's sessions from where they are kept, for a
/// reader that knows where each line is.
///
/// Reading a session's lines in their order reads its content once. A line
/// that comes before the last one read starts the content again, but for
/// the last one itself, which is kept.
pub struct Lines {
    sessions: PathBuf,
    open: Option<Open>,
    /// The line that was read last, with its session and where it starts.
    last: Option<(String, u64, String)>,
}

/// The content of a session, read as far as `position`.
struct Open {
    id: String,
    content: Content,
    position: u64,
    /// The byte before `position`, when it was read.
    last: Option<u8>,
}

impl Lines {
    /// For the user whose directory is `user_dir`.
    pub fn new(user_dir: &Path) -> Self {
        Self {
            sessions: user_dir.join(SESSIONS),
            open: None,
            last: None,
        }
    }

    /// The line of the session `id` that starts at the byte `start` of its
    /// content and has `length` bytes, without its line break.
    ///
    /// `None` when the content has no whole line there, as when the session
    /// was sent again or deleted since its lines were found. So this never
    /// gives a part of a line, or what is not in a session of the user.
    pub fn line(&mut self, id: &str, start: u64, length: usize) -> io::Result<Option<String>> {
        if check_name(id).is_err() {
            return Ok(None);
        }
        // A statement that names a line twice asks for it twice.
        let last = self.last.as_ref();
        let again = last.filter(|(of, at, line)| of == id && *at == start && line.len() == length);
        if let Some((_, _, line)) = again {
            return Ok(Some(line.clone()));
        }
        let line = match self.read(id, start, length) {
            // A merge removes the pieces that the content was to read next.
            Err(_) => self.read(id, start, length),
            line => line,
        }?;
        self.last = line.clone().map(|line| (id.to_string(), start, line));
        Ok(line)
    }

    fn read(&mut self, id: &str, start: u64, length: usize) -> io::Result<Option<String>> {
        // What is open is of use only as it is after a whole line.
        let open = self.open.take().filter(|open| {
            let is_before =
                open.position < start || (open.position == start && open.last.is_some());
            open.id == id && (is_before || start == 0 && open.position == 0)
        });
        let mut open = match open {
            Some(open) => open,
            // The byte before the line is read too.
            None => match self.open(id, start.saturating_sub(1))? {
                Some(open) => open,
                None => return Ok(None),
            },
        };
        if start > 0 {
            let before = start - 1;
            if open.position <= before {
                let skipped = io::copy(
                    &mut (&mut open.content).take(before - open.position),
                    &mut io::sink(),
                )?;
                let mut byte = [0];
                if open.position + skipped < before || open.content.read(&mut byte)? == 0 {
                    return Ok(None);
                }
                open.last = Some(byte[0]);
                open.position = start;
            }
            if open.last != Some(b'\n') {
                return Ok(None);
            }
        }
        // With the byte after it, which says whether the line ends there.
        let mut bytes = Vec::new();
        (&mut open.content)
            .take(length as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() < length {
            return Ok(None);
        }
        let after = (bytes.len() > length).then(|| bytes.pop()).flatten();
        if after.is_some_and(|byte| byte != b'\n' && byte != b'\r') {
            return Ok(None);
        }
        let Ok(line) = String::from_utf8(bytes) else {
            return Ok(None);
        };
        if let Some(after) = after {
            open.position = start + length as u64 + 1;
            open.last = Some(after);
            self.open = Some(open);
        }
        Ok(Some(line))
    }

    /// The content of a session from its piece that has the byte `at`.
    fn open(&self, id: &str, at: u64) -> io::Result<Option<Open>> {
        let dir = subdirs(&self.sessions)?
            .into_iter()
            .map(|of_type| of_type.join(id))
            .find(|dir| dir.is_dir());
        let Some(dir) = dir else {
            return Ok(None);
        };
        let mut pieces: VecDeque<Piece> = pieces(&dir)?.into();
        while pieces.front().is_some_and(|piece| piece.end <= at) {
            pieces.pop_front();
        }
        let Some(position) = pieces.front().map(|piece| piece.start) else {
            return Ok(None);
        };
        Ok(Some(Open {
            id: id.to_string(),
            content: Content {
                pieces,
                current: None,
                skip: 0,
            },
            position,
            last: None,
        }))
    }
}

/// Refuse a site name that is empty or more than one line. The
/// error is the reason.
pub fn check_site(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("the site name is empty".to_string());
    }
    if name.contains(['\n', '\r']) {
        return Err(format!("the site name {name:?} has a line break"));
    }
    Ok(())
}

/// The longest value of a header that names a site.
const MAX_NAMED_SITE: usize = 1024;

/// The name of a site in `value`, the value of the header by which a
/// program names its site: a Display String of RFC 9651, which is `%"`, the
/// UTF-8 bytes of the name with `%`, `"`, and each byte that is not
/// printable ASCII as `%` and two lowercase hex digits, and `"`. `None`
/// when it is not one, or is not a name that a session could have.
pub fn named_site(value: &str) -> Option<String> {
    if value.len() > MAX_NAMED_SITE {
        return None;
    }
    let text = value.trim().strip_prefix("%\"")?.strip_suffix('"')?;
    let hex = |digit: u8| match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    };
    let mut name = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => name.push(hex(bytes.next()?)? << 4 | hex(bytes.next()?)?),
            b'"' | 0..=0x1f | 0x7f.. => return None,
            _ => name.push(byte),
        }
    }
    let name = String::from_utf8(name).ok()?;
    check_site(&name).is_ok().then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_that_a_program_names_is_read_from_a_display_string() {
        let named = |value: &str| named_site(value);
        assert_eq!(named(r#"%"MacBook""#).as_deref(), Some("MacBook"));
        assert_eq!(named(r#"%"ada@box 2""#).as_deref(), Some("ada@box 2"));
        assert_eq!(named(r#"%"f%c3%bc%c3%9fe""#).as_deref(), Some("füße"));
        assert_eq!(
            named(r#"%"50%25 %22new%22""#).as_deref(),
            Some("50% \"new\"")
        );
        // What is not a Display String, or not a name, is no site.
        for bad in [
            "",
            "MacBook",
            r#""MacBook""#,
            r#"%"MacBook"#,
            r#"%"""#,
            r#"%"  ""#,
            r#"%"a%0ab""#,
            r#"%"a%C3%BCb""#,
            r#"%"a%c3""#,
            r#"%"a%2""#,
            r#"%"a"b""#,
            "%\"b\u{fc}ro\"",
        ] {
            assert_eq!(named(bad), None, "{bad:?}");
        }
        assert_eq!(named(&format!("%\"{}\"", "x".repeat(2000))), None);
    }

    const ADA: u64 = 1;

    fn ada() -> User {
        User {
            id: ADA,
            login: "ada".to_string(),
        }
    }

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    /// A store that holds one session with no content yet.
    fn sessions(root: &Path) -> Sessions {
        let sessions = Sessions::new(root).unwrap();
        sessions.put(&ada(), ID, &attrs(), false, None).unwrap();
        sessions
    }

    fn append(sessions: &Sessions, offset: u64, bytes: &[u8]) -> Result<u64, Error> {
        sessions.append(&ada(), ("claude", ID), offset, None, bytes, None)
    }

    fn held(sessions: &Sessions) -> Held {
        sessions.list(ADA).unwrap().remove(0)
    }

    fn attrs() -> Attrs {
        Attrs {
            session_type: "claude".to_string(),
            content_format: "claude-jsonl 1".to_string(),
            site: "box".to_string(),
            site_id: String::new(),
            source: "claude:/x".to_string(),
            native_id: ID.to_string(),
            project: "p".to_string(),
            native_mtime: 1,
            native_size: 10,
            cursor: None,
        }
    }

    fn content(sessions: &Sessions) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut content = sessions.content(ADA, &held(sessions)).unwrap();
        content.read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn content_is_read_back_exactly_before_and_after_a_merge() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let mut sent = Vec::new();
        for n in 0..=MAX_PIECES {
            // Not text, and cut at no line
            let bytes: Vec<u8> = (0..n as u8 + 1).map(|b| b.wrapping_mul(97)).collect();
            let offset = sent.len() as u64;
            append(&sessions, offset, &bytes).unwrap();
            sent.extend(bytes);
        }
        let dir = sessions.session_dir(ADA, "claude", ID).unwrap();
        let before = pieces(&dir).unwrap();
        assert_eq!(before.len(), MAX_PIECES + 1);
        assert_eq!(content(&sessions), sent);

        let cut_off = before.last().unwrap();
        let copy = fs::read(&cut_off.path).unwrap();
        sessions.merge(ADA, &held(&sessions)).unwrap();
        // As a merge leaves it that is cut off before it removes the last
        fs::write(&cut_off.path, copy).unwrap();
        assert_eq!(pieces(&dir).unwrap().len(), 1);
        assert_eq!(content(&sessions), sent);
        let size = sent.len() as u64;
        assert_eq!(append(&sessions, size, b"more").unwrap(), size + 4);
        assert_eq!(sessions.list(ADA).unwrap().first().unwrap().size, size + 4);
    }

    #[test]
    fn a_line_is_read_from_where_it_is_and_only_when_whole() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        // The pieces are cut within lines and at their ends.
        let mut size = 0;
        for piece in ["on", "e\n", "two\r\n\n", "t", "hrée\n", "four"] {
            size = append(&sessions, size, piece.as_bytes()).unwrap();
        }
        let mut lines = Lines::new(&sessions.user_dir(ADA));
        let mut line = |id, start, length| lines.line(id, start, length).unwrap();
        let whole = [(0, "one"), (4, "two"), (10, "thrée"), (17, "four")];
        // In their order, backwards, and each one twice
        let forwards = whole.iter();
        for (start, text) in forwards.chain(whole.iter().rev()).chain(whole.iter()) {
            for _ in 0..2 {
                assert_eq!(line(ID, *start, text.len()).as_deref(), Some(*text));
            }
        }
        // An empty line is one too.
        assert_eq!(line(ID, 9, 0).as_deref(), Some(""));
        // Not the start of a line, not its end, past the end, and within a
        // character
        for (start, length) in [(1, 2), (0, 2), (17, 5), (30, 1), (10, 4), (5, 2)] {
            assert_eq!(line(ID, start, length), None, "{start} {length}");
        }
        assert_eq!(line(ID, 4, 3).as_deref(), Some("two"));
        // Another session, and a name that is not of one
        for id in [
            "other",
            "../claude/0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
            "",
        ] {
            assert_eq!(line(id, 0, 3), None, "{id}");
        }
    }

    #[test]
    fn a_line_is_read_after_the_pieces_it_was_read_from_are_merged() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let mut starts = Vec::new();
        let mut size = 0;
        let mut second = 0;
        for n in 0..=MAX_PIECES {
            starts.push(size);
            second = if n == 1 { size } else { second };
            size = append(&sessions, size, format!("line {n}\n").as_bytes()).unwrap();
        }
        let mut lines = Lines::new(&sessions.user_dir(ADA));
        assert_eq!(lines.line(ID, 0, 6).unwrap().as_deref(), Some("line 0"));
        sessions.merge(ADA, &held(&sessions)).unwrap();
        for (n, start) in starts.iter().enumerate().skip(1) {
            let text = format!("line {n}");
            let line = lines.line(ID, *start, text.len()).unwrap();
            assert_eq!(line, Some(text));
        }
        // Sent again from the start, the session has other lines.
        sessions.put(&ada(), ID, &attrs(), true, None).unwrap();
        append(&sessions, 0, b"a\nline 1 and more\n").unwrap();
        assert_eq!(lines.line(ID, 0, 6).unwrap(), None);
        assert_eq!(lines.line(ID, second, 6).unwrap(), None);
        assert_eq!(lines.line(ID, 0, 1).unwrap().as_deref(), Some("a"));
    }

    #[test]
    fn earlier_uploads_keep_their_identity_until_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let dir = sessions
            .session_dir(ADA, &attrs().session_type, ID)
            .unwrap();
        fs::write(
            dir.join("attrs.json"),
            serde_json::to_string(&attrs()).unwrap(),
        )
        .unwrap();
        sessions.put(&ada(), ID, &attrs(), false, None).unwrap();
        assert!(held(&sessions).generation.is_empty());
        sessions.put(&ada(), ID, &attrs(), true, None).unwrap();
        let upload = held(&sessions);
        assert!(!upload.generation.is_empty());
        assert!(
            serde_json::to_value(&upload)
                .unwrap()
                .get("generation")
                .is_none()
        );
        sessions.put(&ada(), ID, &attrs(), false, None).unwrap();
        append(&sessions, 0, b"more").unwrap();
        assert_eq!(held(&sessions).generation, upload.generation);
    }

    #[test]
    fn content_is_added_only_at_the_end() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        append(&sessions, 0, b"0123").unwrap();
        for offset in [0, 3, 5] {
            let result = append(&sessions, offset, b"x");
            assert!(matches!(result, Err(Error::Offset(4))), "{offset}");
        }
        sessions.put(&ada(), ID, &attrs(), true, None).unwrap();
        assert_eq!(content(&sessions), b"");
        append(&sessions, 0, b"new").unwrap();
        assert_eq!(content(&sessions), b"new");
    }

    #[test]
    fn a_user_is_changed_by_a_push_and_by_a_restart_of_the_server() {
        let root = tempfile::tempdir().unwrap();
        let held = sessions(root.path());
        assert_eq!(
            held.take_changed(),
            BTreeMap::from([(ADA, one("claude", ID))])
        );
        assert_eq!(held.take_changed(), BTreeMap::new());
        append(&held, 0, b"x").unwrap();
        assert_eq!(
            held.take_changed(),
            BTreeMap::from([(ADA, one("claude", ID))])
        );
        let restarted = Sessions::new(root.path()).unwrap();
        assert_eq!(
            restarted.take_changed(),
            BTreeMap::from([(ADA, ChangedSessions::Any)])
        );
    }

    #[test]
    fn a_change_of_any_session_covers_that_of_one() {
        let root = tempfile::tempdir().unwrap();
        let held = sessions(root.path());
        held.take_changed();
        for id in ["a", "b"] {
            held.mark_changed(ADA, one("pi", id));
        }
        let both = [("pi", "a"), ("pi", "b")].map(|(t, id)| (t.to_string(), id.to_string()));
        let both = ChangedSessions::Named(BTreeSet::from(both));
        assert_eq!(held.take_changed(), BTreeMap::from([(ADA, both)]));
        for changes in [
            [ChangedSessions::Any, one("pi", "a")],
            [one("pi", "a"), ChangedSessions::Any],
        ] {
            for change in changes {
                held.mark_changed(ADA, change);
            }
            assert_eq!(
                held.take_changed(),
                BTreeMap::from([(ADA, ChangedSessions::Any)])
            );
        }
    }

    #[test]
    fn one_session_is_got_as_it_is_listed() {
        let root = tempfile::tempdir().unwrap();
        let held = sessions(root.path());
        append(&held, 0, b"0123").unwrap();
        let listed = held.list(ADA).unwrap();
        assert_eq!(
            held.get(ADA, "claude", ID).unwrap().as_ref(),
            listed.first()
        );
        assert_eq!(held.get(ADA, "pi", ID).unwrap(), None);
    }

    #[test]
    fn a_site_that_is_given_another_name_has_all_its_sessions_given_it() {
        let root = tempfile::tempdir().unwrap();
        let held = Sessions::new(root.path()).unwrap();
        let of = |site: &str, site_id: &str| Attrs {
            site: site.to_string(),
            site_id: site_id.to_string(),
            ..attrs()
        };
        let other = "8eaa2a2d-d8b1-59af-a17e-8fb387f2a3a4";
        let nameless = "d1259b82-a7dc-4a43-b733-b810cdef1029";
        held.put(&ada(), ID, &of("box", "site-1"), false, None)
            .unwrap();
        // Another site that is called the same, and one that has no id.
        held.put(&ada(), other, &of("box", "site-2"), false, None)
            .unwrap();
        held.put(&ada(), nameless, &of("box", ""), false, None)
            .unwrap();
        held.take_changed();
        let sites = || {
            let mut sites: Vec<(String, String)> = held
                .list(ADA)
                .unwrap()
                .into_iter()
                .map(|held| (held.attrs.site_id, held.attrs.site))
                .collect();
            sites.sort();
            sites
        };
        let named = |id: &str, name: &str| (id.to_string(), name.to_string());

        assert_eq!(held.name_site(ADA, "site-1", "desk").unwrap(), 1);
        let expected = [
            named("", "box"),
            named("site-1", "desk"),
            named("site-2", "box"),
        ];
        assert_eq!(sites(), expected);
        // The index has the name, so the user counts as changed.
        assert_eq!(
            held.take_changed(),
            BTreeMap::from([(ADA, ChangedSessions::Any)])
        );
        // A name that the sessions have changes nothing.
        assert_eq!(held.name_site(ADA, "site-1", "desk").unwrap(), 0);
        assert_eq!(held.take_changed(), BTreeMap::new());
        assert!(held.name_site(ADA, "site-1", "").is_err());
    }

    #[test]
    fn the_stamp_of_a_user_is_another_after_each_change_of_their_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Sessions::new(dir.path()).unwrap();
        let first = sessions.stamp(ADA);
        assert_eq!(sessions.stamp(ADA), first);

        sessions.put(&ada(), ID, &attrs(), false, None).unwrap();
        let put = sessions.stamp(ADA);
        assert_ne!(put, first);
        sessions
            .append(&ada(), ("claude", ID), 0, None, b"x", None)
            .unwrap();
        let appended = sessions.stamp(ADA);
        assert_ne!(appended, put);
        // Nothing was added, so nothing changed.
        sessions
            .append(&ada(), ("claude", ID), 1, None, b"", None)
            .unwrap();
        assert_eq!(sessions.stamp(ADA), appended);

        // It is of this user alone.
        assert_eq!(sessions.stamp(ADA + 1), first);
        sessions.touch(ADA);
        assert_ne!(sessions.stamp(ADA), appended);
    }

    #[test]
    fn a_wait_ends_with_a_push_and_not_with_a_mark() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let (short, long) = (Duration::from_millis(20), Duration::from_secs(60));
        assert!(sessions.wait_for_push(short));
        append(&sessions, 0, b"x").unwrap();
        append(&sessions, 1, b"y").unwrap();
        // However many were sent, they are taken together.
        assert_eq!(
            sessions.take_changed(),
            BTreeMap::from([(ADA, one("claude", ID))])
        );
        assert!(!sessions.wait_for_push(short));

        sessions.mark_changed(ADA, ChangedSessions::Any);
        assert!(!sessions.wait_for_push(short));
        assert_eq!(
            sessions.take_changed(),
            BTreeMap::from([(ADA, ChangedSessions::Any)])
        );

        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| sessions.wait_for_push(long));
            append(&sessions, 2, b"z").unwrap();
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn a_cursor_is_kept_with_the_content_it_follows() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let cursor = Some("msg_1".to_string());
        let key = ("claude", ID);
        sessions
            .append(&ada(), key, 0, cursor.clone(), b"x", None)
            .unwrap();
        assert_eq!(held(&sessions).attrs.cursor, cursor);
        append(&sessions, 1, b"y").unwrap();
        assert_eq!(held(&sessions).attrs.cursor, cursor);
    }

    #[test]
    fn an_id_is_safe_and_is_of_one_session() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path());
        let put = |id: &str, session_type: &str| {
            let session_type = session_type.to_string();
            let attrs = Attrs {
                session_type,
                ..attrs()
            };
            sessions.put(&ada(), id, &attrs, false, None)
        };
        for (id, session_type) in [("../x", "claude"), ("x", "../claude"), ("", "claude")] {
            let result = put(id, session_type);
            assert!(matches!(result, Err(Error::Invalid(_))), "{id}");
        }
        let Err(Error::Invalid(reason)) = put(ID, "pi") else {
            panic!("the id is taken");
        };
        assert!(reason.contains("session of claude"), "{reason}");
        put(ID, "claude").unwrap();
    }
}
