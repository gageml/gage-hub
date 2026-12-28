//! Reads Codex sessions, `codex-rollout 1`.
//!
//! Each line has a `type` and a `payload`, and the first is of type
//! `session_meta`. The messages are the `response_item` lines, which are the
//! conversation as the model saw it. The `event_msg` lines repeat some of
//! them, and are entries alone.
//!
//! A model often calls its tools from a script that it gives to one tool, so
//! its own call says little of what ran. Codex records each command, MCP
//! call, and patch as an `item_completed` event with its result, and the
//! tool uses are those. Sessions from before Codex wrote these events have
//! no tool uses, and their calls are messages alone.

use std::io::BufRead;

use serde_json::{Map, Value, json};

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Reading, Session, Summary, ToolResult, ToolUse, blocks,
    call_text, count_at, read_all, str_at, timestamp, title_of,
};

const HEADER: &str = "session_meta";

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Codex::new(), content)
}

/// What reading a Codex session holds between its lines.
pub(crate) struct Codex {
    session: Session,
    /// The calls with no output yet.
    open: Vec<OpenCall>,
    has_header: bool,
}

impl Codex {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            open: Vec::new(),
            has_header: false,
        }
    }
}

impl Reading for Codex {
    fn add(&mut self, line: Line) -> Result<(), String> {
        let session = &mut self.session;
        let entry_type = str_at(&line.value, "type");
        if !self.has_header && entry_type != Some(INVALID_ENTRY) {
            if entry_type != Some(HEADER) {
                return Err(format!(
                    "line {}: not a Codex session: the first entry is not {HEADER}",
                    line.number
                ));
            }
            self.has_header = true;
        }
        let summary = &mut session.summary;
        summary.add_line(&line);
        if summary.model.is_none() && entry_type == Some("turn_context") {
            summary.model = payload(&line.value)
                .and_then(|p| str_at(p, "model"))
                .map(String::from);
        }
        set_usage(summary, &line.value);
        tool_uses(&mut session.tool_uses, &mut self.open, &line);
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
            uuid: payload(&line.value)
                .filter(|_| entry_type == "response_item")
                .and_then(|p| str_at(p, "id"))
                .map(String::from),
            entry_type: entry_type.to_string(),
            subtype: payload_type(&line.value).map(String::from),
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
            return Err("not a Codex session: there is no session header".to_string());
        }
        Ok(self.session.summary.clone())
    }
}

fn payload(line: &Value) -> Option<&Value> {
    line.get("payload")
}

fn payload_type(line: &Value) -> Option<&str> {
    str_at(payload(line)?, "type")
}

/// Take the token totals a line has. They are of the whole session so far,
/// so the last ones count. The input includes what was cached.
fn set_usage(summary: &mut Summary, line: &Value) {
    let totals = match (str_at(line, "type"), payload_type(line)) {
        (Some("token_usage_record"), _) => line.pointer("/payload/thread_token_usage"),
        (Some("event_msg"), Some("token_count")) => line.pointer("/payload/info/total_token_usage"),
        _ => None,
    };
    if let Some(totals) = totals.filter(|totals| totals.is_object()) {
        summary.input_tokens = count_at(totals, "input_tokens");
        summary.output_tokens = count_at(totals, "output_tokens");
        summary.cached_tokens = count_at(totals, "cached_input_tokens");
        summary.cache_creation_input_tokens = count_at(totals, "cache_write_input_tokens");
    }
}

