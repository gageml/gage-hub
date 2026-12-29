//! Reads Gemini CLI sessions, `gemini-jsonl 1`.
//!
//! The first line says what the session is, and has no type. A line with an
//! `id` is a message, and its `type` says whose: `user`, `gemini`, or what
//! Gemini CLI itself told the user. Gemini CLI writes a message again, with
//! the same id, when it has more of it: the tokens of a response, its tool
//! calls, and then their results. The last of those lines is the message,
//! and the ones before it are not entries. One response is one entry with
//! its thoughts, its text, and its tool calls, each call with its result.
//!
//! A line with a name that starts with `$` changes what Gemini CLI resumes:
//! `$set` what the session says of itself, `$rewindTo` and `$patch` which
//! messages are left and what they hold. They are entries, and every
//! message stays as it was written, since it is what was said.

use std::collections::HashMap;
use std::io::BufRead;
use std::slice;

use serde_json::{Value, json};

use crate::{
    Entry, INVALID_ENTRY, Line, Message, Session, Summary, ToolResult, ToolUse, call_text,
    count_at, lines, str_at, timestamp, title_of,
};

/// The type of the entry of a line that says what the session is. Gemini
/// CLI gives such a line no type.
const HEADER: &str = "session";

/// What a line is kept as until the last line of each message is known.
enum Kept {
    Entry(Entry),
    Message(Line),
}

pub fn read(content: impl BufRead) -> Result<Session, String> {
    let mut session = Session::default();
    let mut kept: Vec<Option<Kept>> = Vec::new();
    // The place of the last line of each message, by its id
    let mut places: HashMap<String, usize> = HashMap::new();
    // When each tool call was first written, by its id. A later line of
    // its message has the time that the call ended.
    let mut started: HashMap<String, Option<i64>> = HashMap::new();
    let mut has_header = false;
    let mut name = None;
    for line in lines(content) {
        let line = line?;
        session.summary.add_line(&line);
        let value = &line.value;
        let control = ["$rewindTo", "$patch"]
            .into_iter()
            .find(|key| value.get(key).is_some());
        if str_at(value, "type") == Some(INVALID_ENTRY) {
            kept.push(Some(Kept::Entry(Entry::invalid(line))));
        } else if let Some(control) = control {
            kept.push(Some(Kept::Entry(entry(line, control))));
        } else if let Some(id) = str_at(value, "id") {
            for call in items(value.get("toolCalls")) {
                if let Some(id) = str_at(call, "id") {
                    started.entry(id.to_string()).or_insert(timestamp(call));
                }
            }
            if let Some(before) = places.insert(id.to_string(), kept.len())
                && let Some(before) = kept.get_mut(before)
            {
                *before = None;
            }
            kept.push(Some(Kept::Message(line)));
        } else if let Some(set) = value.get("$set").filter(|set| set.is_object()) {
            add_name(&mut name, set);
            kept.push(Some(Kept::Entry(entry(line, "$set"))));
        } else if str_at(value, "sessionId").is_some() && str_at(value, "projectHash").is_some() {
            has_header = true;
            add_name(&mut name, value);
            kept.push(Some(Kept::Entry(entry(line, HEADER))));
        }
    }
    if !has_header {
        return Err("not a Gemini CLI session: no line has the id of the session".to_string());
    }
    session.summary.is_empty = true;
    let mut prompt_title = None;
    for kept in kept.into_iter().flatten() {
        let line = match kept {
            Kept::Entry(entry) => {
                session.entries.push(entry);
                continue;
            }
            Kept::Message(line) => line,
        };
        let value = &line.value;
        let entry_type = str_at(value, "type").unwrap_or_default();
        let message = message(line.number, entry_type, value);
        match entry_type {
            "user" => {
                session.summary.message_count += 1;
                let said = text_of(value.get("content"), false);
                if is_prompt(&said) {
                    session.summary.is_empty = false;
                    if prompt_title.is_none() {
                        prompt_title = title_of(&said);
                    }
                }
            }
            "gemini" => {
                session.summary.message_count += 1;
                if message.as_ref().is_some_and(|m| !m.text.trim().is_empty()) {
                    session.summary.is_empty = false;
                }
                if session.summary.model.is_none() {
                    session.summary.model = str_at(value, "model").map(String::from);
                }
                if let Some(tokens) = value.get("tokens").filter(|tokens| tokens.is_object()) {
                    add_tokens(&mut session.summary, tokens);
                }
                tool_uses(&mut session.tool_uses, &started, &line);
            }
            _ => {}
        }
        session.entries.push(Entry {
            line: line.number,
            uuid: str_at(value, "id").map(String::from),
            entry_type: entry_type.to_string(),
            subtype: None,
            timestamp: timestamp(value),
            raw: line.raw,
            message,
        });
    }
    session.summary.title = name.or(prompt_title);
    Ok(session)
}

