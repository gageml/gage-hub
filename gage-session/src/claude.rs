//! Reads Claude Code sessions, `claude-jsonl 1`.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;

use serde_json::{Map, Value};

use crate::{
    Entry, Line, Message, Reading, Session, Summary, ToolResult, ToolUse, attachments, blocks,
    call_text, count_at, has_block, read_all, str_at, timestamp, title_of,
};

mod notice;

use notice::{Notice, Of};

/// The model Claude Code names on an assistant entry it wrote itself, such
/// as the text of an API error.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// The tags that Claude Code and its IDE extensions put before a prompt.
/// Only these are split from it, so that pasted XML stays in the prompt.
const IDE_TAGS: [&str; 11] = [
    "command-args",
    "command-contents",
    "command-message",
    "command-name",
    "ide_opened_file",
    "ide_selection",
    "local-command-caveat",
    "local-command-stderr",
    "local-command-stdout",
    "system-reminder",
    "task-notification",
];

pub fn read(content: impl BufRead) -> Result<Session, String> {
    read_all(Claude::new(), content)
}

/// What reading a Claude Code session holds between its lines.
pub(crate) struct Claude {
    session: Session,
    totals: Totals,
    /// The place of each tool use among those of the session, by its id.
    calls: HashMap<String, usize>,
    /// The place of the tool use that started each agent that runs in the
    /// background, by the id of the agent.
    agents: HashMap<String, usize>,
}

impl Claude {
    pub(crate) fn new() -> Self {
        let mut session = Session::default();
        session.summary.is_empty = true;
        Self {
            session,
            totals: Totals::default(),
            calls: HashMap::new(),
            agents: HashMap::new(),
        }
    }
}

impl Reading for Claude {
    fn add(&mut self, line: Line) -> Result<(), String> {
        let session = &mut self.session;
        session.summary.add_line(&line);
        self.totals.add(&mut session.summary, &line.value);
        tool_uses(&mut session.tool_uses, &mut self.calls, &line);
        self.agents
            .extend(started(&session.tool_uses, &self.calls, &line));
        report(&mut session.tool_uses, &self.calls, &self.agents, &line);
        // A line that names no type is not an entry.
        if let Some(entry_type) = str_at(&line.value, "type") {
            session.entries.push(Entry {
                line: line.number,
                uuid: str_at(&line.value, "uuid").map(String::from),
                entry_type: entry_type.to_string(),
                subtype: str_at(&line.value, "subtype").map(String::from),
                timestamp: timestamp(&line.value),
                message: message(line.number, entry_type, &line.value),
                raw: line.raw,
            });
        }
        Ok(())
    }

    fn session(&mut self) -> &mut Session {
        &mut self.session
    }

    fn summary(&self) -> Result<Summary, String> {
        let mut summary = self.session.summary.clone();
        self.totals.finish(&mut summary);
        Ok(summary)
    }
}

/// What the summary needs remembered between lines.
#[derive(Default)]
struct Totals {
    has_custom_title: bool,
    /// The API responses already counted. One response is written as one
    /// entry for each content block, and each repeats the usage.
    responses: HashSet<String>,
    /// The model the first API request named, for a session that no model
    /// answered.
    requested_model: Option<String>,
    /// The tokens of the last `cost-state` entry. They cover requests that
    /// left no assistant entry, so they replace the sum over entries.
    cost_state: Option<Tokens>,
    tokens: Tokens,
}

#[derive(Default, Clone, Copy)]
struct Tokens {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_creation: i64,
}

