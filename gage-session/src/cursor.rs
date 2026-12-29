//! Reads Cursor CLI sessions, `cursor-jsonl 1`.
//!
//! The first line is for the session, with what Cursor keeps of it under
//! `meta`. It comes again with each push, and the last one counts. Each
//! other line is a message, with the JSON that Cursor stored in `data`: a
//! role, and content that is text or a list of blocks. A message can come
//! twice, when a push was cut off or Cursor took messages out of its store,
//! and the first one counts.
//!
//! One response is one message with all of its blocks, and the results of
//! its tool calls are the message of role `tool` after it. Cursor records
//! no tokens and no cost, and the time of a prompt alone.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;

use chrono::NaiveDateTime;
use serde_json::Value;

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Reading, Session, Summary, ToolResult, ToolUse,
    attachments, blocks, call_text, has_block, read_all, str_at, title_of,
};

const HEADER: &str = "session";

/// The name that Cursor gives a session until it has one.
const NO_NAME: &str = "New Agent";

/// What Cursor puts around a prompt, after the context that it adds.
const PROMPT: (&str, &str) = ("<user_query>", "</user_query>");

/// What Cursor puts around the time of a prompt.
const TIME: (&str, &str) = ("<timestamp>", "</timestamp>");

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Cursor::new(), content)
}

/// What reading a Cursor session holds between its lines.
pub(crate) struct Cursor {
    session: Session,
    /// The place of each call with no result yet, by its id.
    open: HashMap<String, usize>,
    /// The ids of the messages read.
    seen: HashSet<String>,
    has_header: bool,
    /// The name of the session, as the last line for the session has it.
    name: Option<String>,
    /// The model that Cursor says was used last.
    last_model: Option<String>,
    prompt_title: Option<String>,
}

impl Cursor {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            open: HashMap::new(),
            seen: HashSet::new(),
            has_header: false,
            name: None,
            last_model: None,
            prompt_title: None,
        }
    }
}

impl Reading for Cursor {
    fn add(&mut self, line: Line) -> Result<(), String> {
        let session = &mut self.session;
        let entry_type = str_at(&line.value, "type");
        if !self.has_header && entry_type != Some(INVALID_ENTRY) {
            if entry_type != Some(HEADER) || str_at(&line.value, "id").is_none() {
                return Err(format!(
                    "line {}: not a Cursor session: the first entry is not a session header",
                    line.number
                ));
            }
            self.has_header = true;
        }
        session.summary.line_count = i64::from(line.number);
        let Some(entry_type) = entry_type else {
            return Ok(());
        };
        let data = line.value.get("data").unwrap_or(&Value::Null);
        let id = str_at(&line.value, "id").filter(|_| entry_type != HEADER);
        let mut timestamp = None;
        let mut message = None;
        match entry_type {
            HEADER => {
                let meta = line.value.get("meta").unwrap_or(&Value::Null);
                self.name = str_at(meta, "name").map(str::trim).map(String::from);
                self.last_model = str_at(meta, "lastUsedModel").map(String::from);
                timestamp = meta.get("createdAt").and_then(Value::as_i64);
            }
            "message" => {
                if !id.is_none_or(|id| self.seen.insert(id.to_string())) {
                    return Ok(());
                }
                if session.summary.model.is_none() && str_at(data, "role") == Some("assistant") {
                    session.summary.model = model(data.get("content")).map(String::from);
                }
                tool_uses(&mut session.tool_uses, &mut self.open, &line, data);
                message = message_of(line.number, data);
                timestamp = prompt_time(data);
            }
            _ => {}
        }
        if let Some(message) = &message {
            let kind = (message.message_type, message.subtype);
            session.summary.message_count += i64::from(kind.0 != "system" && kind.1 != "meta");
            if kind.0 == "assistant" || kind == ("user", "text") {
                session.summary.is_empty = false;
            }
            if self.prompt_title.is_none() && kind == ("user", "text") {
                self.prompt_title = title_of(&message.text);
            }
        }
        if let Some(at) = timestamp {
            session.summary.add_time(at);
        }
        session.entries.push(Entry {
            line: line.number,
            uuid: id.map(String::from),
            subtype: str_at(data, "role").map(String::from),
            entry_type: entry_type.to_string(),
            timestamp,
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
            return Err("not a Cursor session: there is no session header".to_string());
        }
        let mut summary = self.session.summary.clone();
        summary.model = summary.model.take().or_else(|| self.last_model.clone());
        let name = self.name.clone();
        let name = name.filter(|name| !name.is_empty() && name != NO_NAME);
        summary.title = name.or_else(|| self.prompt_title.clone());
        Ok(summary)
    }
}

/// The model that a block of a response names.
fn model(content: Option<&Value>) -> Option<&str> {
    let mut names = blocks(content)
        .iter()
        .filter_map(|block| block.pointer("/providerOptions/cursor/modelName")?.as_str());
    names.next()
}

/// The message that the JSON Cursor stored is. `None` for a response with
/// nothing in it, which Cursor stores for a step that it gave up.
fn message_of(number: u32, data: &Value) -> Option<Message> {
    let content = data.get("content");
    let mut ide_tags = None;
    let (message_type, subtype, text) = match str_at(data, "role")? {
        "system" => ("system", "meta", content_text(content)),
        "user" if is_summary(data) => ("user", "compact_summary", content_text(content)),
        "user" => {
            let said = content_text(content);
            match between(&said, PROMPT) {
                Some((before, prompt)) => {
                    ide_tags = Some(before.trim().to_string()).filter(|tags| !tags.is_empty());
                    ("user", "text", prompt.trim().to_string())
                }
                // What Cursor adds before a prompt is all in tags.
                None if said.trim_start().starts_with('<') => ("user", "meta", said),
                None => ("user", "text", said),
            }
        }
        "assistant" if blocks(content).is_empty() && content_text(content).is_empty() => {
            return None;
        }
        "assistant" => (
            "assistant",
            assistant_subtype(content),
            assistant_text(content),
        ),
        "tool" => ("user", "tool_result", join(results(content).map(output))),
        _ => return None,
    };
    Some(Message {
        message_type,
        subtype,
        text,
        attachments: attachments(number, content),
        ide_tags,
    })
}

/// Whether a message is what Cursor wrote in place of the messages before.
fn is_summary(data: &Value) -> bool {
    let is_summary = data.pointer("/providerOptions/cursor/isSummary");
    is_summary.and_then(Value::as_bool) == Some(true)
}

/// What is before the first of `marks` in `text`, and what is between the
/// two.
fn between<'a>(text: &'a str, marks: (&str, &str)) -> Option<(&'a str, &'a str)> {
    let (before, rest) = text.split_once(marks.0)?;
    let (inside, _) = rest.split_once(marks.1)?;
    Some((before, inside))
}

