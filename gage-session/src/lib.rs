//! What the content of a session holds, in one shape for every harness.
//!
//! This is the part of the hub's indexer that knows the formats in which
//! collectors send sessions. [`read`] makes one pass over the lines a harness wrote. Each line is an
//! [`Entry`], some entries are also a [`Message`], and each tool call is
//! paired with its result as a [`ToolUse`]. The [`Summary`] is what the
//! whole session says of itself.

use std::io::{self, BufRead, Read};
use std::mem;

use chrono::DateTime;
use serde::Serialize;
use serde_json::{Map, Value, json};

mod antigravity;
mod claude;
mod codex;
mod copilot;
mod cursor;
mod gemini;
mod grok;
mod opencode;
mod pi;

/// A session as read from its content.
#[derive(Debug, Default)]
pub struct Session {
    pub entries: Vec<Entry>,
    pub tool_uses: Vec<ToolUse>,
    pub summary: Summary,
}

/// One line of a session.
#[derive(Debug, PartialEq)]
pub struct Entry {
    /// Counted from 1, with blank lines counted.
    pub line: u32,
    pub uuid: Option<String>,
    pub entry_type: String,
    pub subtype: Option<String>,
    /// UNIX time in milliseconds, as are all times here.
    pub timestamp: Option<i64>,
    pub raw: Raw,
    pub message: Option<Message>,
}

/// What an entry is in the content.
#[derive(Debug, PartialEq)]
pub enum Raw {
    /// The line as the harness wrote it, which is not copied: the byte of
    /// the content at which it starts, and how many bytes it has without
    /// its line break.
    Line { start: u64, length: u32 },
    /// What stands in for a line that was cut off or is too long, as JSON.
    Invalid(String),
}

/// What an entry says in the conversation.
#[derive(Debug, PartialEq)]
pub struct Message {
    /// Who produced it: user, assistant, or system.
    pub message_type: &'static str,
    /// What it holds, such as text, thinking, tool_use, or tool_result.
    pub subtype: &'static str,
    pub text: String,
    /// The content blocks that are not text, as a JSON array.
    pub attachments: Option<String>,
    /// What the harness put before a prompt, such as the open file.
    pub ide_tags: Option<String>,
}

/// A tool call, with its result when the session has one.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub line: u32,
    pub uuid: Option<String>,
    pub timestamp: Option<i64>,
    /// The arguments, as JSON.
    pub input_raw: String,
    pub result: Option<ToolResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub line: u32,
    pub uuid: Option<String>,
    pub timestamp: Option<i64>,
    pub output: String,
    pub is_error: bool,
    /// What the harness itself recorded of the result, as JSON.
    pub raw: Option<String>,
}

/// What a session says of itself as a whole.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub message_count: i64,
    /// Whether nobody said anything in it.
    pub is_empty: bool,
    pub line_count: i64,
    /// Every prompt token, cached or not.
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    /// What the harness reported, when it reports a cost.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub cache_creation_input_tokens: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_timestamp_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_timestamp_ms: Option<i64>,
}

/// Read a session in `content_format` from `content`. The error says why
/// this build cannot read it.
pub fn read(content_format: &str, content: impl BufRead) -> Result<Session, String> {
    match content_format {
        "antigravity-jsonl 1" => antigravity::read(content),
        "claude-jsonl 1" => claude::read(content),
        "codex-rollout 1" => codex::read(content),
        "grok-updates 1" => grok::read(content),
        "gemini-jsonl 1" => gemini::read(content),
        "cursor-jsonl 1" => cursor::read(content),
        "copilot-events 1" => copilot::read(content),
        "opencode-jsonl 1" => opencode::read(content),
        "pi-jsonl 1" => pi::read(content),
        _ => Err(format!(
            "this server cannot index the content format {content_format}"
        )),
    }
}

/// What reading a session holds between its lines, for one format. A
/// session is read by adding its lines in order.
trait Reading {
    fn add(&mut self, line: Line) -> Result<(), String>;

    /// The entries and tool uses of the lines added, and what the summary
    /// has before it is finished.
    fn session(&mut self) -> &mut Session;

    /// What the lines added so far say of the session as a whole, or why
    /// they are not a session of the format.
    fn summary(&self) -> Result<Summary, String>;
}

/// Read all of `content` with `reading`.
fn read_all(mut reading: impl Reading, content: impl BufRead) -> Result<Session, String> {
    for line in lines(content) {
        reading.add(line?)?;
    }
    let summary = reading.summary()?;
    let session = reading.session();
    Ok(Session {
        entries: mem::take(&mut session.entries),
        tool_uses: mem::take(&mut session.tool_uses),
        summary,
    })
}

