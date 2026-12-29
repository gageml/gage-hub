//! Reads Grok Build sessions, `grok-updates 1`.
//!
//! Each line is an update of the session as Grok sent it to its own
//! interface: a `method`, the time in seconds, and `params` with the
//! `update`. The method `session/update` is an update of the Agent Client
//! Protocol, and `_x.ai/session/update` one of Grok's own. The kind of an
//! update is its `sessionUpdate`. A line from before Grok wrote the method
//! is the `params` alone.
//!
//! What was said comes in chunks, and Grok writes the chunks of a response
//! that follow each other as one. A tool call is a `tool_call`, and its
//! result the first `tool_call_update` that says it completed or failed.
//! Grok only adds to the file, so the turns that a rewind left behind are
//! here too.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;

use serde_json::{Value, json};

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Reading, Session, Summary, ToolResult, ToolUse, call_text,
    count_at, read_all, str_at, title_of,
};

/// The method of a line whose update is one of Grok's own.
const EXTENSION: &str = "_x.ai/session/update";

/// How many of the units that Grok counts a cost in make a dollar.
const TICKS_PER_USD: f64 = 1e10;

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Grok::new(), content)
}

/// What reading a Grok session holds between its lines.
pub(crate) struct Grok {
    session: Session,
    /// The place of each call, by its id.
    calls: HashMap<String, usize>,
    /// The calls that ended. An update can say again that one did.
    ended: HashSet<String>,
    /// The arguments that an update gave a call whose own line had none.
    inputs: HashMap<String, String>,
    /// The title that Grok or the user last gave the session.
    title: Option<String>,
    prompt_title: Option<String>,
}

impl Grok {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            calls: HashMap::new(),
            ended: HashSet::new(),
            inputs: HashMap::new(),
            title: None,
            prompt_title: None,
        }
    }

    fn set_title(&mut self, title: Option<&str>) {
        if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
            self.title = Some(title.to_string());
        }
    }
}

impl Reading for Grok {
    fn add(&mut self, line: Line) -> Result<(), String> {
        if str_at(&line.value, "type") == Some(INVALID_ENTRY) {
            self.session.summary.line_count = i64::from(line.number);
            self.session.entries.push(Entry::invalid(line));
            return Ok(());
        }
        let is_extension = str_at(&line.value, "method") == Some(EXTENSION);
        let params = line.value.get("params").unwrap_or(&line.value);
        let update = params.get("update").unwrap_or(&Value::Null);
        let Some(kind) = str_at(update, "sessionUpdate") else {
            return Err(format!(
                "line {}: not a Grok session: the entry is not a session update",
                line.number
            ));
        };
        let at = time(&line.value, params);
        let summary = &mut self.session.summary;
        summary.line_count = i64::from(line.number);
        if let Some(at) = at {
            summary.add_time(at);
        }
        let mut message = None;
        let mut subtype = None;
        match (is_extension, kind) {
            (false, "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk") => {
                let content = update.get("content").unwrap_or(&Value::Null);
                subtype = str_at(content, "type");
                if summary.model.is_none() && kind == "user_message_chunk" {
                    summary.model = update
                        .pointer("/_meta/modelId")
                        .and_then(Value::as_str)
                        .map(String::from);
                }
                message = Some(chunk(line.number, kind, update, content));
            }
            (false, "tool_call") => {
                subtype = str_at(update, "status");
                let name = tool_name(update);
                let input = update.get("rawInput").unwrap_or(&Value::Null);
                message = Some(said("assistant", "tool_use", call_text(name, input)));
                if let Some(id) = str_at(update, "toolCallId")
                    && !self.calls.contains_key(id)
                {
                    self.calls
                        .insert(id.to_string(), self.session.tool_uses.len());
                    self.session.tool_uses.push(ToolUse {
                        id: id.to_string(),
                        name: name.to_string(),
                        line: line.number,
                        uuid: None,
                        timestamp: at,
                        input_raw: input.to_string(),
                        result: None,
                    });
                }
            }
            (false, "tool_call_update") => {
                subtype = str_at(update, "status");
                let id = str_at(update, "toolCallId").unwrap_or_default();
                if let Some(input) = update.get("rawInput").filter(|input| !input.is_null()) {
                    self.inputs
                        .entry(id.to_string())
                        .or_insert_with(|| input.to_string());
                }
                let has_ended = matches!(subtype, Some("completed" | "failed"));
                if has_ended && self.ended.insert(id.to_string()) {
                    let output = result_text(update);
                    let call = self.calls.get(id).copied();
                    if let Some(call) = call.and_then(|call| self.session.tool_uses.get_mut(call)) {
                        // The call had no arguments yet when Grok wrote it.
                        if call.input_raw == "null"
                            && let Some(input) = self.inputs.remove(id)
                        {
                            call.input_raw = input;
                        }
                        call.result = Some(ToolResult {
                            line: line.number,
                            uuid: None,
                            timestamp: at,
                            output: output.clone(),
                            is_error: subtype == Some("failed"),
                            raw: Some(update.to_string()),
                        });
                    }
                    message = Some(said("user", "tool_result", output));
                }
            }
            (false, "session_info_update") => self.set_title(str_at(update, "title")),
            (true, "session_summary_generated") => {
                self.set_title(str_at(update, "session_summary"));
            }
            (true, "turn_completed") => {
                if let Some(usage) = update.get("usage").filter(|usage| usage.is_object()) {
                    add_usage(&mut self.session.summary, usage);
                }
            }
            _ => {}
        }
        let summary = &mut self.session.summary;
        if let Some(message) = &message {
            let kind = (message.message_type, message.subtype);
            summary.message_count += i64::from(kind.0 != "system");
            if kind.0 == "assistant" || kind == ("user", "text") {
                summary.is_empty = false;
            }
            if self.prompt_title.is_none() && kind == ("user", "text") {
                self.prompt_title = title_of(&message.text);
            }
        }
        self.session.entries.push(Entry {
            line: line.number,
            // The id of an event starts over when Grok does, so it does not
            // name one line.
            uuid: None,
            entry_type: kind.to_string(),
            subtype: subtype.map(String::from),
            timestamp: at,
            raw: line.raw,
            message,
        });
        Ok(())
    }

