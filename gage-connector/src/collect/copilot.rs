//! The collector of GitHub Copilot CLI sessions, each a directory at
//! `session-state/<id>` whose event log is `events.jsonl`.
//!
//! An event is a line of the log, and has an id and a time. Copilot adds
//! events at the end, but the log is not a file that only grows. When a
//! user rewinds a session, Copilot takes the events of the turns that are
//! undone out of the log. When the log is long, Copilot moves it to a
//! numbered file beside it and starts `events.jsonl` again: with an event
//! that names that file, then copies of the events that it needs to resume
//! the session, each marked `checkpoint`, then the events that follow.
//!
//! So a session is sent as records and not as a file: each event once, in
//! the order of the log and of the files before it, without the copies and
//! the events that name a file. The server keeps what it was sent, also of
//! turns that were undone since.
//!
//! The first event says in which directory the session started. A session
//! that Copilot started for itself from another one is not read.

use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use anyhow::{Context, bail};
use chrono::{DateTime, FixedOffset};
use serde::Deserialize;
use serde_json::Value;

use crate::wire::{clean, is_uuid};

use super::{
    Batch, Collector, Content, Record, Records, Session, Summary, each_line, entries, open,
    project_of, root_of, title_of,
};

/// The directory of the sessions, in the home of Copilot.
const SESSIONS: &str = "session-state";

/// The event log of a session, in its directory.
const LOG: &str = "events.jsonl";

const START: &str = "session.start";

/// The event that names the file the log was moved to.
const LINK: &str = "session.journal_link";

#[derive(Debug)]
pub struct Copilot;

impl Collector for Copilot {
    fn session_type(&self) -> &'static str {
        "copilot"
    }

    fn content_format(&self) -> &'static str {
        "copilot-events 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        root_of("COPILOT_HOME", ".copilot")
    }

    /// Copilot writes its logs and its settings in its home too.
    fn watched(&self, root: &Path) -> PathBuf {
        root.join(SESSIONS)
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut sessions = Vec::new();
        for entry in entries(&root.join(SESSIONS))? {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            match session(name, entry.path().join(LOG)) {
                Ok(session) => sessions.extend(session),
                // Not a session, or removed since the directory was read
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(sessions)
    }

    fn content(&self, session: &Session) -> Content {
        Content::Records(Box::new(Events {
            log: session.path.clone(),
        }))
    }

    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        Ok(start_of(&session.path)?.and_then(|start| start.directory))
    }

    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut reading = Reading::default();
        each_event(&session.path, |_, line| {
            if let Ok(event) = serde_json::from_slice::<Value>(line) {
                reading.add(&event);
            }
        })?;
        Ok(reading.summary())
    }
}

/// The session whose log is at `log`, in the directory named `name`.
/// `None` is one whose first event is not written yet, or that a person
/// did not start.
fn session(name: &str, log: PathBuf) -> io::Result<Option<Session>> {
    let metadata = fs::metadata(&log)?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let Some(start) = start_of(&log)? else {
        return Ok(None);
    };
    if start.is_detached {
        return Ok(None);
    }
    let id = if is_uuid(name) {
        name.to_string()
    } else {
        clean(&format!("{name}-{}", start.created))
    };
    Ok(Some(Session {
        id,
        native_id: name.to_string(),
        project: start
            .directory
            .as_deref()
            .map(project_of)
            .unwrap_or_default(),
        path: log,
        size: metadata.len(),
        modified: metadata.modified()?,
    }))
}

/// What the first event of a session says of it.
#[derive(Debug, Clone)]
struct Start {
    /// When the session was created, as Copilot wrote it.
    created: String,
    directory: Option<PathBuf>,
    /// Whether Copilot started the session from another one, to go on with
    /// that one's context without its user.
    is_detached: bool,
}