/// Reads a session that grows, a part at a time. Each part is read once,
/// and what is read of all the parts is what [`read`] has of the whole.
///
/// What it holds between two parts is small beside the session, but for
/// the tool uses, which it keeps whole: a later line can give one a result.
pub struct Reader {
    reading: Box<dyn Reading + Send>,
    /// How many bytes of the content were read.
    position: u64,
    /// The number of the next line.
    line: u32,
    /// Whether the last line read had no line break yet. What comes next
    /// is then its line break.
    is_open: bool,
}

/// What a part of a session added to it.
#[derive(Debug)]
pub struct Grown {
    /// The number of the first line that the part can have an entry of.
    /// What was said before of that line and of those after it no longer
    /// holds.
    pub first_line: u32,
    /// The entries of the part. The last can stand in for a line that is
    /// cut off, and the next part then has the entry of that line.
    pub entries: Vec<Entry>,
    /// The tool uses of the part, and those of earlier parts that the part
    /// gave another result.
    pub tool_uses: Vec<ToolUse>,
    /// What the session says of itself as a whole, now.
    pub summary: Summary,
}

impl Grown {
    /// What the first part of a session added, which is the session.
    pub fn into_session(self) -> Session {
        Session {
            entries: self.entries,
            tool_uses: self.tool_uses,
            summary: self.summary,
        }
    }
}

impl Reader {
    /// A reader of a session in `content_format` from its start. `None`
    /// is a format that cannot be read in parts: one that this build does
    /// not read, or `gemini-jsonl 1` or `opencode-jsonl 1`, in which a
    /// later line can change what an earlier one says.
    pub fn new(content_format: &str) -> Option<Self> {
        let reading: Box<dyn Reading + Send> = match content_format {
            "claude-jsonl 1" => Box::new(claude::Claude::new()),
            "codex-rollout 1" => Box::new(codex::Codex::new()),
            "grok-updates 1" => Box::new(grok::Grok::new()),
            "cursor-jsonl 1" => Box::new(cursor::Cursor::new()),
            "copilot-events 1" => Box::new(copilot::Copilot::new()),
            "pi-jsonl 1" => Box::new(pi::Pi::new()),
            _ => return None,
        };
        Some(Self {
            reading,
            position: 0,
            line: 1,
            is_open: false,
        })
    }

    /// How many bytes of the content were read. The next part starts
    /// there.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Read the next part of the session: `content` is what follows the
    /// bytes read so far, to where the content ends now.
    ///
    /// After an error the reader is not to be used again. The session is
    /// then read whole, which says the same of it or reads it.
    pub fn read(&mut self, content: impl BufRead) -> Result<Grown, String> {
        let before: Vec<Option<u32>> = self.result_lines().collect();
        let first_line = self.line;
        let mut cut_off = None;
        // What is left of a line that was read has the number of that line.
        let number = self.line - u32::from(self.is_open);
        for raw in raw_lines(content, self.position, number) {
            let raw = raw?;
            if self.is_open {
                // The line break of the line before, which was read.
                if !raw.is_blank() {
                    return Err(format!(
                        "line {}: more of a line that was read",
                        self.line - 1
                    ));
                }
                self.position += raw.size;
                self.is_open = !raw.is_ended;
                continue;
            }
            let (number, size, is_ended) = (raw.number, raw.size, raw.is_ended);
            let line = raw.decode().transpose()?;
            let is_cut_off = line
                .as_ref()
                .is_some_and(|line| matches!(line.raw, Raw::Invalid(_)));
            if !is_ended && (is_cut_off || line.is_none()) {
                // More of the line can follow, so it is read again then.
                cut_off = line;
                break;
            }
            self.position += size;
            self.line = number + 1;
            self.is_open = !is_ended;
            if let Some(line) = line {
                self.reading.add(line)?;
            }
        }
        let mut summary = self.reading.summary()?;
        let session = self.reading.session();
        let mut entries = mem::take(&mut session.entries);
        let tool_uses = session
            .tool_uses
            .iter()
            .enumerate()
            .filter(|(i, tool_use)| {
                before.get(*i) != Some(&tool_use.result.as_ref().map(|result| result.line))
            })
            .map(|(_, tool_use)| tool_use.clone())
            .collect();
        if let Some(line) = cut_off {
            summary.line_count = i64::from(line.number);
            entries.push(Entry::invalid(line));
        }
        Ok(Grown {
            first_line,
            entries,
            tool_uses,
            summary,
        })
    }

