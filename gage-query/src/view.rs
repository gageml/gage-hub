//! One session as a conversation, for a page that shows it.
//!
//! This reads the index, where every harness has the same shapes, and it
//! reads a part at a time, so a page never holds a whole session. A tool
//! call is one item with its result, which is read only when asked for.

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::Engine;
use crate::index;
use crate::run::{Reader, TIME_LIMIT};

/// The most characters of one message, of one argument of a tool call, or
/// of the output of one, that are read for a page.
const MAX_CHARS: i64 = 20_000;

/// The most characters of what a tool call was about, in its one line.
const MAX_SUMMARY_CHARS: i64 = 200;

/// The longest text to look for. SQLite limits a pattern, and each
/// character of this can be two of the pattern.
const MAX_QUERY_CHARS: usize = 200;

/// The arguments that say best what a tool call was about, best first.
const SUMMARY_KEYS: [&str; 10] = [
    "description",
    "command",
    "file_path",
    "path",
    "pattern",
    "query",
    "url",
    "prompt",
    "skill",
    "sql",
];

/// What a message is on the page: `user` or `assistant` for what one of
/// them said, and `thinking`, `tool`, or `note` for the rest. The result of
/// a tool call is part of its call.
const KIND: &str = "CASE
    WHEN m.subtype = 'tool_result' THEN 'result'
    WHEN m.subtype = 'tool_use' THEN 'tool'
    WHEN m.subtype = 'thinking' THEN 'thinking'
    WHEN m.subtype = 'text' AND m.type IN ('user', 'assistant') THEN m.type
    ELSE 'note' END";

/// Which part of a session to read.
#[derive(Debug, Default)]
pub struct Ask<'a> {
    pub session_id: &'a str,
    /// Text that a message, or the output of a tool call, must have. Case
    /// does not matter for the letters of English.
    pub query: &'a str,
    /// What to read beyond what the user and the assistant said.
    pub tools: bool,
    pub thinking: bool,
    pub notes: bool,
    pub newest_first: bool,
    /// The line of the last item of the part before this one.
    pub after: Option<i64>,
    /// On a refresh, skip an unchanged index and recount matching items.
    pub since: Option<i64>,
    /// Upload and last indexed line seen on the previous refresh.
    pub generation: Option<&'a str>,
    pub lines: Option<i64>,
    /// First line covered by the browser, when older history remains.
    pub oldest: Option<i64>,
    /// In oldest-first order pagination still owns the end of the list.
    pub paged: bool,
    /// The most items to read.
    pub limit: usize,
}

/// A part of a session.
#[derive(Debug, Serialize)]
pub struct Part {
    /// Indexed bytes, which can lag behind the upload.
    pub size: i64,
    pub generation: String,
    pub lines: i64,
    /// Replace the conversation from the first page.
    pub reset: bool,
    /// Earlier calls whose results arrived since the previous refresh.
    pub updates: Vec<Item>,
    pub items: Vec<Item>,
    /// What to give as `after` for the part that follows, when there is one.
    pub next: Option<i64>,
    /// How many items the whole session has for this ask. It is counted for
    /// the first part and on refresh.
    pub total: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Item {
    pub line: i64,
    pub kind: String,
    /// What a note is, such as `system api error`.
    pub label: String,
    pub timestamp: Option<String>,
    pub text: String,
    /// How many characters of the text were left out.
    pub cut: i64,
    pub tools: Vec<Tool>,
}

/// A tool call in one line.
#[derive(Debug, Serialize)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub is_error: bool,
    pub has_result: bool,
}

/// All of a tool call.
#[derive(Debug, Serialize)]
pub struct ToolCall {
    pub name: String,
    /// The arguments, each as its name and its value.
    pub input: Vec<(String, String)>,
    pub output: Option<String>,
    /// How many characters of the output were left out.
    pub cut: i64,
    pub is_error: bool,
}

impl Engine {
    /// A part of a session of the user, or `None` when the session is not
    /// in the index yet or its upload and size are unchanged.
    ///
    /// This reads files, so it is not for a thread that serves requests.
    pub fn conversation(&self, user_id: u64, ask: &Ask) -> Result<Option<Part>, String> {
        let Some(db) = self.reader(user_id)? else {
            return Ok(None);
        };
        // Read the size, count and messages from the same index snapshot.
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        part(&tx, ask).map_err(|e| e.to_string())
    }

    /// One tool call of a session of the user, when there is such a call.
    ///
    /// This reads files, so it is not for a thread that serves requests.
    pub fn tool_call(
        &self,
        user_id: u64,
        session_id: &str,
        id: &str,
    ) -> Result<Option<ToolCall>, String> {
        let Some(db) = self.reader(user_id)? else {
            return Ok(None);
        };
        tool_call(&db, session_id, id).map_err(|e| e.to_string())
    }