#[derive(Deserialize)]
struct StartEvent {
    #[serde(rename = "type")]
    kind: String,
    data: StartData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartData {
    start_time: String,
    context: Option<StartContext>,
    detached_from_spawning_parent_session_id: Option<String>,
}

#[derive(Deserialize)]
struct StartContext {
    cwd: Option<PathBuf>,
}

/// What was read of each log. The first event does not change, and the
/// sources are looked through every few seconds.
static STARTS: LazyLock<Mutex<HashMap<PathBuf, Start>>> = LazyLock::new(Mutex::default);

/// Read the first event of the session whose log is at `log`, which is in
/// the earliest file of the log. `None` when it is not written to its end
/// or is not the start of a session.
fn start_of(log: &Path) -> io::Result<Option<Start>> {
    if let Some(start) = STARTS.lock().expect("no holder panics").get(log) {
        return Ok(Some(start.clone()));
    }
    let files = files(log)?;
    let earliest = files.first().map_or(log, PathBuf::as_path);
    let Some(line) = first_line(earliest)? else {
        return Ok(None);
    };
    let Ok(event) = serde_json::from_slice::<StartEvent>(&line) else {
        return Ok(None);
    };
    if event.kind != START {
        return Ok(None);
    }
    let start = Start {
        created: event.data.start_time,
        directory: event.data.context.and_then(|context| context.cwd),
        is_detached: event
            .data
            .detached_from_spawning_parent_session_id
            .is_some(),
    };
    STARTS
        .lock()
        .expect("no holder panics")
        .insert(log.to_path_buf(), start.clone());
    Ok(Some(start))
}

/// The first line of the file at `path`, or `None` when it is not written
/// to its end.
fn first_line(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    open(path)?.read_until(b'\n', &mut line)?;
    Ok(line.ends_with(b"\n").then_some(line))
}

#[derive(Deserialize)]
struct LinkEvent {
    #[serde(rename = "type")]
    kind: String,
    data: LinkData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkData {
    previous_file: String,
}

/// The files that hold the log at `log`, the earliest first and `log`
/// last. A file that starts with an event that names another follows that
/// one, which is in the same directory. A file that is named and is not
/// there is an error.
fn files(log: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = vec![log.to_path_buf()];
    loop {
        let file = files.last().expect("the log is there");
        let link = first_line(file)?
            .and_then(|line| serde_json::from_slice::<LinkEvent>(&line).ok())
            .filter(|event| event.kind == LINK);
        let Some(link) = link else {
            break;
        };
        // A name alone, so that no file elsewhere is read.
        let name = Path::new(&link.data.previous_file);
        if name.file_name() != Some(name.as_os_str()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("{} names a file that is not beside it", file.display()),
            ));
        }
        let previous = file.with_file_name(name);
        if files.contains(&previous) {
            break;
        }
        files.push(previous);
    }
    files.reverse();
    Ok(files)
}

/// What every event has, apart from what it is of.
#[derive(Deserialize)]
struct Envelope {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    timestamp: String,
    /// Whether the event is a copy of one that an earlier file has.
    #[serde(default)]
    checkpoint: bool,
}

/// Give `read` each event of the session whose log is at `log`, in order
/// and once, with its line. A line that is not an event is passed over.
fn each_event(log: &Path, mut read: impl FnMut(Envelope, &[u8])) -> anyhow::Result<()> {
    let reading = |path: &Path| format!("reading {}", path.display());
    let files = files(log).with_context(|| reading(log))?;
    for file in &files {
        each_line(file, |line| {
            if let Ok(event) = serde_json::from_slice::<Envelope>(line)
                && !event.checkpoint
                && event.kind != LINK
            {
                read(event, line);
            }
        })
        .with_context(|| reading(file))?;
    }
    // Copilot can have moved the log while it was read, and the file that
    // has it now was then not among those read.
    if self::files(log).with_context(|| reading(log))? != files {
        bail!("{} changed while it was read", log.display());
    }
    Ok(())
}

/// The events of one session, each a record.
struct Events {
    log: PathBuf,
}

/// An event that follows the one the server has last, as far as is known
/// while the log is read.
struct Following {
    time: Option<DateTime<FixedOffset>>,
    record: Record,
}

impl Records for Events {
    /// The cursor of a record is the id of its event and the time of it.
    /// The event of a cursor can be gone, when its turn was undone. What
    /// was written since is then what has a later time.
    fn after(&self, cursor: Option<&str>) -> anyhow::Result<Batch> {
        let (last_id, last_time) = match cursor.map(|cursor| cursor.split_once(SEPARATOR)) {
            Some(Some((id, time))) => (Some(id), Some(time)),
            Some(None) => (cursor, None),
            None => (None, None),
        };
        let mut following = Vec::new();
        let mut is_found = false;
        each_event(&self.log, |event, line| {
            if last_id == Some(event.id.as_str()) {
                following.clear();
                is_found = true;
                return;
            }
            following.push(Following {
                time: time_of(&event.timestamp),
                record: Record {
                    bytes: line.to_vec(),
                    cursor: format!("{}{SEPARATOR}{}", event.id, event.timestamp),
                },
            });
        })?;
        if last_id.is_some() && !is_found {
            let Some(last) = last_time.and_then(time_of) else {
                bail!(
                    "the last event sent of {} is gone from it, and has no time to tell what \
                     followed it",
                    self.log.display()
                );
            };
            let is_sent = |event: &Following| event.time.is_some_and(|time| time <= last);
            let sent = following.iter().rposition(is_sent).map_or(0, |i| i + 1);
            following.drain(..sent);
        }
        Ok(Batch {
            records: following.into_iter().map(|event| event.record).collect(),
            is_waiting: false,
        })
    }
}