/// The time that Cursor wrote before a prompt, to the minute, as in
/// `Thursday, Sep 3, 2026, 6:52 AM (UTC-7)`. `None` when there is none or
/// it is written another way.
fn prompt_time(data: &Value) -> Option<i64> {
    if str_at(data, "role") != Some("user") {
        return None;
    }
    let said = content_text(data.get("content"));
    let (_, time) = between(&said, TIME)?;
    let (local, zone) = time.trim().rsplit_once(" (UTC")?;
    let zone = zone.strip_suffix(')')?;
    let ahead = if zone.is_empty() {
        0
    } else {
        let (sign, by) = zone.split_at_checked(1)?;
        let (hours, minutes) = by.split_once(':').unwrap_or((by, "0"));
        let by = hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?;
        match sign {
            "+" => by,
            "-" => -by,
            _ => return None,
        }
    };
    let local = NaiveDateTime::parse_from_str(local, "%A, %b %d, %Y, %I:%M %p").ok()?;
    Some(local.and_utc().timestamp_millis() - ahead * 60_000)
}

fn assistant_subtype(content: Option<&Value>) -> &'static str {
    if has_block(content, "tool-call") {
        "tool_use"
    } else if has_block(content, "reasoning") {
        "thinking"
    } else {
        "text"
    }
}

/// Every block of a response in order.
fn assistant_text(content: Option<&Value>) -> String {
    if let Some(Value::String(text)) = content {
        return text.clone();
    }
    let texts = blocks(content)
        .iter()
        .filter_map(|block| match str_at(block, "type")? {
            "text" | "reasoning" => str_at(block, "text").map(String::from),
            "tool-call" => Some(call_text(
                str_at(block, "toolName").unwrap_or_default(),
                block.get("args").unwrap_or(&Value::Null),
            )),
            _ => None,
        });
    join(texts)
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        content => join(
            blocks(content)
                .iter()
                .filter(|block| str_at(block, "type") == Some("text"))
                .filter_map(|block| str_at(block, "text").map(String::from)),
        ),
    }
}

/// The results in the content of a message of role `tool`.
fn results(content: Option<&Value>) -> impl Iterator<Item = &Value> {
    let blocks = blocks(content).iter();
    blocks.filter(|block| str_at(block, "type") == Some("tool-result"))
}

/// What a tool gave: text, the text of blocks, or else JSON.
fn output(result: &Value) -> String {
    match result.get("result") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(_)) if has_block(result.get("result"), "text") => {
            content_text(result.get("result"))
        }
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// The texts that are not empty, with a blank line between them.
fn join(texts: impl Iterator<Item = String>) -> String {
    texts
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Add the tool calls of the message `data`, or the results it has for
/// earlier ones. `open` gives the place of each call with no result yet, by
/// its id.
fn tool_uses(
    rows: &mut Vec<ToolUse>,
    open: &mut HashMap<String, usize>,
    line: &Line,
    data: &Value,
) {
    let uuid = || str_at(&line.value, "id").map(String::from);
    let content = data.get("content");
    match str_at(data, "role") {
        Some("assistant") => {
            for block in blocks(content) {
                let Some(id) = str_at(block, "toolCallId")
                    .filter(|_| str_at(block, "type") == Some("tool-call"))
                else {
                    continue;
                };
                open.insert(id.to_string(), rows.len());
                rows.push(ToolUse {
                    id: id.to_string(),
                    name: str_at(block, "toolName").unwrap_or_default().to_string(),
                    line: line.number,
                    uuid: uuid(),
                    timestamp: None,
                    input_raw: block.get("args").unwrap_or(&Value::Null).to_string(),
                    result: None,
                });
            }
        }
        Some("tool") => {
            // Cursor says of the message that the tool failed, which is of
            // its result when it has one.
            let failed = data.pointer("/providerOptions/cursor/highLevelToolCallResult/isError");
            let failed = failed.and_then(Value::as_bool) == Some(true);
            let failed = failed && results(content).count() == 1;
            for result in results(content) {
                let call = str_at(result, "toolCallId")
                    .and_then(|id| open.remove(id))
                    .and_then(|index| rows.get_mut(index));
                if let Some(call) = call {
                    let is_error = result.get("isError").and_then(Value::as_bool) == Some(true);
                    call.result = Some(ToolResult {
                        line: line.number,
                        uuid: uuid(),
                        timestamp: None,
                        output: output(result),
                        is_error: is_error || failed,
                        raw: Some(result.to_string()),
                    });
                }
            }
        }
        _ => {}
    }
}
