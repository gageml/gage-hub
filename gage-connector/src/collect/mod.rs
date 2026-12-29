//! Collecting sessions: finding those of the coding agents on this
//! computer, and reading what is to be sent of them.
//!
//! There is a [`Collector`] for each agent. It gives each session an id,
//! and content in a format that has a name. The hub's indexer knows the
//! formats, and nothing of where sessions come from.
//!
//! A collector also reads the [`Summary`] of a session, which is what a
//! listing on this computer shows of it. A summary is never sent.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fmt::Debug;
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Sources};
use crate::error::guided;

mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
mod cursor;
pub mod gemini;
pub mod grok;
mod opencode;
pub mod pi;

/// What is at a path that changed.
#[derive(Debug, PartialEq)]
pub enum At<T> {
    /// This, and no other.
    One(T),
    /// None that the user has.
    Nothing,
    /// Any number, so all are to be looked at.
    Unknown,
}

impl<T> At<T> {
    fn and_then<U>(self, map: impl FnOnce(T) -> Option<U>) -> At<U> {
        match self {
            Self::One(one) => map(one).map_or(At::Nothing, At::One),
            Self::Nothing => At::Nothing,
            Self::Unknown => At::Unknown,
        }
    }
}

/// What is known of one coding agent and how it keeps its sessions.
pub trait Collector: Debug + Sync {
    /// The type of its sessions. This also names the agent in a source, as
    /// in `claude:/home/ada/.claude`.
    fn session_type(&self) -> &'static str;

    /// The layout of a session's content, as the server is told it.
    fn content_format(&self) -> &'static str;

    /// Where the agent keeps its files unless told otherwise, or `None`
    /// when the home directory is not known.
    fn default_root(&self) -> Option<PathBuf>;

    /// The sessions under `root`, in any order. There are none when it
    /// does not exist.
    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>>;

    /// The session under `root` that a change to `path` is one of, read
    /// without looking at the others. The default is for a collector whose
    /// sessions cannot be told by a path, such as those in one database.
    fn session_at(&self, _root: &Path, _path: &Path) -> anyhow::Result<At<Session>> {
        Ok(At::Unknown)
    }

    /// Whether anything of the agent is at `root`, which is so once it
    /// ran. The default is that `root` is there.
    fn is_present(&self, root: &Path) -> bool {
        root.exists()
    }

    /// The directory under which the sessions of `root` are written, which
    /// is watched for changes. It is `root` unless the agent keeps much
    /// else there.
    fn watched(&self, root: &Path) -> PathBuf {
        root.to_path_buf()
    }

    /// How the content of a session is read.
    fn content(&self, session: &Session) -> Content;

    /// The directory that the agent ran the session in, or `None` when the
    /// session does not say it yet.
    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        Ok(directory_in(&session.path)?)
    }

    /// What a listing shows of `session`, read from all of its content.
    fn summary(&self, session: &Session) -> anyhow::Result<Summary>;

    /// The name of a model as a listing shows it.
    fn model_name<'a>(&self, model: &'a str) -> &'a str {
        model
    }

    /// Remove the files of `session`. The default is that the collector
    /// does not delete sessions.
    fn delete(&self, _session: &Session) -> anyhow::Result<()> {
        bail!("{} does not delete sessions", self.session_type())
    }

    /// Move `session`, which is under `root`, to the project of the
    /// directory `project`, which is there, and record that directory as
    /// the one the session runs in. The default is that the collector does
    /// not move sessions.
    fn move_to(&self, _root: &Path, _session: &Session, _project: &Path) -> anyhow::Result<()> {
        bail!("{} does not move sessions", self.session_type())
    }

    /// Whether the agent has `session`, which is under `root`, open now.
    /// The default is that the collector cannot tell.
    fn is_open(&self, _root: &Path, _session: &Session) -> anyhow::Result<Open> {
        Ok(Open::Unknown(format!(
            "{} does not report whether a session is open",
            self.session_type()
        )))
    }
}

/// Whether an agent has a session open.
#[derive(Debug, PartialEq)]
pub enum Open {
    Yes,
    No,
    /// It cannot be told, for the reason given: the collector has no way
    /// to tell, or the agent runs where this computer cannot look.
    Unknown(String),
}

/// The name of the project of `directory`, as Claude Code makes it: every
/// character that is not a letter or a digit of ASCII is `-`.
pub fn project_of(directory: &Path) -> String {
    let directory = directory.to_string_lossy();
    directory.replace(|c: char| !c.is_ascii_alphanumeric(), "-")
}

/// What a listing shows of a session that only its content says.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// The title the agent or the user gave the session, otherwise the
    /// start of the first prompt.
    pub title: Option<String>,
    /// The model that answered first.
    pub model: Option<String>,
    /// How many messages the user and the model wrote, with tool calls and
    /// their results.
    pub messages: u64,
    /// Whether the session has no prompt and no response.
    pub is_empty: bool,
}

/// How many characters of a prompt make a title.
const TITLE_CHARS: usize = 60;

/// A title from a prompt: its first line that is not blank, cut to
/// [`TITLE_CHARS`] characters.
fn title_of(prompt: &str) -> Option<String> {
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.chars().count() <= TITLE_CHARS {
        return Some(line.to_string());
    }
    let cut: String = line.chars().take(TITLE_CHARS).collect();
    Some(format!("{}...", cut.trim_end()))
}