    /// The line of the result of each tool use, which tells one that a
    /// part changed from one that it did not.
    fn result_lines(&mut self) -> impl Iterator<Item = Option<u32>> + '_ {
        let tool_uses = self.reading.session().tool_uses.iter();
        tool_uses.map(|tool_use| tool_use.result.as_ref().map(|result| result.line))
    }
}

impl Entry {
    /// The entry of a line that was cut off or is too long, which says
    /// nothing else of itself in any format.
    fn invalid(line: Line) -> Self {
        Self {
            line: line.number,
            uuid: None,
            entry_type: INVALID_ENTRY.to_string(),
            subtype: None,
            timestamp: None,
            raw: line.raw,
            message: None,
        }
    }
}

/// The longest line that is read, in bytes. Decoded, a line can take about
/// 100 times its size in memory.
pub const MAX_LINE: usize = 8 * 1024 * 1024;

/// The most lines a session may have. Each takes memory, however short.
pub const MAX_LINES: u32 = 1_000_000;

/// The type of the entry that stands in for a line that was cut off while
/// it was written, or that is longer than [`MAX_LINE`]. Its `error` says
/// which. Its `raw` is the line that was cut off. A long line is left out.
const INVALID_ENTRY: &str = "$gage-invalid-entry";

/// A decoded line.
struct Line {
    number: u32,
    raw: Raw,
    value: Value,
}

impl Line {
    fn invalid(number: u32, value: Value) -> Self {
        Self {
            number,
            raw: Raw::Invalid(value.to_string()),
            value,
        }
    }
}

/// The lines of a JSON Lines session, without blank ones.
///
/// A harness can stop part way through a line, and the next entry then
/// follows on the same line. Content still arriving from a client ends the
/// same way. Such a line is an invalid entry. Any other line that does not
/// decode is an error, because this build does not know what it is.
///
/// A line longer than [`MAX_LINE`] is an invalid entry too, and is never
/// held in memory. More lines than [`MAX_LINES`] are an error.
fn lines(content: impl BufRead) -> impl Iterator<Item = Result<Line, String>> {
    raw_lines(content, 0, 1).filter_map(|raw| match raw {
        Ok(raw) => raw.decode(),
        Err(e) => Some(Err(e)),
    })
}

/// A line of the content before it is decoded.
struct RawLine {
    text: Text,
    /// Counted from 1, with blank lines counted.
    number: u32,
    /// The byte of the content at which it starts.
    start: u64,
    /// How many bytes of the content it takes up, with its line break.
    size: u64,
    /// Whether it has its line break. Only the last line can have none.
    is_ended: bool,
}

/// The lines of `content`, which is what a session has from the byte
/// `start` on, where its line `number` begins.
fn raw_lines(
    mut content: impl BufRead,
    start: u64,
    number: u32,
) -> impl Iterator<Item = Result<RawLine, String>> {
    // Where the next line starts.
    let mut next = start;
    let texts = std::iter::from_fn(move || {
        let start = next;
        let read = read_line(&mut content).transpose()?;
        Some(read.map(|(text, size, is_ended)| {
            next += size;
            (text, start, size, is_ended)
        }))
    });
    texts.zip(number..).map(|(text, number)| {
        if number > MAX_LINES {
            return Err(format!("the session has more than {MAX_LINES} lines"));
        }
        let (text, start, size, is_ended) = text.map_err(|e| format!("line {number}: {e}"))?;
        Ok(RawLine {
            text,
            number,
            start,
            size,
            is_ended,
        })
    })
}

impl RawLine {
    fn is_blank(&self) -> bool {
        matches!(&self.text, Text::Line(text) if text.trim().is_empty())
    }

    /// The line decoded. `None` is a blank line.
    fn decode(self) -> Option<Result<Line, String>> {
        let number = self.number;
        let text = match self.text {
            Text::Line(text) if text.trim().is_empty() => return None,
            Text::Line(text) => text,
            Text::TooLong => {
                let error = format!("the line is longer than {MAX_LINE} bytes");
                let value = json!({"type": INVALID_ENTRY, "error": error});
                return Some(Ok(Line::invalid(number, value)));
            }
        };
        Some(match serde_json::from_str(&text) {
            Ok(value) => {
                // A line has at most `MAX_LINE` bytes.
                let length = text.len() as u32;
                let start = self.start;
                let raw = Raw::Line { start, length };
                Ok(Line { number, raw, value })
            }
            Err(e) if text.starts_with('{') && (e.is_syntax() || e.is_eof()) => {
                let value = json!({"type": INVALID_ENTRY, "error": e.to_string(), "raw": text});
                Ok(Line::invalid(number, value))
            }
            Err(e) => Err(format!("line {number}: entry does not decode: {e}")),
        })
    }
}