/// The message a line is, when it is one.
fn message(line: &Line) -> Option<Message> {
    let body = payload(&line.value)?;
    let (message_type, subtype, text) = match (str_at(&line.value, "type")?, str_at(body, "type")) {
        ("response_item", Some("message")) => {
            let text = content_text(body.get("content"));
            let (message_type, subtype) = match str_at(body, "role")? {
                "user" if is_prompt(body, &text) => ("user", "text"),
                "user" => ("user", "meta"),
                "assistant" => ("assistant", "text"),
                "developer" | "system" => ("system", "meta"),
                _ => return None,
            };
            (message_type, subtype, text)
        }
        ("response_item", Some("reasoning")) => {
            let text = reasoning_text(body);
            if text.is_empty() {
                return None;
            }
            ("assistant", "thinking", text)
        }
        ("response_item", Some("custom_tool_call")) => {
            let input = body.get("input").unwrap_or(&Value::Null);
            let name = str_at(body, "name").unwrap_or_default();
            ("assistant", "tool_use", call_text(name, input))
        }
        ("response_item", Some("function_call")) => (
            "assistant",
            "tool_use",
            call_text(&function_name(body), &function_arguments(body)),
        ),
        ("response_item", Some("local_shell_call")) => {
            let action = body.get("action").unwrap_or(&Value::Null);
            ("assistant", "tool_use", call_text("local_shell", action))
        }
        ("response_item", Some("custom_tool_call_output" | "function_call_output")) => {
            ("user", "tool_result", content_text(body.get("output")))
        }
        ("compacted", _) => {
            let text = str_at(body, "message").filter(|text| !text.trim().is_empty())?;
            ("user", "compact_summary", text.to_string())
        }
        _ => return None,
    };
    Some(Message {
        message_type,
        subtype,
        text,
        attachments: attachments(line.number, body.get("content")),
        ide_tags: None,
    })
}

/// Whether a message of the user role is what a person typed. Codex writes
/// context under the same role, and marks each content item with where it
/// came from. Earlier versions have no marks, and what Codex wrote then
/// opens with a tag.
fn is_prompt(message: &Value, text: &str) -> bool {
    let Some(marks) = message.get("internal_chat_message_metadata_passthrough") else {
        return !text.trim_start().starts_with('<');
    };
    let is_user_kind = blocks(marks.get("content_item_kinds"))
        .iter()
        .filter_map(Value::as_str)
        .any(|kind| kind.starts_with("user."));
    is_user_kind
        || blocks(marks.get("content_item_metadata"))
            .iter()
            .filter_map(|item| item.pointer("/provenance/type"))
            .any(|provenance| provenance == "user")
}

/// The tool's name under its namespace, as the model names an MCP tool.
fn function_name(call: &Value) -> String {
    let name = str_at(call, "name").unwrap_or_default();
    match str_at(call, "namespace") {
        Some(namespace) if !namespace.is_empty() => format!("{namespace}__{name}"),
        _ => name.to_string(),
    }
}

/// The arguments of a call, which are JSON in a string.
fn function_arguments(call: &Value) -> Value {
    let arguments = call.get("arguments").cloned().unwrap_or(Value::Null);
    match arguments.as_str().map(serde_json::from_str) {
        Some(Ok(decoded)) => decoded,
        _ => arguments,
    }
}

/// Content that is a string, or the text of each item that has one.
fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        content => blocks(content)
            .iter()
            .filter_map(|item| str_at(item, "text"))
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