/// Give `read` each line of the session file at `path` that is written to
/// its end.
fn each_line(path: &Path, mut read: impl FnMut(&[u8])) -> io::Result<()> {
    let mut lines = open(path)?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 || !line.ends_with(b"\n") {
            return Ok(());
        }
        read(&line);
    }
}

/// What ends the name of a session file that the agent compressed.
const COMPRESSED: &str = ".zst";

/// Whether the session file at `path` is one that the agent compressed.
pub fn is_compressed(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| name.ends_with(COMPRESSED))
}

/// The content of the compressed session file at `path`, as it was before
/// the agent compressed it.
pub fn decompressed(path: &Path) -> io::Result<impl Read + use<>> {
    zstd::Decoder::new(File::open(path)?)
}

/// The content of the session file at `path`, compressed or not.
fn open(path: &Path) -> io::Result<Box<dyn BufRead>> {
    Ok(if is_compressed(path) {
        Box::new(BufReader::new(decompressed(path)?))
    } else {
        Box::new(BufReader::new(File::open(path)?))
    })
}

/// How large the content of each compressed file is, with the time and the
/// size of the file that it was read from. The sources are looked through
/// every few seconds, and to tell the size is to read all of the file.
type Sizes = HashMap<PathBuf, (SystemTime, u64, u64)>;

static SIZES: LazyLock<Mutex<Sizes>> = LazyLock::new(Mutex::default);

/// The size of the content of the compressed session file at `path`, which
/// has `metadata`.
pub fn decompressed_size(path: &Path, metadata: &Metadata) -> io::Result<u64> {
    let key = (metadata.modified()?, metadata.len());
    if let Some((modified, len, size)) = SIZES.lock().expect("no holder panics").get(path)
        && (*modified, *len) == key
    {
        return Ok(*size);
    }
    let size = io::copy(&mut decompressed(path)?, &mut io::sink())?;
    SIZES
        .lock()
        .expect("no holder panics")
        .insert(path.to_path_buf(), (key.0, key.1, size));
    Ok(size)
}

/// The content of a session, by how it grows.
pub enum Content {
    /// A file that the agent only adds to.
    File(PathBuf),
    /// A file that the agent compressed, and adds no more to. Its content
    /// is what the file was before, and is sent as that.
    Compressed(PathBuf),
    /// Records that are made from what the agent keeps.
    Records(Box<dyn Records>),
}

/// Content that the collector makes itself. A record is never sent again
/// once the server has it.
pub trait Records {
    /// The records that follow the one that `cursor` names, or all of them.
    fn after(&self, cursor: Option<&str>) -> anyhow::Result<Batch>;
}

#[derive(Debug, Default, PartialEq)]
pub struct Batch {
    pub records: Vec<Record>,
    /// Whether a record was left out because it is not finished. It can
    /// become finished by the passing of time alone, with no change to the
    /// session.
    pub is_waiting: bool,
}

#[derive(Debug, PartialEq)]
pub struct Record {
    pub bytes: Vec<u8>,
    /// Names this record in a later call of [`Records::after`].
    pub cursor: String,
}

/// The collectors, in the order their sources are listed.
const COLLECTORS: [&dyn Collector; 9] = [
    &claude::Claude,
    &codex::Codex,
    &grok::Grok,
    &gemini::Gemini,
    &cursor::Cursor,
    &copilot::Copilot,
    &opencode::OpenCode,
    &pi::Pi,
    &antigravity::Antigravity,
];

/// A place where sessions are found.
#[derive(Debug)]
pub struct Source {
    /// The name the user knows the source by: the agent's own for its
    /// default location, otherwise the one the config gives.
    pub name: String,
    pub collector: &'static dyn Collector,
    pub root: PathBuf,
}

/// One session, as it is found.
#[derive(Debug, PartialEq)]
pub struct Session {
    /// The agent's own id when that is unique. A name that a user chose can
    /// be used again, so the id then also has the time the session was
    /// created, which never changes.
    pub id: String,
    /// What the agent calls the session.
    pub native_id: String,
    /// The directory of the project, as a name.
    pub project: String,
    /// The file that holds the session, alone or with others.
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

impl Source {
    /// The source as it is spelled in the config, such as
    /// `claude:/home/ada/.claude`.
    pub fn url(&self) -> String {
        format!("{}:{}", self.collector.session_type(), self.root.display())
    }

    /// The directory to watch for changes to the sessions of this source.
    pub fn watched(&self) -> PathBuf {
        self.collector.watched(&self.root)
    }

    /// The sessions at this source, the latest modified first.
    pub fn sessions(&self) -> anyhow::Result<Vec<Session>> {
        let mut sessions = self.collector.sessions(&self.root)?;
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
        Ok(sessions)
    }

    /// The session here that a change to `path` is one of.
    pub fn session_at(&self, path: &Path) -> anyhow::Result<At<Session>> {
        self.collector.session_at(&self.root, path)
    }

    pub fn content(&self, session: &Session) -> Content {
        self.collector.content(session)
    }

    pub fn delete(&self, session: &Session) -> anyhow::Result<()> {
        self.collector.delete(session)
    }

    pub fn move_to(&self, session: &Session, project: &Path) -> anyhow::Result<()> {
        self.collector.move_to(&self.root, session, project)
    }