impl Totals {
    fn add(&mut self, summary: &mut Summary, line: &Value) {
        // A report is counted, as the result of a tool is.
        if let Some(notice) = notice(line) {
            summary.message_count += i64::from(notice.report.is_some());
            return;
        }
        match str_at(line, "type") {
            Some("user") => {
                summary.message_count += 1;
                summary.is_empty &= !user_said_something(line);
                if summary.title.is_none() {
                    summary.title = title_of(&split_ide_tags(&blocks_text(line)).0);
                }
            }
            Some("assistant") => {
                summary.message_count += 1;
                summary.is_empty = false;
                self.add_response(summary, line);
            }
            Some("attachment") => {
                if let Some(queued) = queued(line) {
                    summary.message_count += 1;
                    if is_typed(queued) {
                        summary.is_empty &= !user_said_something(line);
                        if summary.title.is_none() {
                            summary.title = title_of(&split_ide_tags(&blocks_text(line)).0);
                        }
                    }
                }
            }
            Some("ai-title") if !self.has_custom_title => {
                summary.title = str_at(line, "aiTitle").map(String::from);
            }
            Some("custom-title") => {
                if let Some(title) = str_at(line, "customTitle") {
                    summary.title = Some(title.to_string());
                    self.has_custom_title = true;
                }
            }
            Some("api-request") if self.requested_model.is_none() => {
                self.requested_model = line
                    .pointer("/params/model")
                    .and_then(Value::as_str)
                    .map(String::from);
            }
            Some("cost-state") => {
                let cost = line.get("totalCostUSD").and_then(Value::as_f64);
                summary.cost_usd = cost.or(summary.cost_usd);
                if let Some(models) = line.get("modelUsage").and_then(Value::as_object) {
                    let sum = |key| models.values().map(|m| count_at(m, key)).sum();
                    self.cost_state = Some(Tokens {
                        input: sum("inputTokens"),
                        output: sum("outputTokens"),
                        cache_read: sum("cacheReadInputTokens"),
                        cache_creation: sum("cacheCreationInputTokens"),
                    });
                }
            }
            _ => {}
        }
    }

    fn add_response(&mut self, summary: &mut Summary, line: &Value) {
        let Some(message) = line.get("message") else {
            return;
        };
        if summary.model.is_none() {
            summary.model = str_at(message, "model")
                .filter(|model| *model != SYNTHETIC_MODEL)
                .map(String::from);
        }
        let is_new = str_at(message, "id").is_none_or(|id| self.responses.insert(id.to_string()));
        if let Some(usage) = message.get("usage")
            && is_new
        {
            self.tokens.input += count_at(usage, "input_tokens");
            self.tokens.output += count_at(usage, "output_tokens");
            self.tokens.cache_read += count_at(usage, "cache_read_input_tokens");
            self.tokens.cache_creation += count_at(usage, "cache_creation_input_tokens");
        }
    }

    fn finish(&self, summary: &mut Summary) {
        let tokens = self.cost_state.unwrap_or(self.tokens);
        summary.model = summary
            .model
            .take()
            .or_else(|| self.requested_model.clone());
        summary.input_tokens = tokens.input + tokens.cache_read + tokens.cache_creation;
        summary.output_tokens = tokens.output;
        summary.cached_tokens = tokens.cache_read;
        summary.cache_creation_input_tokens = tokens.cache_creation;
    }
}

/// What an entry holds of the conversation.
fn content(line: &Value) -> Option<&Value> {
    match queued(line) {
        Some(queued) => queued.get("prompt"),
        None => line.get("message")?.get("content"),
    }
}

/// What came while the agent was at work, and was given to it between two of
/// its steps. Claude Code writes this as an attachment and not as an entry
/// of the user. What waits until the agent is done is an entry of the user.
fn queued(line: &Value) -> Option<&Value> {
    let attachment = line.get("attachment")?;
    (str_at(attachment, "type") == Some("queued_command")).then_some(attachment)
}

/// Whether a person typed what was queued. The rest is from the harness, such
/// as word that a task ended, or from another agent. Until July 2026 what a
/// person typed did not say so.
fn is_typed(queued: &Value) -> bool {
    let is_meta = queued.get("isMeta").and_then(Value::as_bool) == Some(true);
    let origin = queued.pointer("/origin/kind").and_then(Value::as_str);
    str_at(queued, "commandMode") == Some("prompt")
        && !is_meta
        && origin.is_none_or(|kind| kind == "human")
}

/// Whether a user entry holds more than what the harness put there.
fn user_said_something(line: &Value) -> bool {
    match content(line) {
        Some(Value::String(text)) => !split_ide_tags(text).0.trim().is_empty(),
        Some(Value::Array(blocks)) => !blocks.is_empty(),
        _ => false,
    }
}

/// The notice that an entry is, when it is one. A person can type what looks
/// like one.
fn notice(line: &Value) -> Option<Notice> {
    let origin = match (str_at(line, "type")?, queued(line)) {
        ("user", _) => line,
        ("attachment", Some(queued)) => queued,
        _ => return None,
    };
    if origin.pointer("/origin/kind").and_then(Value::as_str) == Some("human")
        || has_block(content(line), "tool_result")
    {
        return None;
    }
    notice::read(&blocks_text(line))
}

