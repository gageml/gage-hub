//! Reads Pi sessions, `pi-jsonl 1`.
//!
//! The first line is a header. The entries after it form a tree, in which
//! each names the one it follows, and the rows are every entry of every
//! branch as the lines stand. One response is one entry with all of its
//! blocks.

use std::collections::HashMap;
use std::io::BufRead;

use serde_json::Value;

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Reading, Session, Summary, ToolResult, ToolUse,
    attachments, blocks, call_text, count_at, has_block, read_all, str_at, timestamp, title_of,
};

const HEADER: &str = "session";

/// The newest version of Pi's format this build reads.
const MAX_VERSION: u64 = 3;

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Pi::new(), content)
}

/// What reading a Pi session holds between its lines.
pub(crate) struct Pi {
    session: Session,
    /// The place of each call with no result yet, by its id.
    open: HashMap<String, usize>,
    has_header: bool,
    /// Pi shows the name a user gave in place of the first prompt. The last
    /// one counts, and it can be a cleared name.
    name: Option<String>,
    prompt_title: Option<String>,
    selected_model: Option<String>,
}

impl Pi {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            open: HashMap::new(),
            has_header: false,
            name: None,
            prompt_title: None,
            selected_model: None,
        }
    }
}

impl Reading for Pi {
    fn add(&mut self, line: Line) -> Result<(), String> {
        let session = &mut self.session;
        let entry_type = str_at(&line.value, "type");
        if !self.has_header && entry_type != Some(INVALID_ENTRY) {
            check_header(&line.value).map_err(|e| format!("line {}: {e}", line.number))?;
            self.has_header = true;
        }
        session.summary.add_line(&line);
        if let Some(usage) = usage(&line.value) {
            add_usage(&mut session.summary, usage);
        }
        match entry_type {
            Some("session_info") => {
                self.name = str_at(&line.value, "name").map(str::trim).map(String::from)
            }
            Some("model_change") if self.selected_model.is_none() => {
                self.selected_model = str_at(&line.value, "modelId").map(String::from);
            }
            Some("message")
                if session.summary.model.is_none() && role(&line.value) == Some("assistant") =>
            {
                session.summary.model = line
                    .value
                    .pointer("/message/model")
                    .and_then(Value::as_str)
                    .map(String::from);
            }
            _ => {}
        }
        tool_uses(&mut session.tool_uses, &mut self.open, &line);
        let Some(entry_type) = entry_type else {
            return Ok(());
        };
        let message = message(line.number, entry_type, &line.value);
        if let Some(message) = &message {
            let kind = (message.message_type, message.subtype);
            session.summary.message_count += i64::from(kind.0 != "system");
            if kind.0 == "assistant" || kind == ("user", "text") {
                session.summary.is_empty = false;
            }
            if self.prompt_title.is_none() && kind == ("user", "text") {
                self.prompt_title = title_of(&message.text);
            }
        }
        session.entries.push(Entry {
            line: line.number,
            // The header's id is the session's.
            uuid: str_at(&line.value, "id")
                .filter(|_| entry_type != HEADER)
                .map(String::from),
            subtype: subtype(entry_type, &line.value).map(String::from),
            entry_type: entry_type.to_string(),
            timestamp: timestamp(&line.value),
            raw: line.raw,
            message,
        });
        Ok(())
    }

    fn session(&mut self) -> &mut Session {
        &mut self.session
    }

    fn summary(&self) -> Result<Summary, String> {
        if !self.has_header {
            return Err("not a Pi session: there is no session header".to_string());
        }
        let mut summary = self.session.summary.clone();
        summary.model = summary.model.take().or_else(|| self.selected_model.clone());
        let name = self.name.clone().filter(|name| !name.is_empty());
        summary.title = name.or_else(|| self.prompt_title.clone());
        Ok(summary)
    }
}

fn check_header(line: &Value) -> Result<(), String> {
    if str_at(line, "type") != Some(HEADER) || str_at(line, "id").is_none() {
        return Err("not a Pi session: the first entry is not a session header".to_string());
    }
    // A header from before the format had versions names none.
    let version = line.get("version").and_then(Value::as_u64).unwrap_or(1);
    if version > MAX_VERSION {
        return Err(format!(
            "Pi session format version {version} is newer than {MAX_VERSION}, the latest this \
             server reads"
        ));
    }
    Ok(())
}

/// The usage a line has for one model request.
fn usage(line: &Value) -> Option<&Value> {
    let usage = match str_at(line, "type")? {
        "usage" | "compaction" | "branch_summary" => line.get("usage"),
        "message" if matches!(role(line), Some("assistant" | "toolResult")) => {
            line.pointer("/message/usage")
        }
        _ => None,
    };
    usage.filter(|usage| usage.is_object())
}

fn add_usage(summary: &mut Summary, usage: &Value) {
    let (read, written) = (count_at(usage, "cacheRead"), count_at(usage, "cacheWrite"));
    summary.input_tokens += count_at(usage, "input") + read + written;
    summary.output_tokens += count_at(usage, "output");
    summary.cached_tokens += read;
    summary.cache_creation_input_tokens += written;
    if let Some(cost) = usage.pointer("/cost/total").and_then(Value::as_f64) {
        summary.cost_usd = Some(summary.cost_usd.unwrap_or(0.0) + cost);
    }
}

