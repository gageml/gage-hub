//! Reads GitHub Copilot CLI sessions, `copilot-events 1`.
//!
//! Each line is an event of Copilot's event log: it has a `type`, an `id`,
//! a `timestamp`, and what it is of in `data`. The first is of type
//! `session.start`. An event of a sub-agent names that agent in `agentId`.
//!
//! One response of a model is an `assistant.message` event, with its text
//! and the tool calls that it asks for, and its reasoning is an
//! `assistant.reasoning` event of its own. A tool that ran is a
//! `tool.execution_start` event and a `tool.execution_complete` event with
//! its result. Copilot writes the tokens of a session when it shuts the
//! session down.

use std::collections::HashMap;
use std::io::BufRead;

use serde_json::Value;

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Reading, Session, Summary, ToolResult, ToolUse,
    attachments, blocks, call_text, count_at, read_all, str_at, timestamp, title_of,
};

const HEADER: &str = "session.start";

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Copilot::new(), content)
}

/// What reading a Copilot session holds between its lines.
pub(crate) struct Copilot {
    session: Session,
    /// The place of each call, by its id. A call is in the response that
    /// asks for it and in the event of its start, whichever is first.
    calls: HashMap<String, usize>,
    has_header: bool,
    /// The model first chosen, which a session with no response has.
    chosen_model: Option<String>,
}

impl Copilot {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            calls: HashMap::new(),
            has_header: false,
            chosen_model: None,
        }
    }
}

impl Reading for Copilot {
    fn add(&mut self, line: Line) -> Result<(), String> {
        let session = &mut self.session;
        let entry_type = str_at(&line.value, "type");
        if !self.has_header && entry_type != Some(INVALID_ENTRY) {
            if entry_type != Some(HEADER) {
                return Err(format!(
                    "line {}: not a Copilot session: the first entry is not {HEADER}",
                    line.number
                ));
            }
            self.has_header = true;
        }
        let summary = &mut session.summary;
        summary.add_line(&line);
        let data = line.value.get("data").unwrap_or(&Value::Null);
        match entry_type {
            Some(HEADER) if self.chosen_model.is_none() => {
                self.chosen_model = str_at(data, "selectedModel").map(String::from);
            }
            Some("session.model_change") if self.chosen_model.is_none() => {
                self.chosen_model = str_at(data, "newModel").map(String::from);
            }
            Some("assistant.message") if summary.model.is_none() => {
                summary.model = str_at(data, "model").map(String::from);
            }
            Some("session.shutdown") => set_usage(summary, data),
            _ => {}
        }
        tool_uses(&mut session.tool_uses, &mut self.calls, &line);
        let Some(entry_type) = entry_type else {
            return Ok(());
        };
        let message = message(&line);
        if let Some(message) = &message {
            let kind = (message.message_type, message.subtype);
            summary.message_count += i64::from(kind.0 != "system");
            if kind.0 == "assistant" || kind == ("user", "text") {
                summary.is_empty = false;
            }
            if summary.title.is_none() && kind == ("user", "text") {
                summary.title = title_of(&message.text);
            }
        }
        session.entries.push(Entry {
            line: line.number,
            uuid: str_at(&line.value, "id").map(String::from),
            subtype: subtype(entry_type, data).map(String::from),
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
            return Err("not a Copilot session: there is no session.start".to_string());
        }
        let mut summary = self.session.summary.clone();
        summary.model = summary.model.take().or_else(|| self.chosen_model.clone());
        Ok(summary)
    }
}

/// Take the token totals that a `session.shutdown` event has for each
/// model. They are of the session so far, so the last ones count. The
/// input includes what was read from the cache and written to it.
fn set_usage(summary: &mut Summary, shutdown: &Value) {
    let Some(models) = shutdown.get("modelMetrics").and_then(Value::as_object) else {
        return;
    };
    let usages: Vec<&Value> = models
        .values()
        .filter_map(|model| model.get("usage"))
        .collect();
    let total = |key: &str| -> i64 { usages.iter().map(|usage| count_at(usage, key)).sum() };
    summary.input_tokens = total("inputTokens");
    summary.output_tokens = total("outputTokens");
    summary.cached_tokens = total("cacheReadTokens");
    summary.cache_creation_input_tokens = total("cacheWriteTokens");
}

/// What says more of an entry than its type.
fn subtype<'a>(entry_type: &str, data: &'a Value) -> Option<&'a str> {
    let key = match entry_type {
        "session.info" => "infoType",
        "session.warning" => "warningType",
        "session.error" => "errorType",
        "system.message" => "role",
        "tool.execution_start" => "toolName",
        "abort" => "reason",
        "skill.invoked" => "name",
        "hook.start" | "hook.end" => "hookType",
        kind if kind.starts_with("subagent.") => "agentName",
        _ => return None,
    };
    str_at(data, key)
}