/// The content of an entry as a title is taken from it, with a mark for
/// each block that has no text.
fn blocks_text(line: &Value) -> String {
    match content(line) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => join(blocks.iter().map(block_text), "\n"),
        _ => String::new(),
    }
}

fn block_text(block: &Value) -> String {
    match str_at(block, "type") {
        Some("text") => str_at(block, "text").unwrap_or_default().to_string(),
        Some("tool_result") => match block.get("content") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(blocks)) => join(blocks.iter().map(block_text), "\n"),
            _ => String::new(),
        },
        Some(kind) => format!("<{kind}>"),
        None => String::new(),
    }
}

fn join(texts: impl Iterator<Item = String>, separator: &str) -> String {
    texts.collect::<Vec<_>>().join(separator)
}

/// The message an entry is, when it is one.
fn message(number: u32, entry_type: &str, line: &Value) -> Option<Message> {
    // The report of an agent is the result of the call that started it.
    if let Some(notice) = notice(line) {
        return Some(Message {
            message_type: "user",
            subtype: "tool_result",
            text: notice.report?,
            attachments: None,
            ide_tags: None,
        });
    }
    let content = content(line);
    let is_set = |key| line.get(key).and_then(Value::as_bool) == Some(true);
    let (message_type, subtype) = match entry_type {
        "system" => {
            let subtype = system_subtype(str_at(line, "subtype")?)?;
            return Some(Message {
                message_type: "system",
                subtype,
                text: system_text(subtype, line),
                attachments: attachments(number, content),
                ide_tags: None,
            });
        }
        "assistant" if has_block(content, "tool_use") => ("assistant", "tool_use"),
        "assistant" if has_block(content, "thinking") => ("assistant", "thinking"),
        "assistant" => ("assistant", "text"),
        "user" if has_block(content, "tool_result") => ("user", "tool_result"),
        "user" if is_set("isCompactSummary") => ("user", "compact_summary"),
        "user" if is_set("isMeta") => ("user", "meta"),
        "user" => ("user", "text"),
        "attachment" if is_typed(queued(line)?) => ("user", "text"),
        "attachment" => ("user", "meta"),
        _ => return None,
    };
    let text = match content? {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| message_text(message_type, block))
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => return None,
    };
    // Only a prompt has tags put before it. Elsewhere what looks like one
    // is content.
    let (text, ide_tags) = match (message_type, subtype) {
        ("user", "text" | "meta") => split_ide_tags(&text),
        _ => (text, None),
    };
    Some(Message {
        message_type,
        subtype,
        text,
        attachments: attachments(number, content),
        ide_tags,
    })
}

fn message_text(message_type: &str, block: &Value) -> Option<String> {
    match (message_type, str_at(block, "type")?) {
        (_, "text") => str_at(block, "text").map(String::from),
        ("assistant", "thinking") => str_at(block, "thinking").map(String::from),
        ("assistant", "tool_use") => {
            let arguments = block.get("input").filter(|input| input.is_object());
            Some(call_text(
                str_at(block, "name").unwrap_or_default(),
                arguments.unwrap_or(&Value::Object(Map::new())),
            ))
        }
        ("user", "tool_result") => Some(result_text(block)),
        _ => None,
    }
}

