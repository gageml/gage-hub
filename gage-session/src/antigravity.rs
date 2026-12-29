//! Reads Antigravity conversations, `antigravity-jsonl 1`.
//!
//! Each line is made by the collector from a row of the conversation's
//! database: the `conversation`, a `step`, or a `generation`, which is one
//! call of the model with its tokens. The fields have the names that
//! Antigravity gives them, and a step has only those that the collector
//! reads. The line for the conversation comes again with each push, and the
//! last one counts. A step or a generation can come twice, when a push was
//! cut off, and the first one counts.
//!
//! A response of the model is one step with its thinking, its text, and its
//! tool calls. Each tool call then has a step of its own, which holds the
//! call again and what came of it.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;

use chrono::DateTime;
use serde_json::Value;

use crate::{
    Entry, Line, Message, Session, Summary, ToolResult, ToolUse, call_text, count_at, lines,
    str_at, title_of,
};

/// The status of a step that is done, and of one that failed.
const DONE: i64 = 3;
const FAILED: i64 = 7;

pub fn read(content: impl BufRead) -> Result<Session, String> {
    let mut session = Session::default();
    let mut seen = HashSet::new();
    // The place of each call with no result yet, by its id
    let mut open: HashMap<String, usize> = HashMap::new();
    let mut title = None;
    let mut prompt_title = None;
    session.summary.is_empty = true;
    for line in lines(content) {
        let line = line?;
        session.summary.line_count = i64::from(line.number);
        let Some(entry_type) = str_at(&line.value, "type") else {
            continue;
        };
        let idx = line.value.get("idx").and_then(Value::as_i64);
        let mut at = None;
        let mut subtype = None;
        let mut message = None;
        match entry_type {
            "conversation" => {
                title = str_at(&line.value, "title")
                    .filter(|title| !title.trim().is_empty())
                    .map(String::from);
            }
            _ if !idx.is_none_or(|idx| seen.insert((entry_type.to_string(), idx))) => continue,
            "step" => {
                at = time_at(&line.value, "/metadata/created_at");
                subtype = kind(&line.value);
                message = step_message(subtype, &line.value);
                tool_uses(&mut session.tool_uses, &mut open, &line, subtype, at);
            }
            "generation" => {
                at = time_at(&line.value, "/chat_model/chat_start_metadata/created_at");
                add_generation(&mut session.summary, &line.value);
            }
            _ => {}
        }
        if let Some(message) = &message {
            let is_said = matches!(
                message.subtype,
                "text" | "thinking" | "tool_use" | "tool_result"
            );
            session.summary.message_count += i64::from(is_said);
            session.summary.is_empty &= !is_said || message.subtype == "tool_result";
            if prompt_title.is_none() && (message.message_type, message.subtype) == ("user", "text")
            {
                prompt_title = title_of(&message.text);
            }
        }
        if let Some(at) = at {
            session.summary.add_time(at);
        }
        session.entries.push(Entry {
            line: line.number,
            uuid: None,
            entry_type: entry_type.to_string(),
            subtype: subtype.map(String::from),
            timestamp: at,
            raw: line.raw,
            message,
        });
    }
    session.summary.title = title.or(prompt_title);
    Ok(session)
}

/// The time at `pointer` of a line, which the collector wrote as text.
fn time_at(line: &Value, pointer: &str) -> Option<i64> {
    let time = DateTime::parse_from_rfc3339(line.pointer(pointer)?.as_str()?).ok()?;
    Some(time.timestamp_millis())
}

/// What kind of step a line is, by the name that Antigravity gives the
/// kind. `None` for a kind that the collector reads nothing of.
fn kind(step: &Value) -> Option<&'static str> {
    Some(match step.get("step_type")?.as_i64()? {
        7 => "grep_search",
        8 => "view_file",
        9 => "list_directory",
        14 => "user_input",
        15 => "planner_response",
        17 => "error_message",
        21 => "run_command",
        23 => "checkpoint",
        25 => "find",
        28 => "command_status",
        33 => "search_web",
        38 => "mcp_tool",
        90 => "ephemeral_message",
        101 => "system_message",
        132 => "generic",
        _ => return None,
    })
}