    pub fn is_open(&self, session: &Session) -> anyhow::Result<Open> {
        self.collector.is_open(&self.root, session)
    }

    /// Whether the agent ran here, which is so for most once anything is
    /// at the root.
    pub fn is_present(&self) -> bool {
        self.collector.is_present(&self.root)
    }

    /// The directory that the agent ran `session` in. It is read again
    /// only when the session has changed, since the sources are looked
    /// through every few seconds.
    pub fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        let key = (session.path.clone(), session.native_id.clone());
        let known = DIRECTORIES
            .lock()
            .expect("no holder panics")
            .get(&key)
            .cloned();
        match known {
            Some((_, Some(directory))) => return Ok(Some(directory)),
            Some((size, None)) if size == session.size => return Ok(None),
            _ => {}
        }
        let directory = self.collector.directory(session)?;
        DIRECTORIES
            .lock()
            .expect("no holder panics")
            .insert(key, (session.size, directory.clone()));
        Ok(directory)
    }
}

/// The directory of each session, by its file and its id, and the size
/// that the session had when it was read.
type Directories = HashMap<(PathBuf, String), (u64, Option<PathBuf>)>;

static DIRECTORIES: LazyLock<Mutex<Directories>> = LazyLock::new(Mutex::default);

/// The directories whose sessions are copied, as the config names them.
#[derive(Debug, Default)]
pub struct Places {
    include: Vec<PathBuf>,
    exclude: Vec<PathBuf>,
    /// The projects that were selected, each a directory by itself.
    projects: Vec<PathBuf>,
}

impl Places {
    pub fn new(config: &Config) -> Self {
        let paths = |names: &[String]| names.iter().map(|name| expand_home(name)).collect();
        Self {
            include: paths(&config.connect.include),
            exclude: paths(&config.connect.exclude),
            projects: paths(&config.connect.projects),
        }
    }

    /// Whether the config names any directory. Every session is copied
    /// when it names none.
    pub fn is_limited(&self) -> bool {
        !self.include.is_empty() || !self.exclude.is_empty() || !self.projects.is_empty()
    }

    /// Whether `session` is one to copy. One whose directory is not known
    /// is not, since it may be one that the user left out.
    pub fn has(&self, source: &Source, session: &Session) -> bool {
        if !self.is_limited() {
            return true;
        }
        matches!(source.directory(session), Ok(Some(directory)) if self.has_directory(&directory))
    }

    /// Whether the sessions that ran in `directory` are copied.
    pub fn has_directory(&self, directory: &Path) -> bool {
        let is_in = |places: &[PathBuf]| places.iter().any(|place| directory.starts_with(place));
        // A project is its own directory, and takes in none below it.
        let is_project = self.projects.is_empty() || self.projects.iter().any(|p| p == directory);
        is_project && !is_in(&self.exclude) && (self.include.is_empty() || is_in(&self.include))
    }
}

/// How many records of a session file are read to find its directory.
/// Claude Code writes a few that do not say it before the first that does.
const DIRECTORY_WITHIN: usize = 200;

/// A record of a session file, as far as it says the directory: Claude Code
/// and Pi have it in the record, and Codex in its `payload`. Grok has it in
/// the name of a directory, and OpenCode in its database.
#[derive(Deserialize)]
struct Located {
    cwd: Option<PathBuf>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    cwd: Option<PathBuf>,
}

/// The directory that the first records of the session file at `path` say
/// the agent ran in.
fn directory_in(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut lines = open(path)?;
    let mut line = Vec::new();
    for _ in 0..DIRECTORY_WITHIN {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // A record of another shape, or one that is not written to its end
        let Ok(record) = serde_json::from_slice::<Located>(&line) else {
            continue;
        };
        let directory = record.cwd.or(record.payload.and_then(|p| p.cwd));
        if directory.is_some() {
            return Ok(directory);
        }
    }
    Ok(None)
}

/// The known sources: each agent at its default location, then those the
/// config names. A location already listed is not listed again. The second
/// list holds the config's sources that this client cannot read.
pub fn known(config: &Config) -> (Vec<Source>, Vec<String>) {
    let mut sources: Vec<Source> = Vec::new();
    let mut unknown = Vec::new();
    for collector in COLLECTORS {
        if let Some(root) = collector.default_root() {
            sources.push(Source {
                name: collector.session_type().to_string(),
                collector,
                root,
            });
        }
    }
    for (name, value) in &config.source {
        let (session_type, path) = value.split_once(':').unwrap_or((value, ""));
        let found = COLLECTORS
            .into_iter()
            .find(|c| c.session_type() == session_type);
        let Some(collector) = found else {
            unknown.push(format!("{name} ({value})"));
            continue;
        };
        let root = match path {
            "" => collector.default_root(),
            path => Some(expand_home(path)),
        };
        if let Some(root) = root
            && !sources
                .iter()
                .any(|s| s.collector.session_type() == session_type && s.root == root)
        {
            sources.push(Source {
                name: name.clone(),
                collector,
                root,
            });
        }
    }
    (sources, unknown)
}

/// The name under `source` in the config of the source that a command reads
/// when it is given none.
pub const DEFAULT: &str = "default";

/// The types of session, each also the source at the default location of
/// its agent.
pub fn schemes() -> Vec<&'static str> {
    COLLECTORS.iter().map(|c| c.session_type()).collect()
}