    fn reader(&self, user_id: u64) -> Result<Option<Connection>, String> {
        let user_dir = self.store.cache_dir();
        let Some(path) = index::path_to_read(user_dir).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let db = Reader::new(&path, TIME_LIMIT)
            .of_sessions(&self.store.user_dir(user_id))
            .connect();
        db.map(Some).map_err(|e| e.to_string())
    }
}

fn part(db: &Connection, ask: &Ask) -> rusqlite::Result<Option<Part>> {
    let state = db
        .query_row(
            "SELECT size, coalesce(line_count, 0), coalesce(json_extract(held, '$.generation'), '')
         FROM session JOIN _read ON session_id = id WHERE id = ?",
            [ask.session_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((size, lines, generation)) = state else {
        return Ok(None);
    };
    let reset = ask
        .since
        .is_some_and(|since| since > size || ask.generation.is_some_and(|old| old != generation));
    if !reset && ask.since == Some(size) {
        return Ok(None);
    }
    let after = if reset { None } else { ask.after };
    let poll = ask.since.is_some() && !reset;
    let limit = if poll && ask.paged { 0 } else { ask.limit };
    let mut kinds = vec!["user", "assistant"];
    for (wanted, kind) in [
        (ask.tools, "tool"),
        (ask.thinking, "thinking"),
        (ask.notes, "note"),
    ] {
        kinds.extend(wanted.then_some(kind));
    }
    let kinds = json!(kinds).to_string();
    let query: String = ask.query.trim().chars().take(MAX_QUERY_CHARS).collect();
    let pattern = like_pattern(&query);
    // A message with no text says nothing, and a tool call is shown by what
    // the call was and not by its text.
    let found = format!(
        "FROM (SELECT m.*, {KIND} AS kind FROM _message m WHERE m.session_id = ?1) m
         WHERE m.kind IN (SELECT value FROM json_each(?2))
           AND (m.kind = 'tool' OR trim(m.text) != '')
           AND (?3 = '' OR m.text LIKE ?4 ESCAPE '\\' OR (m.kind = 'tool' AND EXISTS (
               SELECT 1 FROM tool_use t
               WHERE t.session_id = ?1 AND t.line = m.line AND t.output LIKE ?4 ESCAPE '\\')))"
    );
    let total = match after {
        Some(_) if ask.since.is_none() => None,
        _ => Some(db.query_row(
            &format!("SELECT count(*) {found}"),
            params![ask.session_id, kinds, query, pattern],
            |row| row.get(0),
        )?),
    };
    let select = format!(
        "SELECT m.line, m.kind, m.type, m.subtype, m.timestamp, substr(m.text, 1, ?5), \
         length(m.text) {found}"
    );
    let item = |row: &rusqlite::Row| {
        let (kind, who, what): (String, String, String) = (row.get(1)?, row.get(2)?, row.get(3)?);
        let label = match kind.as_str() {
            "note" => format!("{who} {}", what.replace('_', " ")),
            _ => String::new(),
        };
        let length: i64 = row.get(6)?;
        Ok(Item {
            line: row.get(0)?,
            kind,
            label,
            timestamp: row.get(4)?,
            text: row.get(5)?,
            cut: (length - MAX_CHARS).max(0),
            tools: Vec::new(),
        })
    };
    // Read bursts forward from the live edge, even for a prepend.
    let descending = ask.newest_first && (!poll || after.is_none());
    let (beyond, order) = if descending {
        ("<", "DESC")
    } else {
        (">", "ASC")
    };
    let mut statement = db.prepare(&format!(
        "{select} AND (?6 IS NULL OR m.line {beyond} ?6) ORDER BY m.line {order} LIMIT ?7"
    ))?;
    let rows = statement.query_map(
        params![
            ask.session_id,
            kinds,
            query,
            pattern,
            MAX_CHARS,
            after,
            i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1)
        ],
        item,
    )?;
    let mut items = rows.collect::<rusqlite::Result<Vec<Item>>>()?;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = items.last().filter(|_| more).map(|item| item.line);
    add_tools(db, ask.session_id, &mut items)?;
    // A result belongs to its original call, which can now match the
    // filter for the first time. Only revisit the span already on screen.
    let mut updates = Vec::new();
    if poll
        && ask.tools
        && let (Some(previous), Some(end)) = (ask.lines, after)
    {
        let mut changed = db.prepare(&format!(
            "{select} AND m.kind = 'tool' AND m.line BETWEEN ?6 AND ?7
             AND m.line IN (SELECT line FROM tool_use WHERE session_id = ?1 AND result_line > ?8)
             ORDER BY m.line"
        ))?;
        updates = changed
            .query_map(
                params![
                    ask.session_id,
                    kinds,
                    query,
                    pattern,
                    MAX_CHARS,
                    ask.oldest.unwrap_or(0),
                    end,
                    previous
                ],
                item,
            )?
            .take(ask.limit.saturating_add(1))
            .collect::<rusqlite::Result<_>>()?;
        // Keep even a backlog of results bounded to a page.
        if updates.len() > ask.limit {
            let mut first = part(
                db,
                &Ask {
                    since: None,
                    after: None,
                    ..*ask
                },
            )?;
            if let Some(first) = &mut first {
                first.reset = true;
            }
            return Ok(first);
        }
        add_tools(db, ask.session_id, &mut updates)?;
    }
    Ok(Some(Part {
        generation,
        lines,
        reset,
        updates,
        size,
        items,
        next,
        total,
    }))
}

/// Give each item that is a tool call the calls of its line.
fn add_tools(db: &Connection, session_id: &str, items: &mut [Item]) -> rusqlite::Result<()> {
    let lines: Vec<i64> = items
        .iter()
        .filter(|item| item.kind == "tool")
        .map(|item| item.line)
        .collect();
    if lines.is_empty() {
        return Ok(());
    }
    // Only the argument that is shown is read, since another can be a whole
    // file.
    let keys: Vec<String> = SUMMARY_KEYS
        .iter()
        .map(|key| format!("json_extract(input_raw, '$.{key}')"))
        .collect();
    let mut statement = db.prepare(&format!(
        "SELECT line, id, name, coalesce(is_error, 0), result_line IS NOT NULL,
            substr(CASE WHEN json_valid(input_raw) THEN coalesce({}) END, 1, ?3)
         FROM tool_use
         WHERE session_id = ?1 AND line IN (SELECT value FROM json_each(?2))
         ORDER BY line, rowid",
        keys.join(", ")
    ))?;
    let tools = statement.query_map(
        params![session_id, json!(lines).to_string(), MAX_SUMMARY_CHARS],
        |row| {
            let summary: Option<String> = row.get(5)?;
            let tool = Tool {
                id: row.get(1)?,
                name: row.get(2)?,
                summary: one_line(&summary.unwrap_or_default()),
                is_error: row.get(3)?,
                has_result: row.get(4)?,
            };
            Ok((row.get::<_, i64>(0)?, tool))
        },
    )?;
    for tool in tools {
        let (line, tool) = tool?;
        if let Some(item) = items.iter_mut().find(|item| item.line == line) {
            item.tools.push(tool);
        }
    }
    Ok(())
}

fn tool_call(db: &Connection, session_id: &str, id: &str) -> rusqlite::Result<Option<ToolCall>> {
    db.query_row(
        "SELECT name, input_raw, substr(output, 1, ?3), coalesce(length(output), 0),
            coalesce(is_error, 0)
         FROM tool_use WHERE session_id = ?1 AND id = ?2 LIMIT 1",
        params![session_id, id, MAX_CHARS],
        |row| {
            let input: String = row.get(1)?;
            let length: i64 = row.get(3)?;
            Ok(ToolCall {
                name: row.get(0)?,
                input: arguments(&input),
                output: row.get(2)?,
                cut: (length - MAX_CHARS).max(0),
                is_error: row.get(4)?,
            })
        },
    )
    .optional()
}

/// The arguments of a tool call, each as text to show. Text is shown as it
/// is, and any other value as JSON.
fn arguments(input_raw: &str) -> Vec<(String, String)> {
    let shown = |value: &Value| {
        let text = match value {
            Value::String(text) => text.clone(),
            value => serde_json::to_string_pretty(value).unwrap_or_default(),
        };
        cap(&text)
    };
    match serde_json::from_str(input_raw) {
        Ok(Value::Object(fields)) => fields
            .iter()
            .map(|(name, value)| (name.clone(), shown(value)))
            .collect(),
        Ok(Value::Null) => Vec::new(),
        Ok(value) => vec![(String::new(), shown(&value))],
        Err(_) => vec![(String::new(), cap(input_raw))],
    }
}

/// The start of a text, with a note of how much was left out.
fn cap(text: &str) -> String {
    let most = MAX_CHARS as usize;
    let more = text.chars().count().saturating_sub(most);
    if more == 0 {
        return text.to_string();
    }
    let start: String = text.chars().take(most).collect();
    format!("{start}\n… {more} more characters")
}

/// The text with each run of white space as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A pattern of `LIKE` that matches the text anywhere, with `\` as the
/// escape.
pub(crate) fn like_pattern(text: &str) -> String {
    let mut pattern = String::from("%");
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern + "%"
}
