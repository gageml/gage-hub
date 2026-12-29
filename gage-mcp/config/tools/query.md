+++
name = "query"

[parameters.sql]
type = "string"
description = "SQL (SQLite dialect) to run against the user's sessions. The result is stored under a cursor and page 1 is returned. Omit sql when reading a later page: a call has sql or cursor, never both."

[parameters.cursor]
type = "string"
description = "Cursor from the first line of an earlier result, to read another of its pages. Send cursor and page alone, without sql: the result is already stored and the query is not re-run. A result expires one hour after it was written."

[parameters.page]
type = "integer"
description = "Page of the cursor's result to return, starting at 1 (default 1). Used only with cursor, never with sql."

[annotations]
read_only_hint = true
idempotent_hint = true
+++

Run SQL over the coding-agent sessions the user has sent to their hub. Results
are YAML pages. A result of more than one page ends with the arguments for its
next page: cursor and page, sent without sql.

The database is SQLite: no ILIKE (LIKE ignores case), no INTERVAL (use
datetime('now', '-7 days')), no `::` casts. `SELECT name, type FROM
pragma_table_info('message')` gives a table's columns.

The `help` table says what the columns mean and how to search. Read a topic with
`SELECT full FROM help WHERE topic = '<topic>'`. The topics:

session_tables: the session, message, entry, and tool_use tables and their columns
full_text_search: message_text, which searches what was said, and its query syntax
reading_json: reading raw, input_raw, and result_raw
sql_dialect: what SQLite does differently, and the limits of a query

The tables are session, entry, message, and tool_use. session is keyed by `id`,
the id the agent itself shows for the session; the other three name their
session `session_id`, and rows within a session are ordered by `line`.

session is one row per session: `title`, `project` the directory the agent
worked in, `site` the computer, `session_type` the agent (claude, codex, grok,
gemini, cursor, copilot, opencode, pi, or antigravity),
`modified` the time of the last change in UTC, `model`, `message_count`,
`line_count`, `is_empty`, the token totals, and `cost_usd`.

message is one row per message. `type` is who produced it: user, assistant, or
system. `subtype` is what it holds: text, thinking, tool_use, or tool_result,
and for system messages a value such as api_error or compact_boundary. Typed
conversation is subtype text under type user or assistant; a tool result is
(user, tool_result), so type = 'user' alone admits tool output.

tool_use is one row per tool call, joined to its result: `name`, `output`, and
`is_error`, true when the call failed.

entry is one row per line of the session file. entry and message carry `raw`,
tool_use carries `input_raw` and `result_raw`, each JSON in the agent's own
shape.

`message_text('terms')` searches what was said. Select FROM it: it returns
`session_id`, `line`, `type`, `subtype`, `score`, and `snippet`, best match
first. It has no `text` column: join to message on `session_id` and `line` for
that. Use it to find where something was discussed, then read around the line
it names.

Read a session's messages from message by `session_id` ordered by `line`,
taking `substr(text, 1, 800)` over full `text` or `raw` on wide rows.