fn result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        content => blocks(content)
            .iter()
            .filter_map(|block| str_at(block, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The message subtype of a system entry that is part of the conversation.
/// The rest are the harness's bookkeeping.
fn system_subtype(subtype: &str) -> Option<&'static str> {
    Some(match subtype {
        "api_error" => "api_error",
        "away_summary" => "away_summary",
        "compact_boundary" => "compact_boundary",
        "informational" => "informational",
        "local_command" => "local_command",
        "model_refusal_no_fallback" | "model_refusal_fallback" => "model_refusal",
        _ => return None,
    })
}

fn system_text(subtype: &str, line: &Value) -> String {
    let text = match subtype {
        "api_error" => {
            let fields = ["error", "retryAttempt", "retryInMs", "maxRetries"];
            let given = fields
                .iter()
                .filter_map(|key| Some((key.to_string(), line.get(key)?.clone())));
            return call_text("api_error", &Value::Object(given.collect()));
        }
        "model_refusal" => str_at(line, "apiRefusalExplanation"),
        _ => str_at(line, "content"),
    };
    text.unwrap_or_default().to_string()
}

/// Split the tags that the harness put before a prompt from the prompt.
fn split_ide_tags(text: &str) -> (String, Option<String>) {
    let start = text.trim_start();
    let mut rest = start;
    while let Some(after) = after_ide_tag(rest) {
        rest = after.trim_start();
    }
    if rest.len() == start.len() {
        return (text.to_string(), None);
    }
    let tags = text.strip_suffix(rest).unwrap_or_default().trim();
    (rest.to_string(), Some(tags.to_string()))
}

/// What follows the tag that `text` starts with, when it is one of the
/// harness's.
fn after_ide_tag(text: &str) -> Option<&str> {
    let name = text
        .strip_prefix('<')?
        .split(|c: char| c == '>' || c == '/' || c.is_whitespace())
        .next()?;
    if !IDE_TAGS.contains(&name) {
        return None;
    }
    text.split_once(&format!("</{name}>"))
        .map(|(_, after)| after)
}

/// The agents that `line` says run in the background, each with the place of
/// the call that started it.
fn started(
    rows: &[ToolUse],
    calls: &HashMap<String, usize>,
    line: &Line,
) -> Option<(String, usize)> {
    let agent = line.value.pointer("/toolUseResult/agentId")?.as_str()?;
    let call = blocks(content(&line.value))
        .iter()
        .find_map(|block| calls.get(str_at(block, "tool_use_id")?))?;
    is_agent(rows.get(*call)?).then(|| (agent.to_string(), *call))
}

fn is_agent(call: &ToolUse) -> bool {
    matches!(call.name.as_str(), "Agent" | "Task")
}

/// Give the call that started an agent the report of the agent in `line`, in
/// place of word that it is running. An agent that goes on after its report
/// can have another, and the last one stays.
fn report(
    rows: &mut [ToolUse],
    calls: &HashMap<String, usize>,
    agents: &HashMap<String, usize>,
    line: &Line,
) {
    let Some(notice) = notice(&line.value) else {
        return;
    };
    let place = match &notice.of {
        Of::Call(id) => calls.get(id),
        Of::Agent(id) => agents.get(id),
        Of::Unknown => None,
    };
    let Some(call) = place.and_then(|place| rows.get_mut(*place)) else {
        return;
    };
    let is_error = notice.failure.is_some();
    let Some(output) = notice.report.or(notice.failure) else {
        return;
    };
    if !is_agent(call) {
        return;
    }
    call.result = Some(ToolResult {
        line: line.number,
        uuid: str_at(&line.value, "uuid").map(String::from),
        timestamp: timestamp(&line.value),
        output,
        is_error,
        // This has the id of the agent, and where its output is.
        raw: call.result.take().and_then(|result| result.raw),
    });
}

/// Add the tool calls in `line`, and the results it has for earlier ones.
/// `calls` gives the place of each call by its id.
fn tool_uses(rows: &mut Vec<ToolUse>, calls: &mut HashMap<String, usize>, line: &Line) {
    let entry = &line.value;
    let of_type = |kind| {
        blocks(content(entry))
            .iter()
            .filter(move |block| str_at(block, "type") == Some(kind))
    };
    let uuid = || str_at(entry, "uuid").map(String::from);
    match str_at(entry, "type") {
        Some("assistant") => {
            for block in of_type("tool_use") {
                let (Some(id), Some(name)) = (str_at(block, "id"), str_at(block, "name")) else {
                    continue;
                };
                calls.insert(id.to_string(), rows.len());
                rows.push(ToolUse {
                    id: id.to_string(),
                    name: name.to_string(),
                    line: line.number,
                    uuid: uuid(),
                    timestamp: timestamp(entry),
                    input_raw: block.get("input").unwrap_or(&Value::Null).to_string(),
                    result: None,
                });
            }
        }
        Some("user") => {
            // The harness's own record is for the one result of its entry.
            let record = entry
                .get("toolUseResult")
                .filter(|_| of_type("tool_result").count() == 1);
            for block in of_type("tool_result") {
                let call = str_at(block, "tool_use_id")
                    .and_then(|id| calls.get(id))
                    .and_then(|index| rows.get_mut(*index));
                if let Some(call) = call {
                    call.result = Some(ToolResult {
                        line: line.number,
                        uuid: uuid(),
                        timestamp: timestamp(entry),
                        output: result_text(block),
                        is_error: block.get("is_error").and_then(Value::as_bool) == Some(true),
                        raw: record.map(Value::to_string),
                    });
                }
            }
        }
        _ => {}
    }
}