/// The text at the first of `pointers` that has any.
fn text_at<'a>(value: &'a Value, pointers: &[&str]) -> &'a str {
    let texts = pointers.iter().filter_map(|pointer| value.pointer(pointer));
    let mut texts = texts.filter_map(Value::as_str);
    texts
        .find(|text| !text.trim().is_empty())
        .unwrap_or_default()
}

/// The texts that are not empty, with a blank line between them.
fn join<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let texts = texts.into_iter().filter(|text| !text.is_empty());
    texts.collect::<Vec<_>>().join("\n\n")
}

/// What an error says, in the words that Antigravity shows its user when
/// it has such.
fn error_text<'a>(step: &'a Value, at: &str) -> &'a str {
    let pointers = ["user_error_message", "short_error", "full_error"].map(|k| format!("{at}/{k}"));
    let pointers: Vec<&str> = pointers.iter().map(String::as_str).collect();
    text_at(step, &pointers)
}

/// The tool calls of a response, each with its arguments as JSON.
fn calls(step: &Value) -> impl Iterator<Item = (&Value, Value)> {
    let calls = step.pointer("/planner_response/tool_calls");
    let calls = calls.and_then(Value::as_array).into_iter().flatten();
    calls.map(|call| (call, arguments(call)))
}

/// The arguments of a tool call, which Antigravity keeps as text. Text that
/// is not JSON is the arguments as they are.
fn arguments(call: &Value) -> Value {
    let text = str_at(call, "arguments_json").unwrap_or_default();
    match serde_json::from_str(text) {
        Ok(arguments) => arguments,
        Err(_) if text.is_empty() => Value::Null,
        Err(_) => text.into(),
    }
}

