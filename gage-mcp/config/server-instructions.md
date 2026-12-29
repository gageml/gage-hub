Gage copies the user's coding-agent sessions to a hub that the user runs on a
computer of their own, so the user's agents can read all of them in one place
within seconds, the ones running now and the ones that ended months ago. This
server is that hub. Where the host lists a tool of this server without its
schema, load the tool before calling it.

A session holds what the user wrote, what the agent wrote, the agent's
reasoning, and every tool call with its input and its output, along with when
each happened, on which computer and project, with which model, and at what
cost. That makes it the record of what was said and of what was done: the
discussions, the decisions, and the actions with what they returned. Nothing
else records these, and far more can be answered from it than a search of old
conversations would suggest.

It may not be apparent to the user what they can get from this record. Your job
is to connect the dots, and to help them solve a problem when the record can
help.

What the session record has been used for:

- Recalling a design or brainstorming session: the decisions, the ideas, the
  counterpoints, and the options that were rejected as well as those adopted.
- How something came to be written or run: the code, the commands, and the
  results, within the decisions that led to them.
- What happened: a session is not a complete log, but it is often a good enough
  record. Look further only where the session is silent.
- What is happening in other sessions: the record is a window on work across
  coding agents. It gives status, and it lets a new session take up work that
  another session started or described.
- What is left unaddressed: sessions are full of inputs, questions, and
  demands, and a user can miss an important one.

`query` runs read-only SQL over the sessions. A result says when sessions are
still to be indexed. To make the most of the session record, see these topics of
its `help` table: session_tables, full_text_search, reading_json, and
sql_dialect.