/// The entry of a line that is not a message.
fn entry(line: Line, entry_type: &str) -> Entry {
    Entry {
        line: line.number,
        uuid: None,
        entry_type: entry_type.to_string(),
        subtype: None,
        timestamp: None,
        raw: line.raw,
        message: None,
    }
}

/// Take the summary that Gemini CLI wrote of the session, when `said` has
/// one. Gemini CLI shows it in place of the first prompt.
fn add_name(name: &mut Option<String>, said: &Value) {
    if let Some(summary) = str_at(said, "summary") {
        *name = Some(summary.trim().to_string()).filter(|name| !name.is_empty());
    }
}

/// The tokens of one response. The prompt tokens that Gemini CLI counts
/// have the cached ones among them, and those of the tools apart.
fn add_tokens(summary: &mut Summary, tokens: &Value) {
    summary.input_tokens += count_at(tokens, "input") + count_at(tokens, "tool");
    summary.output_tokens += count_at(tokens, "output") + count_at(tokens, "thoughts");
    summary.cached_tokens += count_at(tokens, "cached");
}

/// Whether a message of the user is what a person asked of the model.
/// Gemini CLI takes one for a command or for context that it wrote itself
/// by how it starts, and does not resume a session that has no other.
fn is_prompt(said: &str) -> bool {
    let said = said.trim();
    !said.is_empty() && !said.starts_with(['/', '?']) && !is_context(said)
}

/// Whether what a message of the user says is context that Gemini CLI
/// wrote.
fn is_context(said: &str) -> bool {
    let said = said.trim_start();
    said.starts_with("<session_context>") || said.starts_with("<hook_context>")
}

