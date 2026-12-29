//! The collector of Gemini CLI sessions, each a file at
//! `tmp/<project>/chats/session-<time>-<start of id>.jsonl`.
//!
//! The project is a short name that Gemini CLI made from the directory, and
//! the file `.project_root` beside `chats` has the directory. The first
//! line of a session has its id, and Gemini CLI only adds lines after it:
//! one for a message, the message again when it has more, such as the
//! result of a tool call, and ones that change what was written, each with
//! a name that starts with `$`.
//!
//! An earlier Gemini CLI wrote a session as one JSON document, at
//! `session-<time>-<start of id>.json`, and wrote all of it again with each
//! message. It named a project by a hash of its directory, which does not
//! say the directory. Such a session is sent as the lines that Gemini CLI
//! itself makes of it when it resumes one: one for the session, and one for
//! each message. Its last message can change, so it is sent once another
//! follows it or the file has been left alone for a while.
//!
//! Gemini CLI copies the sessions of a project from the old place to the
//! new one, and makes a `.jsonl` file beside a `.json` one that it resumes,
//! so a session can be there more than once. The sessions of subagents are
//! in a directory of their own under `chats`, and are not read.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::Context;
use serde::Deserialize;
use serde_json::Value;

use crate::wire::{clean, is_uuid};

use super::{
    Batch, Collector, Content, Record, Records, Session, Summary, each_line, entries, in_home,
    open, project_of, set, title_of,
};

/// What starts the name of a session file.
const PREFIX: &str = "session-";

/// The file of a project that has the directory of the project.
const PROJECT_ROOT: &str = ".project_root";

/// The last message of a session that is one document may never be
/// finished, as when Gemini CLI was stopped. It is sent as it is once the
/// file has not changed for this long.
const GIVEN_UP: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
pub struct Gemini;

impl Collector for Gemini {
    fn session_type(&self) -> &'static str {
        "gemini"
    }

    fn content_format(&self) -> &'static str {
        "gemini-jsonl 1"
    }

    /// Gemini CLI keeps its files in `.gemini` in the home directory, or in
    /// the directory that `GEMINI_CLI_HOME` names in place of that one.
    fn default_root(&self) -> Option<PathBuf> {
        match set("GEMINI_CLI_HOME") {
            Some(home) => Some(PathBuf::from(home).join(".gemini")),
            None => in_home(".gemini"),
        }
    }

    fn watched(&self, root: &Path) -> PathBuf {
        root.join("tmp")
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut found = Vec::new();
        for project in entries(&root.join("tmp"))? {
            let dir = project.path();
            if !dir.is_dir() {
                continue;
            }
            let directory = project_root(&dir)?;
            let name = match &directory {
                Some(directory) => project_of(directory),
                None => project.file_name().to_string_lossy().into_owned(),
            };
            for file in entries(&dir.join("chats"))? {
                match session(&file.path(), &name) {
                    Ok(Some(session)) => found.push(Found {
                        session,
                        has_directory: directory.is_some(),
                    }),
                    Ok(None) => {}
                    // Removed since the directory was read
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(without_copies(found))
    }

    fn content(&self, session: &Session) -> Content {
        if is_document(&session.path) {
            Content::Records(Box::new(Document {
                path: session.path.clone(),
                modified: session.modified,
                now: SystemTime::now(),
            }))
        } else {
            Content::File(session.path.clone())
        }
    }

    /// The directory is in a file of the project, and no session says it.
    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        let project = session.path.parent().and_then(Path::parent);
        Ok(match project {
            Some(project) => project_root(project)?,
            None => None,
        })
    }

    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut reading = Reading::default();
        if is_document(&session.path) {
            let (header, messages) = document(&session.path)?;
            reading.add(&header);
            for message in &messages {
                reading.add(message);
            }
        } else {
            each_line(&session.path, |line| {
                if let Ok(line) = serde_json::from_slice::<Value>(line) {
                    reading.add(&line);
                }
            })?;
        }
        Ok(reading.summary())
    }
}

/// Whether the session file at `path` is one JSON document, as an earlier
/// Gemini CLI wrote it.
fn is_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
}