/// The source that `spec` names: a name under `source` in the config, a
/// scheme alone for the default location of its agent, or `SCHEME:PATH`. A
/// name is looked up before a scheme. With no `spec` it is the source named
/// [`DEFAULT`], otherwise the only one that is present.
pub fn resolve(config: &Config, spec: Option<&str>) -> anyhow::Result<Source> {
    let Some(spec) = spec else {
        if config.source.contains_key(DEFAULT) {
            return resolve(config, Some(DEFAULT));
        }
        let (sources, _) = known(config);
        return only(sources.into_iter().filter(Source::is_present));
    };
    let value = config.source.get(spec).map_or(spec, String::as_str);
    let (scheme, path) = value.split_once(':').unwrap_or((value, ""));
    let Some(collector) = COLLECTORS.into_iter().find(|c| c.session_type() == scheme) else {
        let message = match config.source.get(spec) {
            Some(value) => format!("source.{spec} is '{value}', which is not a source"),
            None => format!("no source '{spec}'"),
        };
        return Err(guided(message, "Use 'gage source list' to show sources."));
    };
    let root = match path {
        "" => collector
            .default_root()
            .ok_or_else(|| anyhow!("the home directory is not known"))?,
        path => expand_home(path),
    };
    Ok(Source {
        name: spec.to_string(),
        collector,
        root,
    })
}

/// The one source of `present`, which a command reads when it is given none
/// and the config names no default.
fn only(mut present: impl Iterator<Item = Source>) -> anyhow::Result<Source> {
    match (present.next(), present.next()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(guided(
            "no sessions on this computer",
            "Use --source to name a source.",
        )),
        (Some(first), Some(second)) => {
            let sources: Vec<_> = [first, second].into_iter().chain(present).collect();
            let names: Vec<_> = sources.iter().map(|s| s.name.as_str()).collect();
            Err(guided(
                format!("--source required (available: {})", names.join(", ")),
                "Run 'gage source default <SOURCE>' to set the default source.",
            ))
        }
    }
}

/// A session that is one file, at `<root>/<sessions>/<project>/<file>`.
struct SessionFile {
    path: PathBuf,
    /// The name of the directory that the file is in.
    project: String,
    /// The name of the file without `.jsonl`.
    stem: String,
    size: u64,
    modified: SystemTime,
}

/// The files that may be sessions in the project directories in `dir`.
fn session_files(dir: &Path) -> io::Result<Vec<SessionFile>> {
    let mut files = Vec::new();
    for project in entries(dir)? {
        let project_name = project.file_name().to_string_lossy().into_owned();
        if is_of_gage(&project_name) || !project.path().is_dir() {
            continue;
        }
        for file in entries(&project.path())? {
            files.extend(session_file(&project_name, file.path())?);
        }
    }
    Ok(files)
}

/// Gage runs its own agents in projects named this way. Their sessions are
/// not the user's.
fn is_of_gage(project_name: &str) -> bool {
    project_name.contains("--gage-tmp-")
}

/// The file at `path`, when it may be a session. One that was removed since
/// its name was read is none.
fn session_file(project_name: &str, path: PathBuf) -> io::Result<Option<SessionFile>> {
    let name = path.file_name().and_then(|name| name.to_str());
    let Some(stem) = name.and_then(|name| name.strip_suffix(".jsonl")) else {
        return Ok(None);
    };
    let metadata = match fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(SessionFile {
        project: project_name.to_string(),
        stem: stem.to_string(),
        size: metadata.len(),
        modified: metadata.modified()?,
        path,
    }))
}

/// The one of [`session_files`] of `dir` that a change to `path` is one of.
fn session_file_at(dir: &Path, path: &Path) -> io::Result<At<SessionFile>> {
    let names = match names_within(dir, path) {
        At::One(names) => names,
        At::Nothing => return Ok(At::Nothing),
        At::Unknown => return Ok(At::Unknown),
    };
    Ok(match names.as_slice() {
        [project, ..] if is_of_gage(project) => At::Nothing,
        // A project that was made or moved here can have sessions already.
        [_] => At::Unknown,
        [project, _] => session_file(project, path.to_path_buf())?.map_or(At::Nothing, At::One),
        _ => At::Nothing,
    })
}

/// The names on the way from `dir` to `path`. It is not known what changed
/// in `dir` when that is `dir` itself or a directory that it is in.
fn names_within(dir: &Path, path: &Path) -> At<Vec<String>> {
    if dir.starts_with(path) {
        return At::Unknown;
    }
    path.strip_prefix(dir).map_or(At::Nothing, |within| {
        let names = within
            .iter()
            .map(|name| name.to_string_lossy().into_owned());
        At::One(names.collect())
    })
}

