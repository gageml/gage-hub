//! The collector of Grok Build sessions, each a directory at
//! `sessions/<directory>/<uuid>`.
//!
//! The content of a session is its `updates.jsonl`, which Grok only adds
//! to: one update of the session on each line, as Grok sent it to its own
//! interface. What else is in the directory is made from it or is not of
//! the conversation.
//!
//! `<directory>` names the directory that the sessions in it ran in, with
//! `%` and two hexadecimal digits for each byte that is not a letter, a
//! digit, or one of `-_.~`. A name that would be too long is another name,
//! and the directory is then in the file `.cwd` there.

use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::Value;

use crate::wire::is_uuid;

use super::{
    Collector, Content, Session, Summary, each_line, entries, project_of, root_of, title_of,
};

/// The file of a session directory that holds the conversation.
const UPDATES: &str = "updates.jsonl";

/// The file of a session directory that holds what Grok lists of it.
const SUMMARY: &str = "summary.json";

#[derive(Debug)]
pub struct Grok;

impl Collector for Grok {
    fn session_type(&self) -> &'static str {
        "grok"
    }

    fn content_format(&self) -> &'static str {
        "grok-updates 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        root_of("GROK_HOME", ".grok")
    }

    /// Grok keeps much else in its home, such as the working trees of its
    /// sessions.
    fn watched(&self, root: &Path) -> PathBuf {
        root.join("sessions")
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut sessions = Vec::new();
        for group in entries(&root.join("sessions"))? {
            let name = group.file_name().to_string_lossy().into_owned();
            // Gage runs its own agents in directories named this way. Their
            // sessions are not the user's.
            if name.contains("--gage-tmp-") || !group.path().is_dir() {
                continue;
            }
            let project = match directory_of(&group.path()) {
                Some(directory) => project_of(&directory),
                None => name,
            };
            for dir in entries(&group.path())? {
                let id = dir.file_name().to_string_lossy().into_owned();
                if !is_uuid(&id) {
                    continue;
                }
                let path = dir.path().join(UPDATES);
                let metadata = match fs::metadata(&path) {
                    Ok(metadata) => metadata,
                    // Not a session, or removed since the directory was read
                    Err(e) if is_absent(&e) => continue,
                    Err(e) => return Err(e.into()),
                };
                if !metadata.is_file() || is_hidden(&dir.path().join(SUMMARY)) {
                    continue;
                }
                sessions.push(Session {
                    id: id.clone(),
                    native_id: id,
                    project: project.clone(),
                    path,
                    size: metadata.len(),
                    modified: metadata.modified()?,
                });
            }
        }
        Ok(sessions)
    }

    fn content(&self, session: &Session) -> Content {
        Content::File(session.path.clone())
    }

    /// The directory is in the name of the directory that holds the one of
    /// the session, and no update says it.
    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        let group = session.path.parent().and_then(Path::parent);
        Ok(group.and_then(directory_of))
    }

    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut reading = Reading::default();
        each_line(&session.path, |line| {
            if let Ok(line) = serde_json::from_slice::<Value>(line) {
                reading.add(&line);
            }
        })?;
        Ok(reading.summary())
    }
}