/// What is between the id and the time in a cursor. Neither has it.
const SEPARATOR: char = '@';

fn time_of(timestamp: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(timestamp).ok()
}

/// What the events read so far say of a session.
#[derive(Default)]
struct Reading {
    messages: u64,
    has_content: bool,
    title: Option<String>,
    /// The model that answered first, and the one first chosen.
    model: Option<String>,
    chosen_model: Option<String>,
}

impl Reading {
    fn add(&mut self, event: &Value) {
        let Some(data) = event.get("data") else {
            return;
        };
        let has_text = |key: &str| text(data, key).is_some_and(|text| !text.is_empty());
        match text(event, "type") {
            Some(START) if self.chosen_model.is_none() => {
                self.chosen_model = text(data, "selectedModel").map(String::from);
            }
            Some("session.model_change") if self.chosen_model.is_none() => {
                self.chosen_model = text(data, "newModel").map(String::from);
            }
            Some("user.message") => {
                self.messages += 1;
                if is_prompt(event, data) {
                    self.has_content = true;
                    if self.title.is_none() {
                        self.title = title_of(text(data, "content").unwrap_or_default());
                    }
                }
            }
            Some("assistant.message") => {
                let calls = data.get("toolRequests").and_then(Value::as_array);
                if has_text("content") || calls.is_some_and(|calls| !calls.is_empty()) {
                    self.messages += 1;
                    self.has_content = true;
                }
                if self.model.is_none() {
                    self.model = text(data, "model").map(String::from);
                }
            }
            Some("assistant.reasoning") if has_text("content") => {
                self.messages += 1;
                self.has_content = true;
            }
            Some("tool.execution_complete" | "system.notification" | "skill.invoked") => {
                self.messages += 1;
            }
            Some("session.compaction_complete") if has_text("summaryContent") => {
                self.messages += 1;
            }
            _ => {}
        }
    }

    fn summary(self) -> Summary {
        Summary {
            title: self.title,
            model: self.model.or(self.chosen_model),
            messages: self.messages,
            is_empty: !self.has_content,
        }
    }
}

/// Whether a message of the user is what a person typed. Copilot writes
/// what a sub-agent is asked as a message of the user too, with the id of
/// that agent, and what it puts in a conversation itself, with a `source`.
fn is_prompt(event: &Value, data: &Value) -> bool {
    let is_of_agent = event.get("agentId").is_some_and(|id| !id.is_null());
    !is_of_agent && matches!(text(data, "source"), None | Some("user"))
}

