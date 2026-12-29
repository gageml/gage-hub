//! The collector of Pi sessions, each a file at
//! `sessions/<project>/<time>_<id>.jsonl`.
//!
//! The time is when the session was created, and is also in the session's
//! header. The id is a UUID unless the user chose one.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::wire::{clean, is_uuid};

use super::{
    At, Collector, Content, Session, SessionFile, Summary, each_line, root_of, session_file_at,
    session_files, title_of,
};

#[derive(Debug)]
pub struct Pi;

impl Collector for Pi {
    fn session_type(&self) -> &'static str {
        "pi"
    }

    fn content_format(&self) -> &'static str {
        "pi-jsonl 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        root_of("PI_CODING_AGENT_DIR", ".pi/agent")
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let files = session_files(&root.join("sessions"))?;
        Ok(files.into_iter().filter_map(session).collect())
    }

    fn session_at(&self, root: &Path, path: &Path) -> anyhow::Result<At<Session>> {
        Ok(session_file_at(&root.join("sessions"), path)?.and_then(session))
    }

    fn content(&self, session: &Session) -> Content {
        Content::File(session.path.clone())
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

fn session(file: SessionFile) -> Option<Session> {
    let (created, native_id) = file.stem.split_once('_')?;
    if native_id.is_empty() {
        return None;
    }
    Some(Session {
        id: session_id(created, native_id),
        native_id: native_id.to_string(),
        project: file.project,
        path: file.path,
        size: file.size,
        modified: file.modified,
    })
}

/// What the records read so far say of a session.
#[derive(Default)]
struct Reading {
    messages: u64,
    has_content: bool,
    /// The name the session was last given. `Some(None)` is a name that was
    /// taken away again.
    name: Option<Option<String>>,
    prompt_title: Option<String>,
    /// The model that answered first, and the one first chosen.
    model: Option<String>,
    chosen_model: Option<String>,
}

impl Reading {
    fn add(&mut self, line: &Value) {
        match text(line, "type") {
            Some("session_info") => {
                let name = text(line, "name").map(str::trim).filter(|n| !n.is_empty());
                self.name = Some(name.map(String::from));
            }
            Some("model_change") if self.chosen_model.is_none() => {
                self.chosen_model = text(line, "modelId").map(String::from);
            }
            Some("message") => {
                let Some(message) = line.get("message") else {
                    return;
                };
                match text(message, "role") {
                    Some("user") => {
                        self.messages += 1;
                        self.has_content = true;
                        if self.prompt_title.is_none() {
                            self.prompt_title = title_of(&content_text(message.get("content")));
                        }
                    }
                    Some("assistant") => {
                        self.messages += 1;
                        self.has_content = true;
                        if self.model.is_none() {
                            self.model = text(message, "model").map(String::from);
                        }
                    }
                    // What a tool, a command, or an extension gave the model
                    Some("toolResult" | "bashExecution" | "custom" | "hookMessage") => {
                        self.messages += 1;
                    }
                    _ => {}
                }
            }
            Some("custom_message" | "branch_summary" | "compaction") => self.messages += 1,
            _ => {}
        }
    }

    /// Pi shows the name of a session in place of its first prompt.
    fn summary(self) -> Summary {
        Summary {
            title: self.name.flatten().or(self.prompt_title),
            model: self.model.or(self.chosen_model),
            messages: self.messages,
            is_empty: !self.has_content,
        }
    }
}

/// The string that `value` has at `key`.
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The text of the content of a message: a string as it is, or the text of
/// each block of text.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => {
            let texts = blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text")?.as_str());
            texts.collect::<Vec<_>>().join("\n\n")
        }
        _ => String::new(),
    }
}

fn session_id(created: &str, native_id: &str) -> String {
    if is_uuid(native_id) {
        native_id.to_string()
    } else {
        clean(&format!("{native_id}-{created}"))
    }
}
