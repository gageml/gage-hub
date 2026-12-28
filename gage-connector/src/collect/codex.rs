//! The collector of Codex sessions, each a file at
//! `sessions/<year>/<month>/<day>/rollout-<time>-<uuid>.jsonl`.
//!
//! The first record of a file says what started the session and in which
//! directory. Codex compresses a session that it no longer adds to, which
//! gives the file `.zst` after its name. Such a file is read as what it
//! was before. Files that Codex archived are not read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde_json::Value;

use crate::wire::is_uuid;

use super::{
    At, Collector, Content, Session, Summary, decompressed_size, each_line, entries, is_compressed,
    names_within, open, project_of, root_of, title_of,
};

/// How many directories are between `sessions` and a file.
const DEPTH: usize = 3;

/// The length of a time such as `2026-12-16T15-23-22`.
const TIME_LEN: usize = 19;

#[derive(Debug)]
pub struct Codex;

impl Collector for Codex {
    fn session_type(&self) -> &'static str {
        "codex"
    }

    fn content_format(&self) -> &'static str {
        "codex-rollout 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        root_of("CODEX_HOME", ".codex")
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut sessions = Vec::new();
        collect(&root.join("sessions"), DEPTH, &mut sessions)?;
        // Both files are there while Codex compresses a session.
        let is_plain = |session: &&Session| !is_compressed(&session.path);
        let plain: HashSet<String> = sessions.iter().filter(is_plain).map(id_of).collect();
        sessions.retain(|session| !is_compressed(&session.path) || !plain.contains(&session.id));
        Ok(sessions)
    }

    fn session_at(&self, root: &Path, path: &Path) -> anyhow::Result<At<Session>> {
        let names = match names_within(&root.join("sessions"), path) {
            At::One(names) => names,
            At::Nothing => return Ok(At::Nothing),
            At::Unknown => return Ok(At::Unknown),
        };
        if names.len() <= DEPTH {
            // A directory, which can have been moved here with its files
            return Ok(At::Unknown);
        }
        let id = names.last().and_then(|name| session_id(name));
        let (Some(id), true) = (id, names.len() == DEPTH + 1) else {
            return Ok(At::Nothing);
        };
        // Both files are there while Codex compresses a session.
        let plain = path.with_extension("");
        let path = match is_compressed(path) && plain.exists() {
            true => plain,
            false => path.to_path_buf(),
        };
        match session(id, path) {
            Ok(session) => Ok(session.map_or(At::Nothing, At::One)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(At::Nothing),
            Err(e) => Err(e.into()),
        }
    }

    fn content(&self, session: &Session) -> Content {
        if is_compressed(&session.path) {
            Content::Compressed(session.path.clone())
        } else {
            Content::File(session.path.clone())
        }
    }

    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut summary = Summary {
            is_empty: true,
            ..Summary::default()
        };
        each_line(&session.path, |line| {
            if let Ok(line) = serde_json::from_slice::<Value>(line) {
                add(&mut summary, &line);
            }
        })?;
        Ok(summary)
    }
}

/// Add what the record `line` says to `summary`. The messages are the
/// records of the conversation as the model saw it. An `event_msg` repeats
/// one of them, and is not counted.
fn add(summary: &mut Summary, line: &Value) {
    let Some(payload) = line.get("payload") else {
        return;
    };
    let kind = text(line, "type").unwrap_or_default();
    if kind == "turn_context" && summary.model.is_none() {
        summary.model = text(payload, "model").map(String::from);
    }
    let is_message = match (kind, text(payload, "type").unwrap_or_default()) {
        ("response_item", "message") => {
            let said = content_text(payload.get("content"));
            match text(payload, "role") {
                Some("user") if is_prompt(payload, &said) => {
                    summary.is_empty = false;
                    if summary.title.is_none() {
                        summary.title = title_of(&said);
                    }
                    true
                }
                Some("user") => true,
                Some("assistant") => {
                    summary.is_empty = false;
                    true
                }
                _ => false,
            }
        }
        ("response_item", "reasoning") => {
            let has_text = ["summary", "content"]
                .iter()
                .any(|key| !content_text(payload.get(*key)).is_empty());
            summary.is_empty &= !has_text;
            has_text
        }
        ("response_item", "custom_tool_call" | "function_call" | "local_shell_call") => {
            summary.is_empty = false;
            true
        }
        ("response_item", "custom_tool_call_output" | "function_call_output") => true,
        ("compacted", _) => text(payload, "message").is_some_and(|m| !m.trim().is_empty()),
        _ => false,
    };
    summary.messages += u64::from(is_message);
}