/// The role of a `message` entry, as the latest version of the format names
/// it.
fn role(line: &Value) -> Option<&str> {
    match line.pointer("/message/role")?.as_str()? {
        "hookMessage" => Some("custom"),
        role => Some(role),
    }
}

/// What says more of an entry than its type.
fn subtype<'a>(entry_type: &str, line: &'a Value) -> Option<&'a str> {
    match entry_type {
        "message" => role(line),
        "custom" | "custom_message" => str_at(line, "customType"),
        "usage" => str_at(line, "kind"),
        _ => None,
    }
}

/// The message an entry is, when it is one.
fn message(number: u32, entry_type: &str, line: &Value) -> Option<Message> {
    let summary = || str_at(line, "summary").unwrap_or_default().to_string();
    let body = match entry_type {
        "message" => line.get("message")?,
        _ => line,
    };
    let content = body.get("content");
    let (message_type, subtype, text) = match entry_type {
        "message" => match role(line)? {
            "user" => ("user", "text", content_text(content)),
            "assistant" => (
                "assistant",
                assistant_subtype(content),
                assistant_text(content),
            ),
            "toolResult" => ("user", "tool_result", content_text(content)),
            "bashExecution" => ("user", "meta", command_text(body)),
            "custom" => ("user", "meta", content_text(content)),
            "system" => ("system", "meta", system_text(body)),
            _ => return None,
        },
        "custom_message" => ("user", "meta", content_text(content)),
        "branch_summary" => ("user", "meta", summary()),
        "compaction" => ("user", "compact_summary", summary()),
        _ => return None,
    };
    Some(Message {
        message_type,
        subtype,
        text,
        attachments: attachments(number, content),
        ide_tags: None,
    })
}

fn assistant_subtype(content: Option<&Value>) -> &'static str {
    if has_block(content, "toolCall") {
        "tool_use"
    } else if has_block(content, "thinking") {
        "thinking"
    } else {
        "text"
    }
}

/// Every block of a response in order.
fn assistant_text(content: Option<&Value>) -> String {
    let texts = blocks(content)
        .iter()
        .filter_map(|block| match str_at(block, "type")? {
            "text" => str_at(block, "text").map(String::from),
            "thinking" => str_at(block, "thinking").map(String::from),
            "toolCall" => Some(call_text(
                str_at(block, "name").unwrap_or_default(),
                block.get("arguments").unwrap_or(&Value::Null),
            )),
            _ => None,
        });
    join(texts)
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        content => blocks(content)
            .iter()
            .filter(|block| str_at(block, "type") == Some("text"))
            .filter_map(|block| str_at(block, "text"))
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

/// A shell command the user ran from Pi, then what it printed.
fn command_text(message: &Value) -> String {
    let part = |key| str_at(message, key).unwrap_or_default().to_string();
    join([part("command"), part("output")].into_iter())
}

/// A system message, then each section of the prompt that it sets.
fn system_text(message: &Value) -> String {
    let sections = message.get("sections").and_then(Value::as_object);
    let sections = sections
        .into_iter()
        .flat_map(|sections| sections.values())
        .filter_map(|section| section.as_str().map(String::from));
    join(
        [content_text(message.get("content"))]
            .into_iter()
            .chain(sections),
    )
}

/// The texts that are not empty, with a blank line between them.
fn join(texts: impl Iterator<Item = String>) -> String {
    texts
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Add the tool calls in `line`, or the result it has for an earlier one.
/// `open` gives the place of each call with no result yet, by its id.
fn tool_uses(rows: &mut Vec<ToolUse>, open: &mut HashMap<String, usize>, line: &Line) {
    let entry = &line.value;
    let Some(message) = entry
        .get("message")
        .filter(|_| str_at(entry, "type") == Some("message"))
    else {
        return;
    };
    let uuid = || str_at(entry, "id").map(String::from);
    match role(entry) {
        Some("assistant") => {
            for block in blocks(message.get("content")) {
                let Some(id) =
                    str_at(block, "id").filter(|_| str_at(block, "type") == Some("toolCall"))
                else {
                    continue;
                };
                open.insert(id.to_string(), rows.len());
                rows.push(ToolUse {
                    id: id.to_string(),
                    name: str_at(block, "name").unwrap_or_default().to_string(),
                    line: line.number,
                    uuid: uuid(),
                    timestamp: timestamp(entry),
                    input_raw: block.get("arguments").unwrap_or(&Value::Null).to_string(),
                    result: None,
                });
            }
        }
        Some("toolResult") => {
            let call = str_at(message, "toolCallId")
                .and_then(|id| open.remove(id))
                .and_then(|index| rows.get_mut(index));
            if let Some(call) = call {
                call.result = Some(ToolResult {
                    line: line.number,
                    uuid: uuid(),
                    timestamp: timestamp(entry),
                    output: content_text(message.get("content")),
                    is_error: message.get("isError").and_then(Value::as_bool) == Some(true),
                    raw: Some(message.to_string()),
                });
            }
        }
        _ => {}
    }
}