    fn session(&mut self) -> &mut Session {
        &mut self.session
    }

    fn summary(&self) -> Result<Summary, String> {
        let mut summary = self.session.summary.clone();
        summary.title = self.title.clone().or_else(|| self.prompt_title.clone());
        Ok(summary)
    }
}

/// When a line was written: to the millisecond as the update says it,
/// otherwise to the second as the line does.
fn time(line: &Value, params: &Value) -> Option<i64> {
    let exact = params.pointer("/_meta/agentTimestampMs");
    let exact = exact.and_then(Value::as_i64).filter(|ms| *ms > 0);
    let seconds = || line.get("timestamp")?.as_i64().filter(|s| *s > 0);
    exact.or_else(|| seconds()?.checked_mul(1000))
}

fn said(message_type: &'static str, subtype: &'static str, text: String) -> Message {
    Message {
        message_type,
        subtype,
        text,
        attachments: None,
        ide_tags: None,
    }
}

/// The message that a chunk of the kind `kind` is. Its `content` is one
/// block: text, or something else that is attached.
fn chunk(number: u32, kind: &str, update: &Value, content: &Value) -> Message {
    let flag = |key: &str| update.pointer(&format!("/_meta/{key}")) == Some(&Value::Bool(true));
    // What Grok itself said, such as what a command of its own printed, and
    // not the model.
    let by_grok = flag("hostTurn");
    let is_command = content.pointer("/_meta/bash_command").is_some();
    let (message_type, subtype) = match kind {
        "user_message_chunk" if by_grok || is_command => ("user", "meta"),
        "user_message_chunk" => ("user", "text"),
        _ if by_grok => ("system", "meta"),
        "agent_thought_chunk" => ("assistant", "thinking"),
        _ => ("assistant", "text"),
    };
    let is_text = str_at(content, "type") == Some("text");
    // A prompt that came while the model worked has what the user typed
    // beside what the model was given.
    let typed = content
        .pointer("/_meta/displayText")
        .and_then(Value::as_str);
    let text = match typed.filter(|_| flag("interjection")) {
        Some(typed) => typed,
        None => str_at(content, "text").filter(|_| is_text).unwrap_or(""),
    };
    let attached = || {
        let mut block = content.clone();
        block
            .as_object_mut()?
            .insert("ref".to_string(), json!([number, 0]));
        Some(Value::Array(vec![block]).to_string())
    };
    Message {
        message_type,
        subtype,
        text: text.to_string(),
        attachments: if is_text { None } else { attached() },
        ide_tags: None,
    }
}

/// The name of the tool of a call: the one the model called it by, which
/// Grok notes beside the call, otherwise what Grok shows of the call.
fn tool_name(call: &Value) -> &str {
    let noted = call.get("_meta").and_then(|meta| meta.get("x.ai/tool"));
    let noted = noted.and_then(|tool| str_at(tool, "name"));
    let shown = || str_at(call, "title").filter(|title| !title.is_empty());
    let name = noted.filter(|name| !name.is_empty()).or_else(shown);
    name.or_else(|| str_at(call, "kind")).unwrap_or("tool")
}

/// What a tool gave, from the update that ended its call: the text of its
/// content, otherwise what the tool itself returned.
fn result_text(update: &Value) -> String {
    let content = update.get("content").and_then(Value::as_array);
    let texts = content.into_iter().flatten().filter_map(|item| {
        let block = item
            .get("content")
            .filter(|_| str_at(item, "type") == Some("content"))?;
        str_at(block, "text").filter(|_| str_at(block, "type") == Some("text"))
    });
    let text: String = texts.collect();
    if !text.is_empty() {
        return text;
    }
    match update.get("rawOutput") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(output)) => output.clone(),
        Some(output) => output.to_string(),
    }
}

/// Add the usage of one turn. Its input is every prompt token, cached or
/// not. Grok leaves out a cost that it does not know all of, and says when
/// one is of a part.
fn add_usage(summary: &mut Summary, usage: &Value) {
    summary.input_tokens += count_at(usage, "inputTokens");
    summary.output_tokens += count_at(usage, "outputTokens");
    summary.cached_tokens += count_at(usage, "cachedReadTokens");
    summary.cache_creation_input_tokens += count_at(usage, "cacheCreationTokens");
    let flag = |key: &str| usage.get(key).and_then(Value::as_bool) == Some(true);
    if flag("costIsPartial") || flag("usageIsIncomplete") {
        return;
    }
    if let Some(ticks) = usage.get("costUsdTicks").and_then(Value::as_i64) {
        let cost = ticks as f64 / TICKS_PER_USD;
        summary.cost_usd = Some(summary.cost_usd.unwrap_or(0.0) + cost);
    }
}