/// What a tool gave, for the kinds of step whose result is read. `None`
/// for any other kind.
fn output(kind: Option<&str>, step: &Value) -> Option<String> {
    let text = |pointers: &[&str]| text_at(step, pointers).to_string();
    let both =
        |first: &str, second: &str| join([first, second].map(|pointer| text_at(step, &[pointer])));
    Some(match kind? {
        "generic" => text(&["/generic/result/result"]),
        "run_command" => {
            let together = text(&[
                "/run_command/combined_output/full",
                "/run_command/combined_output/truncated",
            ]);
            match together.as_str() {
                "" => both("/run_command/stdout", "/run_command/stderr"),
                _ => together,
            }
        }
        "command_status" => match text(&["/command_status/combined"]).as_str() {
            "" => both("/command_status/stdout", "/command_status/stderr"),
            together => together.to_string(),
        },
        "view_file" => text(&["/view_file/content"]),
        "grep_search" => text(&["/grep_search/raw_output", "/grep_search/grep_error"]),
        "find" => text(&["/find/raw_output", "/find/find_error"]),
        "search_web" => text(&["/search_web/summary"]),
        "mcp_tool" => text(&["/mcp_tool/result_string"]),
        "list_directory" => {
            let children = step.pointer("/list_directory/children");
            let children = children.and_then(Value::as_array).into_iter().flatten();
            children
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    })
}

/// What came of the tool call of a step: what the tool gave, or why it
/// failed. `None` while it has done neither, and for a step that was
/// stopped before it gave anything.
fn result(kind: Option<&str>, step: &Value) -> Option<(String, bool)> {
    let status = step.get("status").and_then(Value::as_i64);
    let error = error_text(step, "/error");
    let is_error = status == Some(FAILED) || !error.is_empty();
    let mut output = output(kind, step).unwrap_or_default();
    if output.is_empty() {
        output = error.to_string();
    }
    let is_ended = matches!(status, Some(DONE | FAILED));
    (is_ended || !output.is_empty()).then_some((output, is_error))
}

/// The message a step is, when it is one.
fn step_message(kind: Option<&str>, step: &Value) -> Option<Message> {
    let (message_type, subtype, text) = match kind {
        Some("user_input") => {
            let pointers = [
                "/user_input/user_response",
                "/user_input/query",
                "/user_input/items/0/text",
            ];
            ("user", "text", text_at(step, &pointers).to_string())
        }
        Some("planner_response") => {
            let said = text_at(
                step,
                &[
                    "/planner_response/response",
                    "/planner_response/modified_response",
                ],
            );
            let thinking = text_at(step, &["/planner_response/thinking"]);
            let calls: Vec<String> = calls(step)
                .map(|(call, arguments)| {
                    call_text(str_at(call, "name").unwrap_or_default(), &arguments)
                })
                .collect();
            let subtype = match (calls.is_empty(), said.is_empty()) {
                (false, _) => "tool_use",
                (true, false) => "text",
                (true, true) => "thinking",
            };
            let texts = [thinking, said].into_iter();
            let text = join(texts.chain(calls.iter().map(String::as_str)));
            ("assistant", subtype, text)
        }
        Some("error_message") => {
            let text = error_text(step, "/error_message/error").to_string();
            ("system", "meta", text)
        }
        Some("ephemeral_message") => {
            let text = text_at(step, &["/ephemeral_message/content"]).to_string();
            ("user", "meta", text)
        }
        Some("system_message") => {
            let text = text_at(step, &["/system_message/message"]).to_string();
            ("system", "meta", text)
        }
        Some("checkpoint") => {
            let parts = ["/checkpoint/user_intent", "/checkpoint/session_summary"];
            let text = join(parts.map(|pointer| text_at(step, &[pointer])));
            ("user", "compact_summary", text)
        }
        // Any other step that a tool call made is what came of the call.
        _ => {
            step.pointer("/metadata/tool_call")?;
            ("user", "tool_result", result(kind, step)?.0)
        }
    };
    (!text.is_empty()).then_some(Message {
        message_type,
        subtype,
        text,
        attachments: None,
        ide_tags: None,
    })
}

/// Add the tool calls of a response, or what the step of a tool call says
/// came of it. `open` gives the place of each call with no result yet, by
/// its id.
fn tool_uses(
    rows: &mut Vec<ToolUse>,
    open: &mut HashMap<String, usize>,
    line: &Line,
    kind: Option<&str>,
    at: Option<i64>,
) {
    let step = &line.value;
    if kind == Some("planner_response") {
        for (call, arguments) in calls(step) {
            let Some(id) = str_at(call, "id").filter(|id| !id.is_empty()) else {
                continue;
            };
            open.insert(id.to_string(), rows.len());
            rows.push(ToolUse {
                id: id.to_string(),
                name: str_at(call, "name").unwrap_or_default().to_string(),
                line: line.number,
                uuid: None,
                timestamp: at,
                input_raw: arguments.to_string(),
                result: None,
            });
        }
        return;
    }
    let Some(call) = step.pointer("/metadata/tool_call") else {
        return;
    };
    let Some(id) = str_at(call, "id").filter(|id| !id.is_empty()) else {
        return;
    };
    let result = result(kind, step).map(|(output, is_error)| ToolResult {
        line: line.number,
        uuid: None,
        timestamp: time_at(step, "/metadata/completed_at"),
        output,
        is_error,
        // The step as Antigravity has it, but for a tool whose step is
        // only its result.
        raw: kind
            .filter(|kind| *kind != "generic")
            .and_then(|kind| step.get(kind))
            .map(Value::to_string),
    });
    let earlier = open.remove(id).and_then(|index| rows.get_mut(index));
    match earlier {
        Some(earlier) => earlier.result = result,
        // The response that made the call is not there, as when Antigravity
        // summed up the conversation.
        None => rows.push(ToolUse {
            id: id.to_string(),
            name: str_at(call, "name").unwrap_or_default().to_string(),
            line: line.number,
            uuid: None,
            timestamp: at,
            input_raw: arguments(call).to_string(),
            result,
        }),
    }
}

/// Add the model and the tokens of one call of the model. The input
/// tokens that Antigravity counts are those that were not cached.
fn add_generation(summary: &mut Summary, generation: &Value) {
    let Some(model) = generation.get("chat_model") else {
        return;
    };
    if summary.model.is_none() {
        let name = text_at(model, &["/model_display_name", "/response_model"]);
        summary.model = (!name.is_empty()).then(|| name.to_string());
    }
    if let Some(usage) = model.get("usage") {
        let read = count_at(usage, "cache_read_tokens");
        let written = count_at(usage, "cache_write_tokens");
        summary.input_tokens += count_at(usage, "input_tokens") + read + written;
        summary.output_tokens += count_at(usage, "output_tokens");
        summary.cached_tokens += read;
        summary.cache_creation_input_tokens += written;
    }
}