/// The string that `value` has at `key`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    /// An event of `kind` with the id `id`, written at `second` of a minute.
    fn event(id: &str, second: u32, kind: &str, data: &str) -> String {
        format!(
            r#"{{"type":"{kind}","data":{data},"id":"{id}","timestamp":"2026-12-16T15:23:{second:02}.000Z","parentId":null}}"#
        )
    }

    fn start(id: &str) -> String {
        let data = format!(
            r#"{{"sessionId":"{id}","version":1,"producer":"copilot-agent","copilotVersion":"1.0.129","startTime":"2026-12-16T15:23:00.000Z","selectedModel":"chosen","context":{{"cwd":"/home/ada/my app"}}}}"#
        );
        event("e0", 0, START, &data)
    }

    fn prompt(id: &str, second: u32, content: &str) -> String {
        event(
            id,
            second,
            "user.message",
            &format!(r#"{{"content":"{content}"}}"#),
        )
    }

    fn write(path: &Path, lines: &[String]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
        )
        .unwrap();
    }

    fn log(root: &Path, id: &str) -> PathBuf {
        root.join(SESSIONS).join(id).join(LOG)
    }

    fn ids(batch: &Batch) -> Vec<&str> {
        let cursors = batch.records.iter().map(|record| record.cursor.as_str());
        cursors
            .map(|cursor| cursor.split_once(SEPARATOR).unwrap().0)
            .collect()
    }

    #[test]
    fn a_session_is_a_directory_with_a_log_that_a_person_started() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(&log(root, ID), &[start(ID), prompt("e1", 1, "Hello")]);
        write(&log(root, "my review"), &[start("my review")]);
        // One that Copilot started itself, one with no first event yet, and
        // what is not a session
        let detached = start("d").replace(
            r#""version":1"#,
            r#""version":1,"detachedFromSpawningParentSessionId":"p""#,
        );
        write(&log(root, "detached"), &[detached]);
        fs::create_dir_all(log(root, "new").parent().unwrap()).unwrap();
        fs::write(log(root, "new"), r#"{"type":"session.start","data""#).unwrap();
        fs::create_dir_all(root.join(SESSIONS).join("empty")).unwrap();
        fs::write(root.join(SESSIONS).join("file.jsonl"), "{}\n").unwrap();

        let mut sessions = Copilot.sessions(root).unwrap();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        let [session, named] = sessions.as_slice() else {
            panic!("{sessions:?}");
        };
        assert_eq!((session.id.as_str(), session.native_id.as_str()), (ID, ID));
        assert_eq!(session.project, "-home-ada-my-app");
        assert_eq!(session.path, log(root, ID));
        assert_eq!(named.id, "my-review-2026-12-16T15-23-00.000Z");
        assert_eq!(named.native_id, "my review");
        let directory = Copilot.directory(session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my app")));
        assert_eq!(Copilot.watched(root), root.join(SESSIONS));
    }

    #[test]
    fn an_event_is_collected_once_when_its_line_is_written() {
        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), ID);
        let events = Events { log: log.clone() };
        write(&log, &[start(ID), prompt("e1", 1, "Hello")]);
        let batch = events.after(None).unwrap();
        assert_eq!(ids(&batch), ["e0", "e1"]);
        assert!(!batch.is_waiting);
        let first = batch.records.first().unwrap();
        assert_eq!(first.bytes, format!("{}\n", start(ID)).into_bytes());
        let cursor = batch.records.last().unwrap().cursor.clone();
        assert_eq!(cursor, "e1@2026-12-16T15:23:01.000Z");
        assert_eq!(events.after(Some(&cursor)).unwrap(), Batch::default());

        // A line that is not written to its end is not an event yet
        let cut = r#"{"type":"assistant.message","id":"e2""#;
        let whole = format!("{}\n{}\n{cut}", start(ID), prompt("e1", 1, "Hello"));
        fs::write(&log, whole).unwrap();
        assert_eq!(events.after(Some(&cursor)).unwrap(), Batch::default());
        write(
            &log,
            &[start(ID), prompt("e1", 1, "Hello"), prompt("e2", 2, "More")],
        );
        assert_eq!(ids(&events.after(Some(&cursor)).unwrap()), ["e2"]);
    }

    #[test]
    fn what_follows_an_undone_turn_is_what_has_a_later_time() {
        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), ID);
        let events = Events { log: log.clone() };
        // The server has `e2`, which Copilot took out of the log since
        write(
            &log,
            &[
                start(ID),
                prompt("e1", 1, "Hello"),
                prompt("e3", 3, "Again"),
            ],
        );
        let cursor = "e2@2026-12-16T15:23:02.000Z";
        assert_eq!(ids(&events.after(Some(cursor)).unwrap()), ["e3"]);
        // Nothing was written since
        write(&log, &[start(ID), prompt("e1", 1, "Hello")]);
        assert_eq!(events.after(Some(cursor)).unwrap(), Batch::default());
        // A cursor with no time cannot tell
        assert!(events.after(Some("e2")).is_err());
        assert_eq!(ids(&events.after(Some("e0")).unwrap()), ["e1"]);
    }

    #[test]
    fn a_session_is_sent_as_its_events_and_then_those_that_follow() {
        use crate::collect::Source;
        use crate::fake_server::{FakeServer, TOKEN};
        use crate::push::Site;

        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), ID);
        let first = [start(ID), prompt("e1", 1, "First")];
        write(&log, &first);
        let source = Source {
            name: "copilot".to_string(),
            collector: &Copilot,
            root: root.path().to_path_buf(),
        };
        let server = FakeServer::start();
        let client = server.client();
        let site = Site::new(&client, TOKEN, "box", None);
        let mut held = None;
        let session = source.sessions().unwrap().remove(0);
        site.push(&source, &session, &mut held).unwrap();

        // Copilot moved the log, and wrote one more event
        fs::rename(&log, log.with_file_name("events.1.jsonl")).unwrap();
        let link = format!(r#"{{"previousFile":"events.1.jsonl","sessionId":"{ID}","version":1}}"#);
        let copy = start(ID).replacen('{', r#"{"checkpoint":true,"#, 1);
        let last = prompt("e2", 2, "More");
        write(&log, &[event("link", 2, LINK, &link), copy, last.clone()]);
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        let file = fs::File::options().write(true).open(&log).unwrap();
        file.set_modified(later).unwrap();
        let session = source.sessions().unwrap().remove(0);
        site.push(&source, &session, &mut held).unwrap();

        let sent = String::from_utf8(server.content("copilot", ID).unwrap()).unwrap();
        let [start, asked] = first;
        assert_eq!(sent, format!("{start}\n{asked}\n{last}\n"));
    }

    #[test]
    fn a_log_that_was_moved_is_read_with_the_files_before_it() {
        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), ID);
        let link = |file: &str| {
            let data = format!(r#"{{"previousFile":"{file}","sessionId":"{ID}","version":1}}"#);
            event("link", 9, LINK, &data)
        };
        // A copy of an event that an earlier file has
        let copy = |line: String| line.replacen('{', r#"{"checkpoint":true,"#, 1);
        write(
            &log.with_file_name("events.1.jsonl"),
            &[start(ID), prompt("e1", 1, "Hello")],
        );
        write(
            &log.with_file_name("events.2.jsonl"),
            &[
                link("events.1.jsonl"),
                copy(start(ID)),
                prompt("e2", 2, "More"),
            ],
        );
        write(
            &log,
            &[
                link("events.2.jsonl"),
                copy(start(ID)),
                copy(prompt("e2", 2, "More")),
                prompt("e3", 3, "Last"),
            ],
        );
        let events = Events { log: log.clone() };
        assert_eq!(ids(&events.after(None).unwrap()), ["e0", "e1", "e2", "e3"]);
        let cursor = "e1@2026-12-16T15:23:01.000Z";
        assert_eq!(ids(&events.after(Some(cursor)).unwrap()), ["e2", "e3"]);

        let session = Copilot.sessions(root.path()).unwrap().remove(0);
        assert_eq!(session.project, "-home-ada-my-app");
        let summary = Copilot.summary(&session).unwrap();
        assert_eq!(summary.title.as_deref(), Some("Hello"));
        assert_eq!(summary.messages, 3);

        // A file that is named and is gone, and one that is elsewhere
        fs::remove_file(log.with_file_name("events.1.jsonl")).unwrap();
        assert!(events.after(None).is_err());
        write(&log, &[link("../other/events.jsonl")]);
        assert!(events.after(None).is_err());
    }

    #[test]
    fn a_summary_counts_the_messages_and_takes_the_first_prompt_and_model() {
        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), ID);
        let asked = r#"{"content":"Look","source":"agent-a1"}"#;
        let asked = event("e1", 1, "user.message", asked).replacen('{', r#"{"agentId":"a1","#, 1);
        let lines = [
            start(ID),
            asked,
            prompt("e2", 2, "\\n Hello there \\nmore"),
            event(
                "e3",
                3,
                "assistant.reasoning",
                r#"{"reasoningId":"r","content":"Hm"}"#,
            ),
            event(
                "e4",
                4,
                "assistant.message",
                r#"{"messageId":"m","content":"","model":"answered","toolRequests":[{"toolCallId":"c","name":"view","arguments":{}}]}"#,
            ),
            event(
                "e5",
                5,
                "tool.execution_start",
                r#"{"toolCallId":"c","toolName":"view","arguments":{}}"#,
            ),
            event(
                "e6",
                6,
                "tool.execution_complete",
                r#"{"toolCallId":"c","success":true,"result":{"content":"ok"}}"#,
            ),
            event(
                "e7",
                7,
                "assistant.message",
                r#"{"messageId":"n","content":""}"#,
            ),
            event("e8", 8, "assistant.turn_end", r#"{"turnId":"0"}"#),
        ];
        let session = Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path: log.clone(),
            size: 0,
            modified: std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1),
        };
        write(&log, &lines);
        let expected = Summary {
            title: Some("Hello there".to_string()),
            model: Some("answered".to_string()),
            messages: 5,
            is_empty: false,
        };
        assert_eq!(Copilot.summary(&session).unwrap(), expected);

        write(&log, &lines[..2]);
        let summary = Copilot.summary(&session).unwrap();
        assert!(summary.is_empty);
        assert_eq!(summary.model.as_deref(), Some("chosen"));
    }
}