/// Whether `error` says that a file is not there. A path through a file is
/// not a directory.
fn is_absent(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// The directory that the sessions in `group` ran in: what the name of
/// `group` says when that is a path, otherwise what its `.cwd` says.
fn directory_of(group: &Path) -> Option<PathBuf> {
    let name = group.file_name()?.to_str()?;
    if let Some(directory) = decoded(name).filter(|directory| is_path(directory)) {
        return Some(PathBuf::from(directory));
    }
    let directory = fs::read_to_string(group.join(".cwd")).ok()?;
    let directory = directory.trim();
    (!directory.is_empty()).then(|| PathBuf::from(directory))
}

/// Whether `text` is a path from a root, which a name that stands in for a
/// long directory never is.
fn is_path(text: &str) -> bool {
    text.starts_with('/') || (cfg!(windows) && text.chars().nth(1) == Some(':'))
}

/// `name` with each `%` and its two hexadecimal digits as the byte they
/// say. `None` when that is not text.
fn decoded(name: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(name.len());
    let mut rest = name.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let byte = after
            .first_chunk::<2>()
            .filter(|digits| first == b'%' && digits.iter().all(u8::is_ascii_hexdigit))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match byte {
            Some(byte) => {
                bytes.push(byte);
                rest = after.get(2..).unwrap_or_default();
            }
            None => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

/// What `summary.json` says of whether Grok lists a session.
#[derive(Deserialize)]
struct Listing {
    hidden: Option<bool>,
    session_kind: Option<String>,
}

impl Listing {
    /// Grok lists no session that a subagent ran, unless the file says
    /// otherwise.
    fn is_hidden(&self) -> bool {
        let of_subagent = || {
            let kind = self.session_kind.as_deref();
            kind.is_some_and(|kind| kind.starts_with("subagent"))
        };
        self.hidden.unwrap_or_else(of_subagent)
    }
}

/// Whether each summary read says that its session is hidden, with the
/// time and the size of the file then. The sources are looked through every
/// few seconds, and a summary changes only while its session runs.
type Hidden = HashMap<PathBuf, (SystemTime, u64, bool)>;

static HIDDEN: LazyLock<Mutex<Hidden>> = LazyLock::new(Mutex::default);

/// Whether the summary at `path` says that Grok does not list its session,
/// which is so for one that a subagent ran. Such a session is part of the
/// one that started it, and is not copied. A session with no summary that
/// can be read is not hidden.
fn is_hidden(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Some(key) = key_of(&metadata) else {
        return read_hidden(path);
    };
    if let Some((modified, len, hidden)) = HIDDEN.lock().expect("no holder panics").get(path)
        && (*modified, *len) == key
    {
        return *hidden;
    }
    let hidden = read_hidden(path);
    HIDDEN
        .lock()
        .expect("no holder panics")
        .insert(path.to_path_buf(), (key.0, key.1, hidden));
    hidden
}

fn key_of(metadata: &Metadata) -> Option<(SystemTime, u64)> {
    Some((metadata.modified().ok()?, metadata.len()))
}

fn read_hidden(path: &Path) -> bool {
    let listing = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Listing>(&bytes).ok());
    listing.is_some_and(|listing| listing.is_hidden())
}

/// What the updates read so far say of a session.
#[derive(Default)]
struct Reading {
    messages: u64,
    has_content: bool,
    /// The title that Grok or the user last gave the session.
    title: Option<String>,
    prompt_title: Option<String>,
    /// The model that the first prompt was for.
    model: Option<String>,
    /// The tool calls that ended, by their ids. An update can say again
    /// that one did.
    ended: Vec<String>,
}

impl Reading {
    fn add(&mut self, line: &Value) {
        // A line from before Grok wrote the method and the time is the
        // update alone.
        let params = line.get("params").unwrap_or(line);
        let Some(update) = params.get("update") else {
            return;
        };
        let is_extension = text(line, "method") == Some(EXTENSION);
        let meta = update.get("_meta");
        let flag = |key: &str| meta.and_then(|meta| meta.get(key)) == Some(&Value::Bool(true));
        let content = update.get("content");
        match (is_extension, text(update, "sessionUpdate")) {
            (false, Some("user_message_chunk")) => {
                self.messages += 1;
                if self.model.is_none() {
                    self.model = meta
                        .and_then(|meta| text(meta, "modelId"))
                        .map(String::from);
                }
                // What Grok itself put there, or a command that the user ran
                let is_command = content
                    .and_then(|content| content.pointer("/_meta/bash_command"))
                    .is_some();
                if flag("hostTurn") || is_command {
                    return;
                }
                self.has_content = true;
                if self.prompt_title.is_none() {
                    self.prompt_title = content.and_then(prompt_text).and_then(title_of);
                }
            }
            // What a command of Grok's own printed is not the model's.
            (false, Some("agent_message_chunk")) if flag("hostTurn") => {}
            (false, Some("agent_message_chunk")) => {
                self.messages += 1;
                self.has_content = true;
            }
            (false, Some("agent_thought_chunk" | "tool_call")) => {
                self.messages += 1;
                self.has_content = true;
            }
            (false, Some("tool_call_update")) => {
                let id = text(update, "toolCallId").unwrap_or_default();
                let has_ended = matches!(text(update, "status"), Some("completed" | "failed"));
                if has_ended && !self.ended.iter().any(|ended| ended == id) {
                    self.ended.push(id.to_string());
                    self.messages += 1;
                }
            }
            (false, Some("session_info_update")) => self.set_title(text(update, "title")),
            (true, Some("session_summary_generated")) => {
                self.set_title(text(update, "session_summary"));
            }
            _ => {}
        }
    }

    fn set_title(&mut self, title: Option<&str>) {
        if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
            self.title = Some(title.to_string());
        }
    }

    fn summary(self) -> Summary {
        Summary {
            title: self.title.or(self.prompt_title),
            model: self.model,
            messages: self.messages,
            is_empty: !self.has_content,
        }
    }
}

/// The method of a line whose update is one of Grok's own, and not one of
/// the protocol that its interface speaks.
const EXTENSION: &str = "_x.ai/session/update";

/// The string that `value` has at `key`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// What the user typed of the block `content` of a prompt, which is not
/// what the model was given when the prompt came while the model worked.
fn prompt_text(content: &Value) -> Option<&str> {
    if text(content, "type") != Some("text") {
        return None;
    }
    let typed = content
        .pointer("/_meta/displayText")
        .and_then(Value::as_str);
    typed.or_else(|| text(content, "text"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0198c7f2-4e5f-7a6b-8c7d-9e0f1a2b3c4d";

    const OTHER: &str = "0198c7f2-4e5f-7a6b-8c7d-9e0f1a2b3c4e";

    fn put(root: &Path, path: &str, content: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn a_session_is_a_directory_with_updates_that_grok_lists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let group = "sessions/%2Fhome%2Fada%2Fmy%20app";
        let id = |n: u32| format!("0198c7f2-4e5f-7a6b-8c7d-9e0f1a2b3c0{n}");
        put(root, &format!("{group}/{}/{UPDATES}", id(1)), "{}\n");
        put(root, &format!("{group}/{}/{SUMMARY}", id(1)), "{}");
        // One with no summary, and one whose summary is not whole
        put(root, &format!("{group}/{}/{UPDATES}", id(2)), "{}\n");
        put(root, &format!("{group}/{}/{UPDATES}", id(3)), "{}\n");
        put(root, &format!("{group}/{}/{SUMMARY}", id(3)), "{\"hid");
        // Those of a subagent, one that is hidden, and one that is shown
        // though a subagent ran it
        let kind = r#"{"session_kind":"subagent_resume"}"#;
        put(root, &format!("{group}/{}/{UPDATES}", id(4)), "{}\n");
        put(root, &format!("{group}/{}/{SUMMARY}", id(4)), kind);
        put(root, &format!("{group}/{}/{UPDATES}", id(5)), "{}\n");
        let hidden = r#"{"hidden":true}"#;
        put(root, &format!("{group}/{}/{SUMMARY}", id(5)), hidden);
        let shown = r#"{"session_kind":"subagent","hidden":false}"#;
        put(root, &format!("{group}/{}/{UPDATES}", id(6)), "{}\n");
        put(root, &format!("{group}/{}/{SUMMARY}", id(6)), shown);
        // What is not a session
        put(root, &format!("{group}/{}/{SUMMARY}", id(7)), "{}");
        put(root, &format!("{group}/notes/{UPDATES}"), "{}\n");
        put(root, &format!("{group}/{UPDATES}"), "{}\n");
        put(root, &format!("sessions/{}/{UPDATES}", id(8)), "{}\n");
        let own = "sessions/%2Fhome%2Fada--gage-tmp-1-cwd";
        put(root, &format!("{own}/{}/{UPDATES}", id(9)), "{}\n");

        let mut sessions = Grok.sessions(root).unwrap();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(ids, [id(1), id(2), id(3), id(6)]);
        let session = sessions.first().unwrap();
        assert_eq!(session.project, "-home-ada-my-app");
        assert_eq!(session.size, 3);
        let Content::File(path) = Grok.content(session) else {
            panic!("a Grok session is a file");
        };
        assert_eq!(path, root.join(format!("{group}/{}/{UPDATES}", id(1))));
        let directory = Grok.directory(session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my app")));
        assert_eq!(Grok.watched(root), root.join("sessions"));
    }

    #[test]
    fn a_summary_that_changed_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SUMMARY);
        fs::write(&path, r#"{"session_kind":"subagent"}"#).unwrap();
        assert!(is_hidden(&path));
        assert!(is_hidden(&path));
        fs::write(&path, r#"{"session_kind":"fork"}"#).unwrap();
        assert!(!is_hidden(&path));
        assert!(!is_hidden(&dir.path().join("none")));
    }

    #[test]
    fn a_long_directory_is_in_a_file_beside_its_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let group = "sessions/app-0123456789abcdef";
        put(root, &format!("{group}/{ID}/{UPDATES}"), "{}\n");
        let session = Grok.sessions(root).unwrap().remove(0);
        assert_eq!(session.project, "app-0123456789abcdef");
        assert_eq!(Grok.directory(&session).unwrap(), None);

        put(root, &format!("{group}/.cwd"), "/home/ada/long/app");
        let session = Grok.sessions(root).unwrap().remove(0);
        assert_eq!(session.project, "-home-ada-long-app");
        let directory = Grok.directory(&session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/long/app")));
    }

    #[test]
    fn the_name_of_a_directory_is_decoded_as_grok_encodes_it() {
        assert_eq!(decoded("%2Fhome%2Fada").as_deref(), Some("/home/ada"));
        assert_eq!(decoded("%2Fa%20b%2Ff%C3%BC").as_deref(), Some("/a b/fü"));
        assert_eq!(decoded("a-b_c.d~e").as_deref(), Some("a-b_c.d~e"));
        // What is not an encoded byte is as it is
        assert_eq!(decoded("100%").as_deref(), Some("100%"));
        assert_eq!(decoded("%zz%2").as_deref(), Some("%zz%2"));
        assert_eq!(decoded("%+f").as_deref(), Some("%+f"));
        assert_eq!(decoded("%ff"), None);
        assert!(is_path("/home/ada"));
        assert!(!is_path("app-0123456789abcdef"));
    }

    #[test]
    fn a_summary_counts_the_conversation_and_takes_the_title_grok_gave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(UPDATES);
        let acp = |update: &str| {
            format!(
                r#"{{"timestamp":1,"method":"session/update","params":{{"sessionId":"{ID}","update":{update},"_meta":{{"eventId":"{ID}-1"}}}}}}"#
            )
        };
        let own = |update: &str| {
            format!(
                r#"{{"timestamp":1,"method":"_x.ai/session/update","params":{{"sessionId":"{ID}","update":{update}}}}}"#
            )
        };
        let lines = [
            acp(
                r#"{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"/help"},"_meta":{"hostTurn":true}}"#,
            ),
            acp(
                r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"The commands"},"_meta":{"hostTurn":true}}"#,
            ),
            acp(
                r#"{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"! ls","_meta":{"bash_command":"ls"}}}"#,
            ),
        ];
        let said = [
            acp(
                r#"{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"\nFix it\nnow"},"_meta":{"modelId":"grok-x","promptIndex":0}}"#,
            ),
            acp(r#"{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Hm"}}"#),
            acp(
                r#"{"sessionUpdate":"tool_call","toolCallId":"c1","title":"bash","status":"pending","rawInput":{"command":"ls"}}"#,
            ),
            acp(r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"in_progress"}"#),
            acp(r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed"}"#),
            acp(r#"{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed"}"#),
            acp(
                r#"{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Done"}}"#,
            ),
            own(r#"{"sessionUpdate":"turn_completed","prompt_id":"p","stop_reason":"end_turn"}"#),
            // An update of Grok's own with the name of one of the protocol
            own(r#"{"sessionUpdate":"agent_message_chunk"}"#),
            // From before Grok wrote the method
            format!(
                r#"{{"sessionId":"{OTHER}","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"More"}}}}}}"#
            ),
            "{\"timestamp\":1,\"method\":\"session/update\",\"params\":{\"sessio".to_string(),
        ];
        let session = Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path: path.clone(),
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        };
        fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let summary = Grok.summary(&session).unwrap();
        assert_eq!((summary.messages, summary.is_empty), (2, true));

        let all = [lines.as_slice(), said.as_slice()].concat();
        fs::write(&path, all.join("\n")).unwrap();
        let summary = Grok.summary(&session).unwrap();
        let expected = Summary {
            title: Some("Fix it".to_string()),
            model: Some("grok-x".to_string()),
            messages: 8,
            is_empty: false,
        };
        assert_eq!(summary, expected);

        let titled = own(
            r#"{"sessionUpdate":"session_summary_generated","session_summary":" Fixing the build "}"#,
        );
        let cleared = acp(r#"{"sessionUpdate":"session_info_update","title":null}"#);
        fs::write(&path, format!("{}\n{titled}\n{cleared}\n", all.join("\n"))).unwrap();
        let title = Grok.summary(&session).unwrap().title;
        assert_eq!(title.as_deref(), Some("Fixing the build"));
        let renamed = acp(r#"{"sessionUpdate":"session_info_update","title":"Build"}"#);
        fs::write(&path, format!("{titled}\n{renamed}\n")).unwrap();
        let title = Grok.summary(&session).unwrap().title;
        assert_eq!(title.as_deref(), Some("Build"));
    }
}