fn entries(dir: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(dir) {
        Ok(entries) => entries.collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The directory that the environment variable `var` names, otherwise `dir`
/// in the home directory.
fn root_of(var: &str, dir: &str) -> Option<PathBuf> {
    set(var).map(PathBuf::from).or_else(|| in_home(dir))
}

fn in_home(dir: &str) -> Option<PathBuf> {
    Some(env::home_dir()?.join(dir))
}

fn set(var: &str) -> Option<OsString> {
    env::var_os(var).filter(|v| !v.is_empty())
}

/// `path` with the home directory for a leading `~/`.
pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// A session and the source it was found at.
#[derive(Debug)]
pub struct Found<'a> {
    pub source: &'a Source,
    pub session: Session,
}

/// Those of `found` that were modified in the `days` before `now`, the
/// latest modified first, and no more than `limit`.
pub fn select(
    mut found: Vec<Found>,
    now: SystemTime,
    days: Option<u32>,
    limit: Option<usize>,
) -> Vec<Found> {
    if let Some(since) = days.and_then(|days| now.checked_sub(DAY * days)) {
        found.retain(|f| f.session.modified >= since);
    }
    found.sort_by_key(|f| Reverse(f.session.modified));
    found.truncate(limit.unwrap_or(usize::MAX));
    found
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The sources the user calls `names`. When there are none, those that the
/// config chooses, which can be no source at all.
pub fn sources_named(config: &Config, names: &[String]) -> anyhow::Result<Vec<Source>> {
    let (mut sources, _) = known(config);
    let chosen = match names {
        [] => config.connect.sources.clone(),
        names => Sources::Named(names.to_vec()),
    };
    let names = chosen.names();
    if let Some(name) = names.iter().find(|n| sources.iter().all(|s| s.name != **n)) {
        return Err(guided(
            format!("no source '{name}'"),
            "Use 'gage source list' to show sources.",
        ));
    }
    sources.retain(|s| chosen.has(&s.name));
    Ok(sources)
}

/// The sources that the config chose in setup and that are not known here,
/// as when they are of an agent that this program does not read yet.
pub fn unread(config: &Config) -> Vec<String> {
    let (sources, _) = known(config);
    let chosen = config.connect.sources.names().iter();
    let unknown = chosen.filter(|name| sources.iter().all(|s| s.name != **name));
    unknown.cloned().collect()
}

/// What the user calls the agent that a source is named for.
pub fn label(name: &str) -> &str {
    match name {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "grok" => "Grok Build",
        "gemini" => "Gemini CLI",
        "cursor" => "Cursor",
        "copilot" => "Copilot",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "antigravity" => "Antigravity",
        name => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    fn write(root: &Path, path: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "{}\n").unwrap();
    }

    #[test]
    fn a_source_is_a_name_in_the_config_a_scheme_or_a_scheme_and_a_path() {
        let mut config = Config::default();
        let location = |spec: &str| {
            let source = resolve(&config, Some(spec)).unwrap();
            (source.collector.session_type(), source.root)
        };
        assert_eq!(location("pi:/srv/pi"), ("pi", PathBuf::from("/srv/pi")));
        assert_eq!(location("codex").0, "codex");
        let refusal = resolve(&config, Some("/srv/pi")).unwrap_err().to_string();
        assert_eq!(refusal, "no source '/srv/pi'");

        // A name is looked up before a scheme, and the default is a name
        let mut name = |name: &str, source: &str| {
            config.source.insert(name.to_string(), source.to_string());
        };
        name("work", "claude:/srv/work");
        name("pi", "pi:/srv/other");
        name(DEFAULT, "codex:/srv/codex");
        let location = |spec: Option<&str>| {
            let source = resolve(&config, spec).unwrap();
            (source.collector.session_type(), source.root)
        };
        assert_eq!(
            location(Some("work")),
            ("claude", PathBuf::from("/srv/work"))
        );
        assert_eq!(location(Some("pi")), ("pi", PathBuf::from("/srv/other")));
        assert_eq!(location(None), ("codex", PathBuf::from("/srv/codex")));
    }

    #[test]
    fn with_no_default_the_source_is_the_only_one_there_is() {
        let sources = |names: &[&str]| {
            let named = |name: &&str| source(name, Path::new("/srv"));
            names.iter().map(named).collect::<Vec<_>>().into_iter()
        };
        assert_eq!(only(sources(&["pi"])).unwrap().name, "pi");
        let none = only(sources(&[])).unwrap_err();
        assert_eq!(none.to_string(), "no sessions on this computer");
        let many = only(sources(&["claude", "codex", "pi"])).unwrap_err();
        assert_eq!(
            many.to_string(),
            "--source required (available: claude, codex, pi)"
        );
        let guidance = crate::error::guidance(&many).unwrap();
        assert!(guidance.contains("'gage source default <SOURCE>'"));
    }

    #[test]
    fn a_codex_summary_counts_the_conversation_and_takes_the_first_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let lines = [
            r#"{"type":"session_meta","payload":{"cwd":"/home/ada"}}"#,
            r#"{"type":"turn_context","payload":{"model":"gpt-x"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":"rules"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"\nFix it\nnow"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Fix it"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","output":"ok"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]}}"#,
            "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assist",
        ];
        fs::write(&path, lines.join("\n")).unwrap();
        let session = |path: PathBuf| Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path,
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        };
        let summary = codex::Codex.summary(&session(path.clone())).unwrap();
        let expected = Summary {
            title: Some("Fix it".to_string()),
            model: Some("gpt-x".to_string()),
            messages: 5,
            is_empty: false,
        };
        assert_eq!(summary, expected);

        fs::write(&path, format!("{}\n", lines.first().unwrap())).unwrap();
        assert!(codex::Codex.summary(&session(path)).unwrap().is_empty);
    }

    #[test]
    fn a_pi_summary_takes_the_name_of_the_session_before_its_first_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let lines = [
            r#"{"type":"session","id":"x","version":3,"cwd":"/home/ada"}"#,
            r#"{"type":"model_change","modelId":"chosen"}"#,
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"Hello there"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","model":"answered","content":[]}}"#,
            r#"{"type":"message","message":{"role":"toolResult","content":"ok"}}"#,
        ];
        let named = r#"{"type":"session_info","name":" Greeting "}"#;
        let session = Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path: path.clone(),
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        };
        fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let summary = pi::Pi.summary(&session).unwrap();
        let expected = Summary {
            title: Some("Hello there".to_string()),
            model: Some("answered".to_string()),
            messages: 3,
            is_empty: false,
        };
        assert_eq!(summary, expected);

        fs::write(&path, format!("{}\n{named}\n", lines.join("\n"))).unwrap();
        let title = pi::Pi.summary(&session).unwrap().title;
        assert_eq!(title.as_deref(), Some("Greeting"));
    }

    #[test]
    fn a_title_from_a_prompt_is_its_first_line_and_no_longer_than_the_limit() {
        assert_eq!(title_of("\n  Fix it \nnow").as_deref(), Some("Fix it"));
        assert_eq!(title_of(" \n"), None);
        let long = "word ".repeat(20);
        let title = title_of(&long).unwrap();
        assert_eq!(title.chars().count(), TITLE_CHARS - 1 + 3);
        assert!(title.ends_with("word..."), "{title}");
    }

    #[test]
    fn only_claude_session_files_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, &format!("projects/-home-ada/{ID}.jsonl"));
        write(root, "projects/-home-ada/notes.jsonl");
        write(root, &format!("projects/-home-ada/{ID}.txt"));
        write(
            root,
            &format!("projects/-home-ada/{ID}/subagents/agent-1.jsonl"),
        );
        write(
            root,
            &format!("projects/-home-ada--gage-tmp-1-cwd/{ID}.jsonl"),
        );
        write(root, &format!("{ID}.jsonl"));
        let sessions = claude::Claude.sessions(root).unwrap();
        let [session] = sessions.as_slice() else {
            panic!("{sessions:?}");
        };
        assert_eq!(session.id, ID);
        assert_eq!(session.project, "-home-ada");
        assert_eq!(session.size, 3);
        let Content::File(path) = claude::Claude.content(session) else {
            panic!("a Claude session is a file");
        };
        assert_eq!(path, root.join(format!("projects/-home-ada/{ID}.jsonl")));
    }

    #[test]
    fn a_path_that_changed_gives_the_session_that_is_listed() {
        const PLAIN: &str = "rollout-2026-12-16T15-23-22-";
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let codex = format!("sessions/2026/12/16/{PLAIN}{ID}.jsonl");
        let paths = [
            ("claude", format!("projects/-home-ada/{ID}.jsonl")),
            ("codex", codex.clone()),
            (
                "pi",
                format!("sessions/-p-/2026-11-20T07-51-20-097Z_{ID}.jsonl"),
            ),
        ];
        for (session_type, path) in &paths {
            let root = root.join(session_type);
            write(&root, path);
            fs::write(root.join(path), "{}\n").unwrap();
            let source = source(session_type, &root);
            let [session] = <[Session; 1]>::try_from(source.sessions().unwrap()).unwrap();
            let at = |path: &str| source.session_at(&root.join(path)).unwrap();
            assert_eq!(at(path), At::One(session), "{path}");

            let (project, _) = path.rsplit_once('/').unwrap();
            let (top, _) = path.split_once('/').unwrap();
            for path in [project, top, ""] {
                assert_eq!(at(path), At::Unknown, "{session_type} {path:?}");
            }
            let beside = format!("{project}/{ID}/subagents/agent-1.jsonl");
            write(&root, &beside);
            write(&root, "history.jsonl");
            let gone = path.replace("1", "2");
            for path in [&beside, "history.jsonl", &gone, &format!("{path}.tmp")] {
                assert_eq!(at(path), At::Nothing, "{session_type} {path:?}");
            }
        }

        let gage = format!("projects/-home-ada--gage-tmp-1-cwd/{ID}.jsonl");
        let root = root.join("claude");
        write(&root, &gage);
        let at = source("claude", &root).session_at(&root.join(gage));
        assert_eq!(at.unwrap(), At::Nothing);

        let database = source("opencode", &root);
        for (path, expected) in [("opencode.db-wal", At::Unknown), ("log/a.log", At::Nothing)] {
            assert_eq!(database.session_at(&root.join(path)).unwrap(), expected);
        }
    }

    /// A source of the collector for `session_type` at `root`.
    fn source(session_type: &str, root: &Path) -> Source {
        let collector = COLLECTORS
            .into_iter()
            .find(|c| c.session_type() == session_type)
            .unwrap();
        Source {
            name: session_type.to_string(),
            collector,
            root: root.to_path_buf(),
        }
    }

    fn places(include: &[&str], exclude: &[&str]) -> Places {
        let mut config = Config::default();
        config.connect.include = include.iter().map(|s| s.to_string()).collect();
        config.connect.exclude = exclude.iter().map(|s| s.to_string()).collect();
        Places::new(&config)
    }

    #[test]
    fn the_directory_of_a_session_is_read_from_its_first_records() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |path: &str, content: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        put(
            &format!("claude/projects/-home-ada-work/{ID}.jsonl"),
            "{\"type\":\"session-owner\"}\nnot json\n{\"type\":\"user\",\"cwd\":\"/home/ada/work\"}\n",
        );
        put(
            &format!("pi/sessions/--home-ada--/2026-11-20T07-51-20-097Z_{ID}.jsonl"),
            "{\"type\":\"session\",\"cwd\":\"/home/ada\"}\n",
        );
        put(
            &format!("codex/sessions/2026/12/16/rollout-2026-12-16T15-23-22-{ID}.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/srv/app\"}}\n",
        );
        put(
            &format!("grok/sessions/%2Fsrv%2Fmy%20app/{ID}/updates.jsonl"),
            "{}\n",
        );
        for (agent, directory) in [
            ("claude", "/home/ada/work"),
            ("pi", "/home/ada"),
            ("codex", "/srv/app"),
            ("grok", "/srv/my app"),
        ] {
            let source = source(agent, &root.join(agent));
            let session = source.sessions().unwrap().remove(0);
            let found = source.directory(&session).unwrap();
            assert_eq!(found, Some(PathBuf::from(directory)), "{agent}");
        }
    }

    #[test]
    fn a_session_is_copied_when_its_directory_is_included_and_not_excluded() {
        let has = |places: &Places, directory: &str| places.has_directory(Path::new(directory));
        let all = places(&[], &[]);
        assert!(!all.is_limited());

        let only = places(&["/home/ada/oss"], &[]);
        assert!(has(&only, "/home/ada/oss"));
        assert!(has(&only, "/home/ada/oss/gage/src"));
        assert!(!has(&only, "/home/ada/oss-private"));
        assert!(!has(&only, "/home/ada"));

        let not = places(&[], &["/home/ada/client"]);
        assert!(has(&not, "/home/ada/oss"));
        assert!(!has(&not, "/home/ada/client/app"));

        let both = places(&["/home/ada"], &["/home/ada/client/"]);
        assert!(has(&both, "/home/ada/oss"));
        assert!(!has(&both, "/home/ada/client"));
        assert!(!has(&both, "/srv"));
    }

    #[test]
    fn a_project_is_its_own_directory_and_none_below_it() {
        let mut config = Config::default();
        config.connect.projects = vec!["/home/ada".to_string(), "/home/ada/app".to_string()];
        let places = Places::new(&config);
        assert!(places.is_limited());
        let has = |directory: &str| places.has_directory(Path::new(directory));
        assert!(has("/home/ada"));
        assert!(has("/home/ada/app"));
        assert!(!has("/home/ada/other"));
        assert!(!has("/home/ada/app/src"));
    }

    #[test]
    fn a_session_with_no_known_directory_is_copied_only_when_no_directory_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = format!("projects/-home-ada/{ID}.jsonl");
        write(dir.path(), &path);
        let source = source("claude", dir.path());
        let session = source.sessions().unwrap().remove(0);
        assert!(places(&[], &[]).has(&source, &session));
        assert!(!places(&[], &["/home/ada/client"]).has(&source, &session));

        // The session says its directory once the agent has written more
        fs::write(dir.path().join(&path), "{}\n{\"cwd\":\"/home/ada\"}\n").unwrap();
        let session = source.sessions().unwrap().remove(0);
        assert!(places(&[], &["/home/ada/client"]).has(&source, &session));
        assert!(!places(&["/srv"], &[]).has(&source, &session));
    }

    #[test]
    fn a_name_the_user_chose_for_a_pi_session_is_made_unique_by_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let times = ["2026-11-20T07-51-20-097Z", "2026-11-21T00-00-00-000Z"];
        let [first, second] = times;
        for (project, file) in [
            ("--a--", format!("{first}_{ID}")),
            ("--a--", format!("{first}_my review")),
            ("--b--", format!("{second}_my review")),
            ("--b--", "other".to_string()),
        ] {
            write(dir.path(), &format!("sessions/{project}/{file}.jsonl"));
        }
        let mut sessions = pi::Pi.sessions(dir.path()).unwrap();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<_> = sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                ID,
                &format!("my-review-{first}"),
                &format!("my-review-{second}")
            ]
        );
        for session in &sessions {
            let Content::File(path) = pi::Pi.content(session) else {
                panic!("a Pi session is a file");
            };
            assert!(path.exists(), "{}", path.display());
        }
        assert_eq!(sessions.last().unwrap().native_id, "my review");
    }

    #[test]
    fn only_codex_sessions_that_a_person_started_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let id = |n: u32| format!("01a280bd-094b-7f20-911b-9ceeda8610c{n}");
        let write_bytes = |name: &str, content: &[u8]| {
            let path = dir.path().join("sessions/2026/12/16").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        };
        let write = |name: &str, content: &str| write_bytes(name, content.as_bytes());
        let compressed = |content: &str| zstd::encode_all(content.as_bytes(), 0).unwrap();
        let file = |n: u32| format!("rollout-2026-12-16T15-23-22-{}.jsonl", id(n));
        let first = |source: &str| {
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"cwd\":\"/home/ada/my_app\"{source}}}}}\n"
            )
        };
        let by_user = first(",\"thread_source\":\"user\"");
        let user_path = write(&file(1), &by_user);
        write(&file(2), &first(""));
        let by_agent = first(",\"thread_source\":\"subagent\"");
        write(&file(3), &by_agent);
        let unfinished = write(&file(4), by_user.trim_end());
        // Compressed: one alone, one beside the file it was made from, one
        // of a sub-agent, and one that is not whole
        let zst = |n: u32| format!("{}.zst", file(n));
        let compressed_path = write_bytes(&zst(5), &compressed(&by_user));
        write_bytes(&zst(1), &compressed(&by_user));
        write_bytes(&zst(7), &compressed(&by_agent));
        write_bytes(&zst(8), &compressed(&by_user)[..10]);
        write("rollout-2026-12-16T15-23-22-notes.jsonl", &by_user);
        write(&format!("{}.jsonl", id(6)), &by_user);

        let found = || {
            let mut sessions = codex::Codex.sessions(dir.path()).unwrap();
            sessions.sort_by(|a, b| a.id.cmp(&b.id));
            sessions
        };
        let sessions = found();
        let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, [id(1), id(2), id(5)]);
        assert_eq!(sessions[0].project, "-home-ada-my-app");
        assert_eq!(sessions[0].path, user_path);

        // A compressed session is as large as its content, and is read
        let of_compressed = &sessions[2];
        assert_eq!(of_compressed.path, compressed_path);
        assert_eq!(of_compressed.size, by_user.len() as u64);
        assert_eq!(of_compressed.project, "-home-ada-my-app");
        let directory = codex::Codex.directory(of_compressed).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my_app")));
        assert!(codex::Codex.summary(of_compressed).unwrap().is_empty);
        let content = codex::Codex.content(of_compressed);
        assert!(matches!(content, Content::Compressed(path) if path == compressed_path));

        fs::write(unfinished, &by_user).unwrap();
        assert_eq!(found().len(), 4);
    }

    #[test]
    fn a_source_with_no_directory_has_no_sessions() {
        let dir = tempfile::tempdir().unwrap();
        for collector in COLLECTORS {
            let sessions = collector.sessions(&dir.path().join("none")).unwrap();
            assert_eq!(sessions, []);
        }
    }

    #[test]
    fn config_sources_follow_the_defaults_without_repeats() {
        let config: Config = toml::from_str(
            "[source]\ndefault = \"claude:\"\nwork = \"claude:/srv/claude\"\nold = \"other:/srv/other\"\n",
        )
        .unwrap();
        let (sources, unknown) = known(&config);
        let names: Vec<_> = sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "claude",
                "codex",
                "grok",
                "gemini",
                "cursor",
                "copilot",
                "opencode",
                "pi",
                "antigravity",
                "work"
            ]
        );
        assert_eq!(sources.last().unwrap().root, Path::new("/srv/claude"));
        assert_eq!(unknown, ["old (other:/srv/other)"]);
    }

    fn found<'a>(source: &'a Source, id: &str, modified: SystemTime) -> Found<'a> {
        Found {
            source,
            session: Session {
                id: id.to_string(),
                native_id: id.to_string(),
                project: "p".to_string(),
                path: PathBuf::new(),
                size: 1,
                modified,
            },
        }
    }

    #[test]
    fn a_selection_is_by_days_and_then_by_number() {
        let (now, source) = (SystemTime::now(), known(&Config::default()).0.remove(0));
        let select = |days, limit| {
            let found = [7, 0, 30, 2]
                .into_iter()
                .map(|days| found(&source, &days.to_string(), now - DAY * days))
                .collect();
            let chosen = select(found, now, days, limit);
            let ids = chosen.iter().map(|f| f.session.id.clone());
            ids.collect::<Vec<_>>()
        };
        assert_eq!(select(None, None), ["0", "2", "7", "30"]);
        assert_eq!(select(Some(7), None), ["0", "2", "7"]);
        assert_eq!(select(Some(1), None), ["0"]);
        assert_eq!(select(None, Some(2)), ["0", "2"]);
        assert_eq!(select(Some(7), Some(1)), ["0"]);
        // Further back than the clock goes is every session
        assert_eq!(select(Some(u32::MAX), None), ["0", "2", "7", "30"]);
    }

    #[test]
    fn a_source_that_is_not_known_is_refused() {
        let names = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|n| n.to_string()).collect();
            sources_named(&Config::default(), &names)
                .map(|sources| sources.into_iter().map(|s| s.name).collect::<Vec<_>>())
        };
        assert_eq!(
            names(&[]).unwrap(),
            [
                "claude",
                "codex",
                "grok",
                "gemini",
                "cursor",
                "copilot",
                "opencode",
                "pi",
                "antigravity"
            ]
        );
        assert_eq!(names(&["pi"]).unwrap(), ["pi"]);
        assert!(names(&["pi", "other"]).is_err());

        let mut config = Config::default();
        config.connect.sources = Sources::Named(vec!["pi".to_string()]);
        let chosen = |names: &[String]| sources_named(&config, names).unwrap().remove(0).name;
        assert_eq!(chosen(&[]), "pi");
        assert_eq!(chosen(&["claude".to_string()]), "claude");

        // An empty list is no source, and not all of them
        config.connect.sources = Sources::Named(Vec::new());
        assert!(sources_named(&config, &[]).unwrap().is_empty());
        let named = sources_named(&config, &["claude".to_string()]).unwrap();
        assert_eq!(named.len(), 1);
    }
}