/// A line before it is decoded.
enum Text {
    Line(String),
    /// Longer than [`MAX_LINE`].
    TooLong,
}

/// Read the next line, without its line break, and say how many bytes of
/// the content it took up with its line break, and whether it has one.
/// `None` is the end. Of a line that is too long, the rest is passed over.
fn read_line(content: &mut impl BufRead) -> io::Result<Option<(Text, u64, bool)>> {
    let mut bytes = Vec::new();
    // A line break is up to 2 bytes, and is not part of the line.
    let mut start = content.by_ref().take(MAX_LINE as u64 + 2);
    let mut size = start.read_until(b'\n', &mut bytes)? as u64;
    if size == 0 {
        return Ok(None);
    }
    let has_end = bytes.last() == Some(&b'\n');
    if has_end {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    if bytes.len() > MAX_LINE {
        let mut is_ended = has_end;
        if !has_end {
            let mut rest = Vec::new();
            // Only the last byte of what is passed over is of interest, but
            // `skip_until` does not say whether it found the line break.
            let mut passed = 0;
            loop {
                rest.clear();
                let read = content
                    .by_ref()
                    .take(64 * 1024)
                    .read_until(b'\n', &mut rest)?;
                passed += read as u64;
                if read == 0 || rest.last() == Some(&b'\n') {
                    is_ended = read > 0;
                    break;
                }
            }
            size += passed;
        }
        return Ok(Some((Text::TooLong, size, is_ended)));
    }
    let line =
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some((Text::Line(line), size, has_end)))
}

impl Summary {
    /// Count a line, and the time it names.
    fn add_line(&mut self, line: &Line) {
        self.line_count = i64::from(line.number);
        if let Some(ms) = timestamp(&line.value) {
            self.add_time(ms);
        }
    }

    fn add_time(&mut self, ms: i64) {
        self.first_timestamp_ms = Some(self.first_timestamp_ms.map_or(ms, |t| t.min(ms)));
        self.last_timestamp_ms = Some(self.last_timestamp_ms.map_or(ms, |t| t.max(ms)));
    }
}

fn str_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn count_at(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// The `timestamp` of a line. `None` when it is absent or not a time.
fn timestamp(line: &Value) -> Option<i64> {
    let time = DateTime::parse_from_rfc3339(str_at(line, "timestamp")?).ok()?;
    Some(time.timestamp_millis())
}

const MAX_TITLE_CHARS: usize = 60;

/// A title from a prompt: the start of its first line with text.
fn title_of(prompt: &str) -> Option<String> {
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.chars().count() <= MAX_TITLE_CHARS {
        return Some(line.to_string());
    }
    let start: String = line.chars().take(MAX_TITLE_CHARS).collect();
    Some(format!("{}...", start.trim_end()))
}

/// A tool call as text: YAML of the tool's name over its arguments.
fn call_text(name: &str, arguments: &Value) -> String {
    let call = Value::Object(Map::from_iter([(name.to_string(), arguments.clone())]));
    match serde_yaml::to_string(&call) {
        Ok(yaml) => yaml.trim_end().to_string(),
        // Any JSON value has a YAML form, so this is not expected.
        Err(_) => format!("{name}: {arguments}"),
    }
}

/// The blocks of `content` that are not text, each with a `ref` to its
/// line and its place in the content.
fn attachments(line: u32, content: Option<&Value>) -> Option<String> {
    let attached: Vec<Value> = blocks(content)
        .iter()
        .enumerate()
        .filter(|(_, block)| block.get("type").is_some_and(|kind| kind != "text"))
        .map(|(index, block)| {
            let mut block = block.clone();
            if let Some(object) = block.as_object_mut() {
                object.insert("ref".to_string(), json!([line, index]));
            }
            block
        })
        .collect();
    (!attached.is_empty()).then(|| Value::Array(attached).to_string())
}

fn blocks(content: Option<&Value>) -> &[Value] {
    content
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Whether `content` has a block of type `kind`.
fn has_block(content: Option<&Value>, kind: &str) -> bool {
    blocks(content)
        .iter()
        .any(|block| str_at(block, "type") == Some(kind))
}

#[cfg(test)]
mod tests;