/// The message a line is, when its type is one that says something.
fn message(number: u32, entry_type: &str, line: &Value) -> Option<Message> {
    let content = line.get("content");
    let (message_type, subtype, text) = match entry_type {
        "user" => {
            let said = text_of(content, false);
            let results = results_text(content);
            if said.trim().is_empty() && !results.is_empty() {
                ("user", "tool_result", results)
            } else if is_context(&said) {
                ("user", "meta", said)
            } else {
                ("user", "text", said)
            }
        }
        "gemini" => {
            let (subtype, text) = response(line);
            ("assistant", subtype, text)
        }
        "info" | "warning" | "error" => ("system", "meta", text_of(content, false)),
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

/// What a response holds and all that it says, in order: its thoughts, its
/// text, and its tool calls.
fn response(line: &Value) -> (&'static str, String) {
    let content = line.get("content");
    let thoughts = items(line.get("thoughts")).iter().map(|thought| {
        let part = |key| str_at(thought, key).unwrap_or_default().to_string();
        join([part("subject"), part("description")].into_iter(), "\n")
    });
    let thoughts = join(thoughts.chain([text_of(content, true)]), "\n\n");
    let recorded = items(line.get("toolCalls"));
    let calls: Vec<String> = if recorded.is_empty() {
        // A response that Gemini CLI wrote from what the model was sent
        // has its calls in its content.
        let calls = parts(content)
            .iter()
            .filter_map(|part| part.get("functionCall"));
        calls.map(call).collect()
    } else {
        recorded.iter().map(call).collect()
    };
    let subtype = if !calls.is_empty() {
        "tool_use"
    } else if !thoughts.is_empty() {
        "thinking"
    } else {
        "text"
    };
    let said = [thoughts, text_of(content, false)].into_iter().chain(calls);
    (subtype, join(said, "\n\n"))
}

fn call(call: &Value) -> String {
    call_text(
        str_at(call, "name").unwrap_or_default(),
        call.get("args").unwrap_or(&Value::Null),
    )
}

/// The members of a list, or none when `value` is not one.
fn items(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The parts of the content of a message, which is a list of parts or one
/// part.
fn parts(content: Option<&Value>) -> &[Value] {
    match content {
        Some(Value::Array(parts)) => parts,
        Some(Value::Null) | None => &[],
        Some(part) => slice::from_ref(part),
    }
}

/// The text of the content of a message: each part that is text or has
/// text, one after the other. Text that the model marked as a thought is
/// taken only when `thoughts` are asked for, and no other is then.
fn text_of(content: Option<&Value>, thoughts: bool) -> String {
    let texts = parts(content).iter().filter_map(|part| match part {
        Value::String(text) => (!thoughts).then_some(text.as_str()),
        part => {
            let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
            str_at(part, "text").filter(|_| is_thought == thoughts)
        }
    });
    texts.collect()
}

/// What the tools gave, of the parts of `content` that are the result of a
/// tool call.
fn results_text(content: Option<&Value>) -> String {
    let outputs = parts(content).iter().filter_map(|part| {
        let response = part.get("functionResponse")?.get("response")?;
        Some(output(response))
    });
    join(outputs, "\n\n")
}

/// What a tool gave, or why it failed, as Gemini CLI tells the model.
fn output(response: &Value) -> String {
    let said = str_at(response, "output").or_else(|| str_at(response, "error"));
    match (said, response.as_object()) {
        (Some(said), _) => said.to_string(),
        (None, Some(fields)) if fields.is_empty() => String::new(),
        (None, _) => response.to_string(),
    }
}

/// The texts that are not empty, with `between` between them.
fn join(texts: impl Iterator<Item = String>, between: &str) -> String {
    texts
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(between)
}

/// The parts of `content` that are a file or an image, each with a `ref`
/// to its line and its place in the content.
fn attachments(line: u32, content: Option<&Value>) -> Option<String> {
    let attached: Vec<Value> = parts(content)
        .iter()
        .enumerate()
        .filter(|(_, part)| part.get("inlineData").is_some() || part.get("fileData").is_some())
        .map(|(index, part)| {
            let mut part = part.clone();
            if let Some(object) = part.as_object_mut() {
                object.insert("ref".to_string(), json!([line, index]));
            }
            part
        })
        .collect();
    (!attached.is_empty()).then(|| Value::Array(attached).to_string())
}

/// Add the tool calls of the response in `line`, each with its result when
/// it has one. `started` has when each call was first written.
fn tool_uses(rows: &mut Vec<ToolUse>, started: &HashMap<String, Option<i64>>, line: &Line) {
    let uuid = || str_at(&line.value, "id").map(String::from);
    for call in items(line.value.get("toolCalls")) {
        let id = str_at(call, "id").unwrap_or_default();
        let result = call.get("result").filter(|result| match result {
            Value::Null => false,
            Value::Array(parts) => !parts.is_empty(),
            _ => true,
        });
        rows.push(ToolUse {
            id: id.to_string(),
            name: str_at(call, "name").unwrap_or_default().to_string(),
            line: line.number,
            uuid: uuid(),
            timestamp: started.get(id).copied().flatten().or(timestamp(call)),
            input_raw: call.get("args").unwrap_or(&Value::Null).to_string(),
            result: result.map(|result| ToolResult {
                line: line.number,
                uuid: uuid(),
                timestamp: timestamp(call),
                output: result_text(result),
                is_error: str_at(call, "status") == Some("error"),
                raw: Some(result.to_string()),
            }),
        });
    }
}

/// What the result of a tool call says: what the tool gave, and the text
/// beside it.
fn result_text(result: &Value) -> String {
    let texts = parts(Some(result)).iter().filter_map(|part| match part {
        Value::String(text) => Some(text.clone()),
        part => match part.get("functionResponse") {
            Some(given) => given.get("response").map(output),
            None => str_at(part, "text").map(String::from),
        },
    });
    join(texts, "\n\n")
}