/// The reasoning that can be read. Most of it is encrypted.
fn reasoning_text(reasoning: &Value) -> String {
    [reasoning.get("summary"), reasoning.get("content")]
        .into_iter()
        .map(content_text)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The content items without text, each with a `ref` to its line and its
/// place in the content. The types of those with text are not `text` here.
fn attachments(line: u32, content: Option<&Value>) -> Option<String> {
    let attached: Vec<Value> = blocks(content)
        .iter()
        .enumerate()
        .filter(|(_, item)| item.get("text").is_none())
        .map(|(index, item)| {
            let mut item = item.clone();
            if let Some(object) = item.as_object_mut() {
                object.insert("ref".to_string(), json!([line, index]));
            }
            item
        })
        .collect();
    (!attached.is_empty()).then(|| Value::Array(attached).to_string())
}

/// A call of the model that has no output yet.
struct OpenCall {
    id: String,
    line: u32,
    timestamp: Option<i64>,
    /// The places of the tool uses that ran under it.
    rows: Vec<usize>,
}

/// Add the tool use in `line`, or note the call or the output that it is.
///
/// An item does not name the call it ran under. It belongs to the last call
/// with no output yet, and has the lines of that call and its
/// output. An item with no such call has its own line.
fn tool_uses(rows: &mut Vec<ToolUse>, open: &mut Vec<OpenCall>, line: &Line) {
    let Some(body) = payload(&line.value) else {
        return;
    };
    match (str_at(&line.value, "type"), str_at(body, "type")) {
        (
            Some("response_item"),
            Some("custom_tool_call" | "function_call" | "local_shell_call"),
        ) => {
            if let Some(id) = str_at(body, "call_id") {
                open.push(OpenCall {
                    id: id.to_string(),
                    line: line.number,
                    timestamp: timestamp(&line.value),
                    rows: Vec::new(),
                });
            }
        }
        (Some("response_item"), Some("custom_tool_call_output" | "function_call_output")) => {
            let call = str_at(body, "call_id")
                .and_then(|id| open.iter().position(|call| call.id == id))
                .map(|index| open.remove(index));
            for index in call.into_iter().flat_map(|call| call.rows) {
                if let Some(result) = rows.get_mut(index).and_then(|row| row.result.as_mut()) {
                    result.line = line.number;
                }
            }
        }
        (Some("event_msg"), Some("item_completed")) => {
            let item = body.get("item").unwrap_or(&Value::Null);
            let (Some(id), Some(ran)) = (str_at(item, "id"), ran(item)) else {
                return;
            };
            let completed = timestamp(&line.value);
            let (call_line, started) = match open.last_mut() {
                Some(call) => {
                    call.rows.push(rows.len());
                    (call.line, call.timestamp)
                }
                None => (line.number, completed),
            };
            rows.push(ToolUse {
                id: id.to_string(),
                name: ran.name,
                line: call_line,
                uuid: None,
                timestamp: started,
                input_raw: ran.input.to_string(),
                result: Some(ToolResult {
                    line: line.number,
                    uuid: None,
                    timestamp: completed,
                    output: ran.output,
                    is_error: ran.is_error,
                    raw: Some(item.to_string()),
                }),
            });
        }
        _ => {}
    }
}

/// What an item says of the tool that ran.
struct Ran {
    name: String,
    input: Value,
    output: String,
    is_error: bool,
}

/// `None` for an item that is not of a tool.
fn ran(item: &Value) -> Option<Ran> {
    let text = |key| str_at(item, key).unwrap_or_default();
    let is_completed = text("status") == "completed";
    Some(match str_at(item, "type")? {
        "CommandExecution" => Ran {
            name: "exec_command".to_string(),
            input: part_of(item, &["command", "cwd"]),
            output: text("aggregated_output").to_string(),
            is_error: match item.get("exit_code").and_then(Value::as_i64) {
                Some(code) => code != 0,
                None => !is_completed,
            },
        },
        "McpToolCall" => {
            let error = item.get("error").filter(|error| !error.is_null());
            let is_error = item.pointer("/result/isError").and_then(Value::as_bool) == Some(true);
            Ran {
                name: format!("mcp__{}__{}", text("server"), text("tool")),
                input: item.get("arguments").cloned().unwrap_or(Value::Null),
                output: match error {
                    Some(error) => {
                        str_at(error, "message").map_or_else(|| error.to_string(), String::from)
                    }
                    None => content_text(item.pointer("/result/content")),
                },
                is_error: is_error || error.is_some() || text("status") == "failed",
            }
        }
        "FileChange" => {
            let changes = item.get("changes").and_then(Value::as_object);
            let changes: Map<String, Value> = changes
                .into_iter()
                .flatten()
                .map(|(path, change)| (path.clone(), part_of(change, &["type", "move_path"])))
                .collect();
            Ran {
                name: "apply_patch".to_string(),
                input: json!({ "changes": changes }),
                output: [text("stdout"), text("stderr")]
                    .into_iter()
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                is_error: !is_completed,
            }
        }
        _ => return None,
    })
}

/// The members of `value` named in `keys` that are not null.
fn part_of(value: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .filter_map(|key| Some((key.to_string(), value.get(key)?.clone())))
        .filter(|(_, member)| !member.is_null())
        .collect::<Map<_, _>>()
        .into()
}