/// The message a line is, when it is one.
fn message(line: &Line) -> Option<Message> {
    let event = &line.value;
    let data = event.get("data")?;
    let content = || str_at(data, "content").unwrap_or_default().to_string();
    let mut attached = None;
    let (message_type, subtype, text) = match str_at(event, "type")? {
        "user.message" => {
            attached = data.get("attachments");
            let subtype = if is_prompt(event, data) {
                "text"
            } else {
                "meta"
            };
            ("user", subtype, content())
        }
        "assistant.message" => {
            let calls = blocks(data.get("toolRequests"));
            let texts = [content()].into_iter().chain(calls.iter().map(|call| {
                call_text(
                    str_at(call, "name").unwrap_or_default(),
                    call.get("arguments").unwrap_or(&Value::Null),
                )
            }));
            let text = join(texts);
            if text.is_empty() {
                return None;
            }
            let subtype = if calls.is_empty() { "text" } else { "tool_use" };
            ("assistant", subtype, text)
        }
        "assistant.reasoning" => {
            let text = content();
            if text.is_empty() {
                return None;
            }
            ("assistant", "thinking", text)
        }
        "tool.execution_complete" => {
            attached = data.pointer("/result/contents");
            ("user", "tool_result", output(data))
        }
        "session.compaction_complete" => {
            let summary = str_at(data, "summaryContent").filter(|text| !text.trim().is_empty())?;
            ("user", "compact_summary", summary.to_string())
        }
        // What Copilot put in the conversation itself
        "system.notification" | "skill.invoked" => ("user", "meta", content()),
        "system.message" => ("system", "meta", content()),
        _ => return None,
    };
    Some(Message {
        message_type,
        subtype,
        text,
        attachments: attachments(line.number, attached),
        ide_tags: None,
    })
}

/// Whether a message of the user is what a person typed. Copilot writes
/// what a sub-agent is asked as a message of the user too, with the id of
/// that agent, and what it puts in a conversation itself, with a `source`.
fn is_prompt(event: &Value, data: &Value) -> bool {
    let is_of_agent = event.get("agentId").is_some_and(|id| !id.is_null());
    !is_of_agent && matches!(str_at(data, "source"), None | Some("user"))
}

/// What a tool gave the model, or why it failed.
fn output(complete: &Value) -> String {
    let result = complete.pointer("/result/content").and_then(Value::as_str);
    let error = complete.pointer("/error/message").and_then(Value::as_str);
    result.or(error).unwrap_or_default().to_string()
}

/// The texts that are not empty, with a blank line between them.
fn join(texts: impl Iterator<Item = String>) -> String {
    texts
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Add the tool calls in `line`, or the result it has for an earlier one.
/// `calls` gives the place of each call, by its id.
fn tool_uses(rows: &mut Vec<ToolUse>, calls: &mut HashMap<String, usize>, line: &Line) {
    let event = &line.value;
    let Some(data) = event.get("data") else {
        return;
    };
    let mut call = |id: &str, name: Option<&str>, arguments: Option<&Value>| {
        if calls.contains_key(id) {
            return;
        }
        calls.insert(id.to_string(), rows.len());
        rows.push(ToolUse {
            id: id.to_string(),
            name: name.unwrap_or_default().to_string(),
            line: line.number,
            uuid: str_at(event, "id").map(String::from),
            timestamp: timestamp(event),
            input_raw: arguments.unwrap_or(&Value::Null).to_string(),
            result: None,
        });
    };
    match str_at(event, "type") {
        Some("assistant.message") => {
            for request in blocks(data.get("toolRequests")) {
                if let Some(id) = str_at(request, "toolCallId") {
                    call(id, str_at(request, "name"), request.get("arguments"));
                }
            }
        }
        Some("tool.execution_start") => {
            if let Some(id) = str_at(data, "toolCallId") {
                call(id, str_at(data, "toolName"), data.get("arguments"));
            }
        }
        Some("tool.execution_complete") => {
            let row = str_at(data, "toolCallId")
                .and_then(|id| calls.get(id))
                .and_then(|index| rows.get_mut(*index));
            if let Some(row) = row {
                row.result = Some(ToolResult {
                    line: line.number,
                    uuid: str_at(event, "id").map(String::from),
                    timestamp: timestamp(event),
                    output: output(data),
                    is_error: data.get("success").and_then(Value::as_bool) == Some(false),
                    raw: Some(data.to_string()),
                });
            }
        }
        _ => {}
    }
}