/// The directory of the project at `project`, when the project says it.
fn project_root(project: &Path) -> io::Result<Option<PathBuf>> {
    match fs::read_to_string(project.join(PROJECT_ROOT)) {
        Ok(directory) => {
            let directory = directory.trim();
            Ok((!directory.is_empty()).then(|| PathBuf::from(directory)))
        }
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A session as it was found, which can be a copy of another.
struct Found {
    session: Session,
    /// Whether its project says its directory.
    has_directory: bool,
}

/// The sessions of `found`, each once. Of the copies of a session, the one
/// that Gemini CLI adds to now is kept: a file of lines before a document,
/// then one in a project that says its directory, then the latest.
fn without_copies(mut found: Vec<Found>) -> Vec<Session> {
    found.sort_by_key(|found| {
        (
            is_document(&found.session.path),
            !found.has_directory,
            Reverse(found.session.modified),
        )
    });
    let mut ids = HashSet::new();
    found.retain(|found| ids.insert(found.session.id.clone()));
    found.into_iter().map(|found| found.session).collect()
}

/// The session in the file at `path`, of the project named `project`.
/// `None` when the file is not a session, is of a subagent, or does not
/// say its id yet.
fn session(path: &Path, project: &str) -> io::Result<Option<Session>> {
    let Some(time) = time_of(path) else {
        return Ok(None);
    };
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let Some(start) = start_of(path)? else {
        return Ok(None);
    };
    if start.is_of_subagent {
        return Ok(None);
    }
    Ok(Some(Session {
        id: session_id(&start.id, time),
        native_id: start.id,
        project: project.to_string(),
        path: path.to_path_buf(),
        size: metadata.len(),
        modified: metadata.modified()?,
    }))
}

/// The time in the name of a session file, such as `2026-12-16T15-23`,
/// which is the minute the session was created. A number follows it when
/// another file had the same name. `None` for a file that is not named as
/// a session is.
fn time_of(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let stem = name
        .strip_suffix(".jsonl")
        .or_else(|| name.strip_suffix(".json"))?;
    let (time, id_start) = stem.strip_prefix(PREFIX)?.rsplit_once('-')?;
    (!time.is_empty() && !id_start.is_empty()).then_some(time)
}

/// Gemini CLI gives a session a UUID, and a user can give one any id, and
/// the same one again.
fn session_id(native_id: &str, time: &str) -> String {
    if is_uuid(native_id) {
        native_id.to_string()
    } else {
        clean(&format!("{native_id}-{time}"))
    }
}

/// What the start of a file says of the session.
#[derive(Debug, Clone)]
struct Start {
    id: String,
    is_of_subagent: bool,
}

/// The record of a session, as far as it says what the session is. It is
/// the first line of a file of lines, and all of a document.
#[derive(Deserialize)]
struct Head {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    kind: Option<String>,
}

/// What was read of each file. The id of a session and its kind do not
/// change, and the sources are looked through every few seconds.
static STARTS: LazyLock<Mutex<HashMap<PathBuf, Start>>> = LazyLock::new(Mutex::default);

/// Read what the file at `path` says of its session, or `None` when it
/// does not say the id: the first line is not written to its end, or the
/// file is not what Gemini CLI writes.
fn start_of(path: &Path) -> io::Result<Option<Start>> {
    if let Some(start) = STARTS.lock().expect("no holder panics").get(path) {
        return Ok(Some(start.clone()));
    }
    let head = if is_document(path) {
        // A document that is being written is not whole, and does not read.
        serde_json::from_slice::<Head>(&fs::read(path)?).ok()
    } else {
        let mut line = Vec::new();
        open(path)?.read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            return Ok(None);
        }
        serde_json::from_slice::<Head>(&line).ok()
    };
    let Some(head) = head else {
        return Ok(None);
    };
    let Some(id) = head.session_id.filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let start = Start {
        id,
        is_of_subagent: head.kind.as_deref() == Some("subagent"),
    };
    STARTS
        .lock()
        .expect("no holder panics")
        .insert(path.to_path_buf(), start.clone());
    Ok(Some(start))
}

/// The session that is the document at `path`: what it says of itself,
/// without its messages, and then each message.
fn document(path: &Path) -> anyhow::Result<(Value, Vec<Value>)> {
    let reading = || format!("reading {}", path.display());
    let text = fs::read(path).with_context(reading)?;
    let mut document: Value = serde_json::from_slice(&text).with_context(reading)?;
    let messages = match document.as_object_mut().and_then(|d| d.remove("messages")) {
        Some(Value::Array(messages)) => messages,
        _ => Vec::new(),
    };
    Ok((document, messages))
}

/// The messages of a session that is one document, each a record. The
/// cursor is how many of them were sent.
struct Document {
    path: PathBuf,
    /// When the document was last written.
    modified: SystemTime,
    now: SystemTime,
}

impl Records for Document {
    fn after(&self, cursor: Option<&str>) -> anyhow::Result<Batch> {
        let (header, messages) = document(&self.path)?;
        let sent: usize = match cursor {
            Some(cursor) => cursor.parse().context("reading the cursor")?,
            None => 0,
        };
        let age = self.now.duration_since(self.modified).unwrap_or_default();
        let finished = if age > GIVEN_UP {
            messages.len()
        } else {
            messages.len().saturating_sub(1)
        };
        let mut records = Vec::new();
        for (index, message) in messages.iter().enumerate().take(finished).skip(sent) {
            let mut bytes = Vec::new();
            // What the session says of itself, such as its summary, comes
            // to be known later, so it goes with each push.
            if records.is_empty() {
                add_line(&mut bytes, &header);
            }
            add_line(&mut bytes, message);
            records.push(Record {
                bytes,
                cursor: (index + 1).to_string(),
            });
        }
        Ok(Batch {
            records,
            is_waiting: finished < messages.len(),
        })
    }
}

fn add_line(bytes: &mut Vec<u8>, line: &Value) {
    bytes.extend(line.to_string().into_bytes());
    bytes.push(b'\n');
}

/// What the records read so far say of a session.
#[derive(Default)]
struct Reading {
    /// The ids of the messages of the user and of the model. Gemini CLI
    /// writes a message again when it has more.
    messages: HashSet<String>,
    has_content: bool,
    /// What Gemini CLI wrote of the session to name it.
    name: Option<String>,
    prompt_title: Option<String>,
    model: Option<String>,
}

impl Reading {
    fn add(&mut self, line: &Value) {
        // What the session says of itself: its first line, and a later one
        // that sets a part of that.
        let said = line.get("$set").unwrap_or(line);
        if let Some(name) = text(said, "summary") {
            self.name = Some(name.trim().to_string()).filter(|name| !name.is_empty());
        }
        let Some(id) = text(line, "id") else {
            return;
        };
        let said = content_text(line.get("content"));
        match text(line, "type") {
            Some("user") => {
                self.messages.insert(id.to_string());
                if is_prompt(&said) {
                    self.has_content = true;
                    if self.prompt_title.is_none() {
                        self.prompt_title = title_of(&said);
                    }
                }
            }
            Some("gemini") => {
                self.messages.insert(id.to_string());
                let has = |key: &str| {
                    let items = line.get(key).and_then(Value::as_array);
                    items.is_some_and(|items| !items.is_empty())
                };
                self.has_content |= !said.trim().is_empty() || has("toolCalls") || has("thoughts");
                if self.model.is_none() {
                    self.model = text(line, "model").map(String::from);
                }
            }
            _ => {}
        }
    }

    /// Gemini CLI shows its summary of a session in place of the first
    /// prompt.
    fn summary(self) -> Summary {
        Summary {
            title: self.name.or(self.prompt_title),
            model: self.model,
            messages: self.messages.len() as u64,
            is_empty: !self.has_content,
        }
    }
}

/// Whether a message of the user is what a person asked of the model.
/// Gemini CLI takes one for a command or for context that it wrote itself
/// by how it starts, and does not count it as a prompt.
fn is_prompt(said: &str) -> bool {
    let said = said.trim();
    let starts = ["/", "?", "<session_context>", "<hook_context>"];
    !said.is_empty() && !starts.iter().any(|start| said.starts_with(start))
}

/// The string that `value` has at `key`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The text of the content of a message: a string as it is, or the text of
/// each part that has text.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => {
            let texts = parts.iter().filter_map(|part| match part {
                Value::String(text) => Some(text.as_str()),
                part => part.get("text")?.as_str(),
            });
            texts.collect()
        }
        Some(part) => text(part, "text").unwrap_or_default().to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use serde_json::json;

    use super::*;

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    const OTHER: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";

    fn put(root: &Path, path: &str, content: &str) -> PathBuf {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    /// The first line of a session, as Gemini CLI writes it.
    fn first(id: &str, kind: &str) -> String {
        let line = json!({"sessionId": id, "projectHash": "5e8d", "kind": kind,
                          "startTime": "2026-12-16T15:23:22.000Z",
                          "lastUpdated": "2026-12-16T15:23:22.000Z"});
        format!("{line}\n")
    }

    fn found(root: &Path) -> Vec<Session> {
        let mut sessions = Gemini.sessions(root).unwrap();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        sessions
    }

    #[test]
    fn only_the_sessions_that_a_person_started_are_found_each_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        put(root, "tmp/my-app/.project_root", "/home/ada/my app");
        let file = "tmp/my-app/chats/session-2026-12-16T15-23-0a1b2c3d.jsonl";
        let path = put(root, file, &first(ID, "main"));
        // Of a subagent, with no id yet, and not named as a session is
        put(
            root,
            &format!("tmp/my-app/chats/{ID}/sub.jsonl"),
            &first("sub", "subagent"),
        );
        put(
            root,
            "tmp/my-app/chats/session-2026-12-16T15-24-5c5c5c5c.jsonl",
            &first("5c5c5c5c-sub", "subagent"),
        );
        put(
            root,
            "tmp/my-app/chats/session-2026-12-16T15-25-6d6d6d6d.jsonl",
            first(OTHER, "main").trim_end(),
        );
        put(
            root,
            "tmp/my-app/chats/notes.jsonl",
            &first("notes", "main"),
        );
        put(root, "tmp/my-app/logs.json", "[]");
        put(root, "tmp/bin", "");
        // The document that the session was before Gemini CLI resumed it,
        // and the copy of that in the place of an earlier version
        let document = json!({"sessionId": ID, "projectHash": "5e8d", "messages": []}).to_string();
        put(
            root,
            "tmp/my-app/chats/session-2026-12-16T15-23-0a1b2c3d.json",
            &document,
        );
        put(
            root,
            "tmp/5e8d/chats/session-2026-12-16T15-23-0a1b2c3d.json",
            &document,
        );
        // One that a user gave an id, in a project that does not say its
        // directory
        let named = "tmp/5e8d/chats/session-2026-12-17T08-00-1-my_revie.json";
        let named = put(
            root,
            named,
            &json!({"sessionId": "my review", "projectHash": "5e8d", "messages": []}).to_string(),
        );

        let sessions = found(root);
        let [session, chosen] = sessions.as_slice() else {
            panic!("{sessions:?}");
        };
        assert_eq!((session.id.as_str(), session.native_id.as_str()), (ID, ID));
        assert_eq!(session.project, "-home-ada-my-app");
        assert_eq!(session.path, path);
        assert_eq!(session.size, first(ID, "main").len() as u64);
        assert!(matches!(Gemini.content(session), Content::File(file) if file == path));
        let directory = Gemini.directory(session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my app")));

        assert_eq!(chosen.id, "my-review-2026-12-17T08-00-1");
        assert_eq!(chosen.native_id, "my review");
        assert_eq!((chosen.project.as_str(), &chosen.path), ("5e8d", &named));
        assert!(matches!(Gemini.content(chosen), Content::Records(_)));
        assert_eq!(Gemini.directory(chosen).unwrap(), None);
    }

    #[test]
    fn a_summary_counts_each_message_once_and_takes_the_summary_before_the_first_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let time = "2026-12-16T15:23:22.000Z";
        let answer = |more: Value| {
            let mut answer = json!({"id": "m3", "timestamp": time, "type": "gemini",
                                    "content": "", "thoughts": [], "tokens": null,
                                    "model": "gemini-x"});
            answer.as_object_mut().unwrap().extend(
                more.as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            answer
        };
        let call = json!({"id": "c1", "name": "run_shell_command", "args": {"command": "ls"},
                          "status": "scheduled", "timestamp": time});
        let lines = [
            json!({"sessionId": ID, "projectHash": "5e8d", "startTime": time,
                   "lastUpdated": time, "kind": "main"}),
            json!({"id": "m1", "timestamp": time, "type": "info", "content": "Welcome"}),
            json!({"id": "m2", "timestamp": time, "type": "user",
                   "content": [{"text": "/model"}]}),
            json!({"$set": {"lastUpdated": time}}),
        ];
        let prompt = [
            json!({"id": "m4", "timestamp": time, "type": "user",
                   "content": [{"text": "\nFix it\nnow"}]}),
            answer(json!({})),
            answer(json!({"toolCalls": [call]})),
            json!({"id": "m5", "timestamp": time, "type": "user", "content": [
                {"functionResponse": {"id": "c1", "name": "run_shell_command",
                                      "response": {"output": "a.rs"}}}]}),
            json!({"$rewindTo": "m5"}),
        ];
        let text =
            |lines: &[Value]| -> String { lines.iter().map(|line| format!("{line}\n")).collect() };
        let path = dir.path().join("session-2026-12-16T15-23-0a1b2c3d.jsonl");
        let session = |path: &Path| Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path: path.to_path_buf(),
            size: 0,
            modified: UNIX_EPOCH,
        };
        fs::write(&path, text(&lines)).unwrap();
        let summary = Gemini.summary(&session(&path)).unwrap();
        assert_eq!((summary.messages, summary.is_empty), (1, true));
        assert_eq!(summary.title, None);

        fs::write(&path, text(&lines) + &text(&prompt)).unwrap();
        let expected = Summary {
            title: Some("Fix it".to_string()),
            model: Some("gemini-x".to_string()),
            messages: 4,
            is_empty: false,
        };
        assert_eq!(Gemini.summary(&session(&path)).unwrap(), expected);

        let named = json!({"$set": {"summary": " Fixing the build "}});
        fs::write(&path, text(&lines) + &text(&prompt) + &text(&[named])).unwrap();
        let title = Gemini.summary(&session(&path)).unwrap().title;
        assert_eq!(title.as_deref(), Some("Fixing the build"));

        // The same session as the document of an earlier version
        let mut document = lines[0].clone();
        document["summary"] = json!("Fixing the build");
        document["messages"] = json!([lines[1], lines[2], prompt[0], prompt[2], prompt[3]]);
        let path = dir.path().join("session-2026-12-16T15-23-0a1b2c3d.json");
        fs::write(&path, serde_json::to_string_pretty(&document).unwrap()).unwrap();
        let expected = Summary {
            title: Some("Fixing the build".to_string()),
            ..expected
        };
        assert_eq!(Gemini.summary(&session(&path)).unwrap(), expected);
    }

    #[test]
    fn a_message_of_a_document_is_collected_once_when_it_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-2026-12-16T15-23-0a1b2c3d.json");
        let message = |id: &str| json!({"id": id, "type": "user", "content": "1.50\n"});
        let write = |ids: &[&str]| {
            let messages: Vec<_> = ids.iter().map(|id| message(id)).collect();
            let document = json!({"sessionId": ID, "projectHash": "5e8d",
                                  "summary": "First", "messages": messages});
            fs::write(&path, serde_json::to_string_pretty(&document).unwrap()).unwrap();
        };
        let at = |seconds| Document {
            path: path.clone(),
            modified: UNIX_EPOCH + Duration::from_secs(5),
            now: UNIX_EPOCH + Duration::from_secs(seconds),
        };
        let cursors = |batch: &Batch| -> Vec<String> {
            batch.records.iter().map(|r| r.cursor.clone()).collect()
        };
        let nothing_yet = Batch {
            records: Vec::new(),
            is_waiting: true,
        };
        write(&["m1"]);
        assert_eq!(at(6).after(None).unwrap(), nothing_yet);
        write(&["m1", "m2"]);
        assert_eq!(cursors(&at(7).after(None).unwrap()), ["1"]);
        assert_eq!(at(7).after(Some("1")).unwrap(), nothing_yet);
        let late = 6 + GIVEN_UP.as_secs();
        let batch = at(late).after(Some("1")).unwrap();
        assert_eq!(cursors(&batch), ["2"]);
        assert!(!batch.is_waiting);
        assert_eq!(at(late).after(Some("2")).unwrap(), Batch::default());
        // Messages that the user took back are not there to send
        write(&["m1"]);
        assert_eq!(at(late).after(Some("2")).unwrap(), Batch::default());

        write(&["m1", "m2"]);
        let batch = at(late).after(None).unwrap();
        assert_eq!(cursors(&batch), ["1", "2"]);
        let first = String::from_utf8(batch.records[0].bytes.clone()).unwrap();
        let lines: Vec<Value> = first
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let [session, sent] = lines.as_slice() else {
            panic!("{first}");
        };
        let expected = json!({"sessionId": ID, "projectHash": "5e8d", "summary": "First"});
        assert_eq!(session, &expected);
        assert_eq!(sent, &message("m1"));
        let second = String::from_utf8(batch.records[1].bytes.clone()).unwrap();
        assert_eq!(second, format!("{}\n", message("m2")));
    }
}
