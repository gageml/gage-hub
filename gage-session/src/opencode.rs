//! Reads OpenCode sessions, `opencode-jsonl 1`.
//!
//! Each line is a row of OpenCode's database: a `session`, a `message`, or
//! a `part` of the message before it, with what OpenCode itself stored in
//! `data`. The line for the session comes again with each push, and the
//! last one counts. A message can come twice, when a push was cut off, and
//! the first one counts.
//!
//! What a message says is in its parts, so a part is a row of the
//! `message` table. A tool call and its result are one part.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;

use serde_json::Value;

use crate::{
    Entry, Line, Message, Session, Summary, ToolResult, ToolUse, call_text, count_at, lines,
    str_at, title_of,
};

/// How the title starts that OpenCode gives a session until it has one.
const NO_TITLE: &str = "New session - ";

pub fn read(content: impl BufRead) -> Result<Session, String> {
    let mut session = Session::default();
    let mut seen = HashSet::new();
    // The role of each message, and whether it sums up the ones before
    let mut messages: HashMap<String, (&'static str, bool)> = HashMap::new();
    let mut title = None;
    let mut prompt_title = None;
    session.summary.is_empty = true;
    for line in lines(content) {
        let line = line?;
        session.summary.line_count = i64::from(line.number);
        let Some(entry_type) = str_at(&line.value, "type") else {
            continue;
        };
        let id = str_at(&line.value, "id");
        let data = line.value.get("data").unwrap_or(&Value::Null);
        match entry_type {
            "session" => {
                title = str_at(&line.value, "title")
                    .filter(|title| !title.is_empty() && !title.starts_with(NO_TITLE))
                    .map(String::from);
            }
            _ if !id.is_none_or(|id| seen.insert(id.to_string())) => continue,
            _ => {}
        }
        let at = line.value.get("time_created").and_then(Value::as_i64);
        let mut message = None;
        let mut subtype = None;
        match entry_type {
            "message" => {
                subtype = str_at(data, "role");
                let role = match subtype {
                    Some("user") => "user",
                    _ => "assistant",
                };
                let is_summary = data.get("summary").and_then(Value::as_bool) == Some(true);
                if let Some(id) = id {
                    messages.insert(id.to_string(), (role, is_summary));
                }
                session.summary.message_count += 1;
                add_message(&mut session.summary, data);
            }
            "part" => {
                subtype = str_at(data, "type");
                let of = str_at(&line.value, "message_id").and_then(|id| messages.get(id));
                message = of.and_then(|(role, is_summary)| part_message(role, *is_summary, data));
                session.tool_uses.extend(tool_use(&line, data, at));
            }
            _ => {}
        }
        if let Some(message) = &message {
            session.summary.is_empty = false;
            if prompt_title.is_none() && (message.message_type, message.subtype) == ("user", "text")
            {
                prompt_title = title_of(&message.text);
            }
        }
        if entry_type != "session"
            && let Some(at) = at
        {
            session.summary.add_time(at);
        }
        session.entries.push(Entry {
            line: line.number,
            uuid: id.map(String::from),
            subtype: subtype.map(String::from),
            entry_type: entry_type.to_string(),
            timestamp: at,
            raw: line.raw,
            message,
        });
    }
    session.summary.title = title.or(prompt_title);
    Ok(session)
}

/// Add the model, tokens, and cost of a response.
fn add_message(summary: &mut Summary, data: &Value) {
    if summary.model.is_none() {
        summary.model = str_at(data, "modelID").map(String::from);
    }
    if let Some(tokens) = data.get("tokens") {
        let cache = tokens.get("cache").unwrap_or(&Value::Null);
        let (read, written) = (count_at(cache, "read"), count_at(cache, "write"));
        summary.input_tokens += count_at(tokens, "input") + read + written;
        summary.output_tokens += count_at(tokens, "output") + count_at(tokens, "reasoning");
        summary.cached_tokens += read;
        summary.cache_creation_input_tokens += written;
    }
    if let Some(cost) = data.get("cost").and_then(Value::as_f64) {
        summary.cost_usd = Some(summary.cost_usd.unwrap_or(0.0) + cost);
    }
}

/// What a part says in the conversation. `None` for the marks that OpenCode
/// puts between steps.
fn part_message(role: &'static str, is_summary: bool, part: &Value) -> Option<Message> {
    let text = || str_at(part, "text").unwrap_or_default().to_string();
    let (subtype, text) = match str_at(part, "type")? {
        // OpenCode adds text to a prompt, such as the content of a file.
        "text" if part.get("synthetic").and_then(Value::as_bool) == Some(true) => ("meta", text()),
        "text" if is_summary => ("compact_summary", text()),
        "text" => ("text", text()),
        "reasoning" => ("thinking", text()),
        "tool" => {
            let state = part.get("state").unwrap_or(&Value::Null);
            let call = call_text(
                str_at(part, "tool").unwrap_or_default(),
                state.get("input").unwrap_or(&Value::Null),
            );
            let text = match output(state) {
                Some(output) if !output.is_empty() => format!("{call}\n\n{output}"),
                _ => call,
            };
            ("tool_use", text)
        }
        _ => return None,
    };
    Some(Message {
        message_type: role,
        subtype,
        text,
        attachments: None,
        ide_tags: None,
    })
}

/// What a tool gave, or why it failed. `None` while it has done neither.
fn output(state: &Value) -> Option<&str> {
    match str_at(state, "status")? {
        "completed" => Some(str_at(state, "output").unwrap_or_default()),
        "error" => Some(str_at(state, "error").unwrap_or_default()),
        _ => None,
    }
}

fn tool_use(line: &Line, part: &Value, at: Option<i64>) -> Option<ToolUse> {
    if str_at(part, "type") != Some("tool") {
        return None;
    }
    let state = part.get("state")?;
    let uuid = || str_at(&line.value, "id").map(String::from);
    let time = |key| state.get("time")?.get(key)?.as_i64();
    Some(ToolUse {
        id: str_at(part, "callID").unwrap_or_default().to_string(),
        name: str_at(part, "tool").unwrap_or_default().to_string(),
        line: line.number,
        uuid: uuid(),
        timestamp: time("start").or(at),
        input_raw: state.get("input").unwrap_or(&Value::Null).to_string(),
        result: output(state).map(|output| ToolResult {
            line: line.number,
            uuid: uuid(),
            timestamp: time("end"),
            output: output.to_string(),
            is_error: str_at(state, "status") == Some("error"),
            raw: state.get("metadata").map(Value::to_string),
        }),
    })
}
