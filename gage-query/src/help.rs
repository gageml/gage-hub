//! The `help` table: usage notes that SQL introspection cannot supply. A
//! caller reads one with `SELECT full FROM help WHERE topic = '<topic>'`.
//! The description of the MCP `query` tool lists the same topics, and a
//! test in gage-mcp holds the two in sync.

/// One row of the `help` table.
pub struct HelpTopic {
    pub topic: &'static str,
    /// One line for a menu.
    pub short: &'static str,
    pub full: &'static str,
}

/// Every topic, in menu order.
pub fn help_topics() -> &'static [HelpTopic] {
    HELP
}

const HELP: &[HelpTopic] = &[
    HelpTopic {
        topic: "session_tables",
        short: "the session, message, entry, and tool_use tables and their columns",
        full: r#"Four tables hold the sessions. session has one row per session. entry, message,
and tool_use hold what is in each: they name their session in session_id, which
is session.id, and a place in it in line. Read the rows of one session in the
order of line.

session has one row per session the user has sent to the server, from every
computer and every coding agent.

id is the id the agent itself gave the session, so a user can find or resume it with
    claude --resume <id>, codex resume <id>, grok --resume <id>, gemini --resume <id>,
    cursor-agent --resume <id>, copilot --resume=<id>, pi --session <id>,
    or opencode --session <id>. An id that a user chose for a Pi session has the time it was created after it: review-2026-...
    Pi then knows the session by the part before the time.
title is the name the user or the agent gave it, else the start of the first prompt.
project is the directory the agent worked in, as a name: /home/ada/app is
    -home-ada-app, so match with LIKE '%app%'.
modified is when the session last changed on the user's computer, in UTC, as text:
    2026-12-15T11:04:05.000Z. Compare it with a date, a time, or
    datetime('now', '-7 days').
site is the computer the session came from: a name the user chose, or user@host.
session_type is the coding agent: claude for Claude Code, codex, grok for Grok Build,
    gemini for Gemini CLI, cursor for Cursor CLI, copilot for GitHub Copilot CLI,
    opencode, pi, or antigravity.
content_format is the format of the session file.
size is how much of the session the server has, in bytes.
source is where the session was found on that computer, as a scheme and a path.
model is the first model that answered.
message_count is the number of user and assistant messages, tool results included.
line_count is the number of the last line.
input_tokens is every prompt token sent, cached or not.
output_tokens is every token generated.
cached_tokens is the part of input_tokens that was read from the cache.
cost_usd is the cost the agent reported, NULL when it reports none.
summary is the derived columns again as JSON, with cache_creation_input_tokens,
    first_timestamp_ms, and last_timestamp_ms, the times of the first and last
    entries in UNIX milliseconds.
is_empty is 1 when nobody said anything in it, else 0.

The derived columns are NULL for a session that the server cannot read, and
summary is then {"read_error": "<why>"}. An entry of type $gage-invalid-entry
stands in for one line that was cut off or is too long, and its raw has the error.

A session is here only after the user sends it, so the latest work may be
missing. Compare max(modified) for each site with the time asked about.

entry has one row per line of the session file, as the agent wrote it.

line is the number of the line in the file, from 1.
uuid is the id the agent gave the line, or NULL.
type and subtype are the agent's own names for the line and differ between
    agents. The reading_json topic says what they are for each agent.
timestamp is when the line was written, in UTC, as text in the form of
    session.modified, or NULL.
raw is the line itself, which is JSON. It is read from the session when a query
    names it, and is NULL while a session that was sent again is still to be indexed.

message has one row per line that says something in the conversation, with the
session_id, line, uuid, timestamp, and raw of that line. Its type and subtype are
the same for every agent.

type is who produced it: user, assistant, or system.
subtype is what it holds. Typed conversation is text under type user or
    assistant. A tool call is (assistant, tool_use) and its result is
    (user, tool_result), so type = 'user' alone admits tool output. Model
    reasoning is (assistant, thinking). Context the agent's program wrote into
    the conversation is meta. A system message has a subtype such as api_error
    or compact_boundary. Tool calls and results are most messages.
text is what it says: the words of a prompt or a reply, the reasoning, a tool call
    as its name and arguments, or a tool result as its output. The text of
    reasoning is empty where the agent kept none.
ide_tags is what the agent's program put before a prompt, such as the file open
    in the editor, or NULL. It is not in text.

tool_use has one row per tool call, with the result of the call on the same row.

id is the id the agent gave the call.
name is the tool, as the agent names it.
line, uuid, and timestamp are those of the call.
input_raw is the arguments of the call, as JSON.
result_line, result_uuid, and result_timestamp are those of the result. They and
    the three columns below are NULL while the call has no result.
is_error is 1 when the call failed, else 0.
output is what the tool gave, as text. For a call that started an agent, it is the
    report of the agent, also when the agent ran in the background. result_line and
    result_timestamp are then those of the report.
result_raw is what the agent itself recorded of the result, as JSON, or NULL.

A call took the time from timestamp to result_timestamp."#,
    },
    HelpTopic {
        topic: "full_text_search",
        short: "message_text, which searches what was said, and its query syntax",
        full: r#"message_text searches for words in what was said in the sessions. Select FROM it.

message_text(query [, snippet_len]) searches the text of every message. It
returns (session_id, line, type, subtype, score, snippet), one row per matching
message, best match first. A row joins to message on (session_id, line). Matched
terms in snippet are wrapped in «guillemets»; snippet_len is its length in
characters, about, default 200 and at most 400. Every match is returned, so give a
LIMIT unless you count them.

type and subtype are those of the message, which the session_tables topic
describes. Tool calls and results are most messages. To search only what the user
and the assistant wrote, add WHERE subtype = 'text'.

Query syntax:
- Plain terms: refactor cache matches either term
- Require all: refactor AND cache, or +refactor +cache
- Exclude: refactor -cache
- Phrase: "prepared plan"
- Start of a word: telem*
- Group: +telemetry +(send push)
A term matches whole words in any case. Punctuation separates words, so
session_type is found as the phrase "session type". Filter by type, subtype, or
session_id with WHERE and not inside the query.

Hit with its full message:
SELECT m.session_id, m.line, m.type, t.snippet, m.text
FROM message_text('prepared plan') t
JOIN message m ON m.session_id = t.session_id AND m.line = t.line
ORDER BY t.score DESC LIMIT 20;

Sessions ranked by hits:
SELECT s.id, s.title, s.site, count(*) AS hits
FROM message_text('telemetry') t
JOIN session s ON s.id = t.session_id
GROUP BY s.id, s.title, s.site ORDER BY hits DESC;"#,
    },
    HelpTopic {
        topic: "reading_json",
        short: "reading raw, input_raw, and result_raw",
        full: r#"raw on entry and message, and input_raw and result_raw on tool_use, are JSON text
in the shape the agent writes. The shape differs between agents, so scope rows by
session.session_type first; a path of another shape yields NULL without an error.
To learn a shape, read one row: SELECT substr(raw, 1, 2000) FROM entry ... LIMIT 1.

json_extract(json, path) returns one value: the path is $ then .key and [index]
steps. A string comes back unquoted, a number as a number, an object or array as
JSON text, a missing step as NULL. The -> and ->> operators also work, as
raw->'message'->>'model'. json_each(json, path) gives one row per element of an
array.

In a claude session, the words of a prompt are in raw at $.message.content. What
the user typed while the agent was at work is in an entry of type attachment, at
$.attachment.prompt.

In a claude session, one API response is written as one row per content block and
every row repeats the response's usage. Sum usage per response, not per row:
SELECT sum(out) AS output_tokens FROM
 (SELECT max(json_extract(raw, '$.message.usage.output_tokens')) AS out
  FROM message
  WHERE session_id = '<ID>' AND type = 'assistant'
  GROUP BY json_extract(raw, '$.message.id'));

In a codex session, a line has a type, which is entry.type, and a payload, whose own
type is entry.subtype. The messages are the lines of type response_item. tool_use has
what Codex ran: exec_command for a command, apply_patch for a patch, and
mcp__<server>__<tool>. A call that runs none of these is a message alone, as is every
call in a session from an early version of Codex. token_usage_record has the tokens
of one response in raw->'payload'->'usage'.

In a grok session, a line is one update of the session: a method, the time in
seconds, and params with the update. entry.type is the kind of the update, which
is raw->'params'->'update'->>'sessionUpdate', and entry.subtype the status of a
tool call or the type of a chunk's content. What was said comes in chunks, so one
response can be several rows: user_message_chunk, agent_message_chunk, and
agent_thought_chunk. A tool call is a tool_call row, and its result the
tool_call_update row that says completed or failed. A turn_completed row has the
tokens and the cost of one turn in raw->'params'->'update'->'usage'. The turns that
a rewind left behind are rows too: a rewind_marker row says where one went back to.

In a gemini session, line 1 is of type session and has the session's own id and
when it started. entry.type is otherwise the line's type: user, gemini for a
response, or info, warning, or error for what Gemini CLI told the user. One response
is one row with its thoughts, its text, and its tool calls, and raw has its tokens
and its model. Gemini CLI writes a message again when it has more of it, and only
the last of those lines is a row, so the lines of a session have gaps. A user message
of subtype tool_result is what the model was sent of a tool's result, which tool_use
has too. The types $set, $patch, and $rewindTo are lines that change what Gemini CLI
resumes: the messages they take back or shorten stay as they were written.

In a copilot session, a line is an event of Copilot's log, and line 1 is of type
session.start. entry.type is the type of the event (user.message, assistant.message,
assistant.reasoning, tool.execution_start, tool.execution_complete, ...), entry.uuid
its id, and what it is of is in raw->'data'. One response is one assistant.message row
with its text and the tool calls it asks for, and its reasoning is an
assistant.reasoning row of its own. An event of a sub-agent names that agent in
raw->>'agentId'. The token totals are known once Copilot has shut the session down:
they are in the session.shutdown event, by model, in raw->'data'->'modelMetrics'. The
rows are every event that was copied, also those of turns that the user rewound since.

In a pi session, line 1 is a header of type session. entry.type is the line's
type (message, model_change, usage, compaction, ...) and entry.subtype the role of
a message. One assistant response is one row with all of its blocks, so a tool_use
message can hold text and thinking too. One file holds every branch of a session:
an entry names the one it follows in parentId.

In an opencode session, a line is a session, a message, or a part, and entry.subtype
is the role of a message or the type of a part. What was said is in the parts, so
message has one row per part, and the message's model, tokens, and cost are on the
entry before them. The agent's own JSON is under data, as raw->'data'->>'role'. A
tool call and its result are one part: its text has both, and there is no
tool_result row.

In a cursor session, line 1 is a header of type session, with the name, the mode,
and the last model under meta. Every other line is a message, and entry.subtype is
its role: system, user, assistant, or tool. The agent's own JSON is under data, as
raw->'data'->>'role'. One assistant response is one row with all of its blocks
(text, reasoning, tool-call), and the results of its calls are the tool row after
it, which is a tool_result message. A user row of subtype meta is context that
Cursor put before a prompt. Cursor records no tokens and no cost. Only the header
and the prompts have a time, and a prompt's is to the minute.

In an antigravity session, a line is the conversation, a step, or a generation, which
is one call of the model with its tokens in raw->'chat_model'->'usage'. A step has its
number in raw->>'idx' and Antigravity's number for its type in raw->>'step_type', and
entry.subtype names the types that are read: user_input, planner_response, generic for
most tool calls, run_command, view_file, and others. One response is one planner_response
step with its thinking, text, and tool calls. Each tool call then has a step of its own,
which is its tool_result row. Of a step, only the fields that Gage reads are there, so an
image or a step of a type that is not read says no more than that it happened."#,
    },
    HelpTopic {
        topic: "sql_dialect",
        short: "what SQLite does differently, and the limits of a query",
        full: r#"Queries are SQLite's SQL.

- LIKE ignores the case of ASCII letters. There is no ILIKE. GLOB keeps case.
- Times are ISO 8601 text in UTC. Use datetime('now', '-7 days'), date(modified),
  and strftime('%Y-%m', modified). There is no INTERVAL, date_trunc, or now().
- Booleans are 1 and 0: WHERE is_error, WHERE NOT is_empty.
- CAST(x AS TEXT), not x::text. instr(text, part), not strpos. max(a, b) and
  min(a, b) of two values, not greatest and least. group_concat, not string_agg.
- There are no regular expressions.
- Only reading is allowed, one statement in each call.
- A query is stopped after 30 seconds. Reading the text or raw of every message is
  slow: use message_text to find words, or name sessions with session_id.
- A result holds at most 64 MB, and so does one value. Take substr(column, 1, 800)
  of a wide column.
- Four of a user's queries run at once. Another waits up to 10 seconds for one to
  end, and then fails with an error that says to send it again.

The tables and their columns:
SELECT name, sql FROM sqlite_schema WHERE type IN ('table', 'view') AND sql NOT NULL;
SELECT name, type FROM pragma_table_info('message');"#,
    },
];