/// The string that `value` has at `key`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The text of the content of a message: a string as it is, or the text of
/// each item.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            let texts = items.iter().filter_map(|item| item.get("text")?.as_str());
            texts.collect::<Vec<_>>().join("\n\n")
        }
        _ => String::new(),
    }
}

/// Whether a message of the user is what a person typed. Codex writes its
/// own context as the user too, and marks each item of content with where
/// it came from. A message without those marks is a prompt unless it
/// starts with a tag, which is how Codex wraps what it writes.
fn is_prompt(payload: &Value, text: &str) -> bool {
    let Some(marks) = payload.get("internal_chat_message_metadata_passthrough") else {
        return !text.trim_start().starts_with('<');
    };
    let items = |key: &str| {
        marks
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    let is_kind = items("content_item_kinds")
        .filter_map(Value::as_str)
        .any(|kind| kind.starts_with("user."));
    let is_from = items("content_item_metadata")
        .filter_map(|item| item.pointer("/provenance/type")?.as_str())
        .any(|from| from == "user");
    is_kind || is_from
}

fn id_of(session: &Session) -> String {
    session.id.clone()
}

/// Add the sessions in the directories `depth` levels below `dir`.
fn collect(dir: &Path, depth: usize, sessions: &mut Vec<Session>) -> io::Result<()> {
    for entry in entries(dir)? {
        let path = entry.path();
        if depth > 0 {
            if path.is_dir() {
                collect(&path, depth - 1, sessions)?;
            }
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(session_id) else {
            continue;
        };
        match session(id, path) {
            Ok(session) => sessions.extend(session),
            // Removed since the directory was read
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The session in the file at `path`, or `None` when it is not one that a
/// person started, its first record is not written yet, or it is a
/// compressed file that is not whole.
fn session(id: &str, path: PathBuf) -> io::Result<Option<Session>> {
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let size = if is_compressed(&path) {
        match decompressed_size(&path, &metadata) {
            Ok(size) => size,
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(e),
            // Not written to its end yet, or not what Codex writes
            Err(_) => return Ok(None),
        }
    } else {
        metadata.len()
    };
    let Some(start) = start_of(&path)? else {
        return Ok(None);
    };
    if !start.is_by_user {
        return Ok(None);
    }
    Ok(Some(Session {
        id: id.to_string(),
        native_id: id.to_string(),
        project: start.project,
        path,
        size,
        modified: metadata.modified()?,
    }))
}

/// The id in the name of a session file, compressed or not.
fn session_id(name: &str) -> Option<&str> {
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let rest = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let id = rest.get(TIME_LEN..)?.strip_prefix('-')?;
    is_uuid(id).then_some(id)
}

/// What the first record of a file says of the session.
#[derive(Debug, Clone, Default)]
struct Start {
    project: String,
    is_by_user: bool,
}

#[derive(Deserialize)]
struct FirstRecord {
    #[serde(default)]
    payload: Meta,
}

#[derive(Default, Deserialize)]
struct Meta {
    cwd: Option<String>,
    /// `user`, or the name of what else started the session, such as a
    /// sub-agent. Earlier versions of Codex do not write it.
    thread_source: Option<String>,
}

/// What was read of each file. The first record does not change, and the
/// sources are looked through every few seconds.
static STARTS: LazyLock<Mutex<HashMap<PathBuf, Start>>> = LazyLock::new(Mutex::default);

/// Read the first record of the file at `path`, or `None` when it is not
/// written to its end. A record that cannot be read is taken to
/// be of a session that a person started.
fn start_of(path: &Path) -> io::Result<Option<Start>> {
    if let Some(start) = STARTS.lock().expect("no holder panics").get(path) {
        return Ok(Some(start.clone()));
    }
    let mut line = Vec::new();
    open(path)?.read_until(b'\n', &mut line)?;
    if !line.ends_with(b"\n") {
        return Ok(None);
    }
    let meta = serde_json::from_slice::<FirstRecord>(&line)
        .map(|record| record.payload)
        .unwrap_or_default();
    let start = Start {
        project: meta
            .cwd
            .as_deref()
            .map(|cwd| project_of(Path::new(cwd)))
            .unwrap_or_default(),
        is_by_user: meta.thread_source.is_none_or(|source| source == "user"),
    };
    STARTS
        .lock()
        .expect("no holder panics")
        .insert(path.to_path_buf(), start.clone());
    Ok(Some(start))
}
