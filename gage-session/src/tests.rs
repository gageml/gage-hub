use super::*;

/// Reads the session, and checks on the way that reading it in two parts,
/// cut at any byte, says of it what reading it at once does.
fn read_lines(format: &str, lines: &[Value]) -> Session {
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    reads_the_same_in_parts(format, text.as_bytes());
    // A last line with no line break yet is a line too.
    reads_the_same_in_parts(format, text.trim_end().as_bytes());
    read(format, text.as_bytes()).unwrap()
}

/// What the parts of a session said of it, put together as the index does.
#[derive(Default)]
struct Parts {
    entries: Vec<Entry>,
    tool_uses: Vec<ToolUse>,
    summary: Summary,
}

impl Parts {
    fn add(&mut self, grown: Grown) {
        self.entries.retain(|e| e.line < grown.first_line);
        self.tool_uses.retain(|t| t.line < grown.first_line);
        for tool_use in grown.tool_uses {
            self.tool_uses
                .retain(|t| (t.id.as_str(), t.line) != (tool_use.id.as_str(), tool_use.line));
            self.tool_uses.push(tool_use);
        }
        self.entries.extend(grown.entries);
        self.summary = grown.summary;
    }

    fn assert_is(mut self, mut session: Session, what: &str) {
        let order = |t: &ToolUse| (t.line, t.id.clone());
        self.tool_uses.sort_by_key(order);
        session.tool_uses.sort_by_key(order);
        assert_eq!(self.entries, session.entries, "{what}");
        assert_eq!(self.tool_uses, session.tool_uses, "{what}");
        assert_eq!(self.summary, session.summary, "{what}");
    }
}

fn reads_the_same_in_parts(format: &str, content: &[u8]) {
    if Reader::new(format).is_none() {
        return;
    }
    let whole = || read(format, content).unwrap();
    for cut in 0..=content.len() {
        let start = &content[..cut];
        let mut reader = Reader::new(format).unwrap();
        let mut parts = Parts::default();
        let at_once = read(format, start);
        match reader.read(start) {
            Ok(grown) => {
                parts.add(grown);
                let first = Parts {
                    entries: std::mem::take(&mut parts.entries),
                    tool_uses: parts.tool_uses.clone(),
                    summary: parts.summary.clone(),
                };
                parts.entries = first.entries.iter().map(same_entry).collect();
                first.assert_is(at_once.unwrap(), &format!("the first {cut} bytes"));
            }
            // What cannot be read by itself is read whole, which is not
            // what is tried here.
            Err(_) => {
                assert!(at_once.is_err(), "the first {cut} bytes");
                continue;
            }
        }
        assert!(reader.position() <= cut as u64);
        let read_to = reader.position() as usize;
        parts.add(reader.read(&content[read_to..]).unwrap());
        parts.assert_is(whole(), &format!("cut at {cut} bytes"));
    }
}

fn same_entry(entry: &Entry) -> Entry {
    let same = |m: &Message| Message {
        message_type: m.message_type,
        subtype: m.subtype,
        text: m.text.clone(),
        attachments: m.attachments.clone(),
        ide_tags: m.ide_tags.clone(),
    };
    Entry {
        line: entry.line,
        uuid: entry.uuid.clone(),
        entry_type: entry.entry_type.clone(),
        subtype: entry.subtype.clone(),
        timestamp: entry.timestamp,
        raw: match &entry.raw {
            Raw::Line { start, length } => Raw::Line {
                start: *start,
                length: *length,
            },
            Raw::Invalid(text) => Raw::Invalid(text.clone()),
        },
        message: entry.message.as_ref().map(same),
    }
}

/// The type, subtype, and text of each message.
fn messages(session: &Session) -> Vec<(&str, &str, &str)> {
    session
        .entries
        .iter()
        .filter_map(|e| e.message.as_ref())
        .map(|m| (m.message_type, m.subtype, m.text.as_str()))
        .collect()
}

#[test]
fn a_claude_session_is_read() {
    let usage = json!({"input_tokens": 1, "output_tokens": 2, "cache_read_input_tokens": 3,
                       "cache_creation_input_tokens": 4});
    let session = read_lines(
        "claude-jsonl 1",
        &[
            json!({"type": "user", "uuid": "u1", "timestamp": "2026-01-01T00:00:01Z",
                   "message": {"content": "<ide_opened_file>x</ide_opened_file>\nFix it\nnow"}}),
            json!({"type": "assistant", "timestamp": "2026-01-01T00:00:02Z",
                   "message": {"id": "r1", "model": "m", "usage": usage,
                               "content": [{"type": "thinking", "thinking": "Hm"}]}}),
            json!({"type": "assistant",
                   "message": {"id": "r1", "model": "m", "usage": usage, "content": [
                       {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}]}}),
            json!({"type": "user", "toolUseResult": {"stdout": "a"}, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "a", "is_error": true}]}}),
            json!({"type": "system", "subtype": "turn_duration"}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "text", "Fix it\nnow"),
            ("assistant", "thinking", "Hm"),
            ("assistant", "tool_use", "Bash:\n  command: ls"),
            ("user", "tool_result", "a"),
        ]
    );
    let first = session.entries.first().unwrap().message.as_ref().unwrap();
    assert_eq!(
        first.ide_tags.as_deref(),
        Some("<ide_opened_file>x</ide_opened_file>")
    );
    let call = session.tool_uses.first().unwrap();
    let result = call.result.as_ref().unwrap();
    assert_eq!(
        (call.line, call.input_raw.as_str()),
        (3, r#"{"command":"ls"}"#)
    );
    assert_eq!((result.line, result.is_error), (4, true));
    assert_eq!(result.raw.as_deref(), Some(r#"{"stdout":"a"}"#));
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Fix it".to_string()),
            model: Some("m".to_string()),
            message_count: 4,
            is_empty: false,
            line_count: 5,
            input_tokens: 8,
            output_tokens: 2,
            cached_tokens: 3,
            cost_usd: None,
            cache_creation_input_tokens: 4,
            first_timestamp_ms: Some(1_767_225_601_000),
            last_timestamp_ms: Some(1_767_225_602_000),
        }
    );
}

/// What came while the agent was at work, as Claude Code writes it.
fn queued(mode: &str, origin: &str, prompt: Value) -> Value {
    json!({"type": "attachment", "uuid": "q", "timestamp": "2026-01-01T00:00:01Z",
           "attachment": {"type": "queued_command", "commandMode": mode, "prompt": prompt,
                          "origin": {"kind": origin}}})
}

#[test]
fn what_a_person_typed_while_claude_was_at_work_is_a_prompt() {
    let image = json!({"type": "image", "source": {"type": "base64", "data": "x"}});
    let lines = [
        queued(
            "prompt",
            "human",
            json!([{"type": "text", "text": "<ide_selection>x</ide_selection>\nUse one"}, image]),
        ),
        queued("prompt", "human", json!("Not two")),
        // As it was written before it said where it is from
        json!({"type": "attachment", "attachment": {
            "type": "queued_command", "commandMode": "prompt", "prompt": "Nor three"}}),
    ];
    let session = read_lines("claude-jsonl 1", &lines);
    assert_eq!(
        messages(&session),
        [
            ("user", "text", "Use one"),
            ("user", "text", "Not two"),
            ("user", "text", "Nor three"),
        ]
    );
    let first = session.entries.first().unwrap();
    assert_eq!(first.entry_type, "attachment");
    let message = first.message.as_ref().unwrap();
    assert_eq!(
        message.ide_tags.as_deref(),
        Some("<ide_selection>x</ide_selection>")
    );
    assert!(message.attachments.as_ref().unwrap().contains("image"));
    let summary = &session.summary;
    assert_eq!(
        (
            summary.title.as_deref(),
            summary.message_count,
            summary.is_empty
        ),
        (Some("Use one"), 3, false)
    );
}

#[test]
fn what_else_came_while_claude_was_at_work_is_not_from_a_person() {
    let mut peer = queued(
        "prompt",
        "peer",
        json!("<agent-message>Done</agent-message>"),
    );
    peer["attachment"]["isMeta"] = json!(true);
    let ended = "<task-notification>It ended</task-notification>";
    let lines = [
        peer,
        queued("task-notification", "task-notification", json!(ended)),
        json!({"type": "attachment", "attachment": {"type": "date", "prompt": "No"}}),
    ];
    let session = read_lines("claude-jsonl 1", &lines);
    assert_eq!(
        messages(&session),
        [("user", "meta", "<agent-message>Done</agent-message>")]
    );
    let summary = &session.summary;
    assert_eq!((summary.title.as_deref(), summary.is_empty), (None, true));
}

#[test]
fn the_report_of_an_agent_is_the_result_of_its_call() {
    let call = |id: &str, name: &str| {
        json!({"type": "assistant", "message": {"id": id, "content": [
            {"type": "tool_use", "id": id, "name": name, "input": {}}]}})
    };
    let launched = |id: &str, agent: &str| {
        json!({"type": "user", "toolUseResult": {"agentId": agent}, "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": "It is running"}]}})
    };
    let ended = |id: &str, status: &str, rest: &str| {
        json!(format!(
            "<task-notification><tool-use-id>{id}</tool-use-id><status>{status}</status>\
             <summary>It {status}</summary>{rest}</task-notification>"
        ))
    };
    let report = "<agent-message from=\"a2\">\n[Subagent hand-back] The report follows:\n  \
                  Two\n</agent-message>";
    let session = read_lines(
        "claude-jsonl 1",
        &[
            call("t1", "Agent"),
            launched("t1", "a1"),
            call("t2", "Agent"),
            launched("t2", "a2"),
            call("t3", "Agent"),
            launched("t3", "a3"),
            call("t4", "Bash"),
            launched("t4", "a4"),
            json!({"type": "user", "timestamp": "2026-01-01T00:00:09Z", "message": {
                "content": ended("t1", "completed", "<result>One</result>")}}),
            queued("prompt", "peer", json!(report)),
            queued(
                "task-notification",
                "task-notification",
                ended("t2", "completed", ""),
            ),
            queued(
                "task-notification",
                "task-notification",
                ended("t3", "failed", ""),
            ),
            queued(
                "task-notification",
                "task-notification",
                ended("t4", "failed", ""),
            ),
        ],
    );
    let results: Vec<_> = session
        .tool_uses
        .iter()
        .map(|call| call.result.as_ref().unwrap())
        .map(|result| (result.line, result.output.as_str(), result.is_error))
        .collect();
    assert_eq!(
        results,
        [
            (9, "One", false),
            (10, "Two", false),
            (12, "It failed", true),
            (8, "It is running", false),
        ]
    );
    let first = session.tool_uses.first().unwrap().result.as_ref().unwrap();
    assert_eq!(first.timestamp, Some(1_767_225_609_000));
    assert_eq!(first.raw.as_deref(), Some(r#"{"agentId":"a1"}"#));
    // The reports are found among the messages, and what else the notices say
    // is not.
    let said = messages(&session);
    assert_eq!(
        said.get(8..).unwrap(),
        [
            ("user", "tool_result", "One"),
            ("user", "tool_result", "Two")
        ]
    );
    assert_eq!(session.summary.message_count, 10);
}

#[test]
fn a_title_the_user_gave_outranks_the_rest() {
    let session = read_lines(
        "claude-jsonl 1",
        &[
            json!({"type": "user", "message": {"content": "prompt"}}),
            json!({"type": "custom-title", "customTitle": "mine"}),
            json!({"type": "ai-title", "aiTitle": "theirs"}),
        ],
    );
    assert_eq!(session.summary.title.as_deref(), Some("mine"));
}

#[test]
fn a_codex_session_is_read() {
    let item = |payload: Value| json!({"type": "response_item", "timestamp": "2026-01-01T00:00:01Z", "payload": payload});
    let event = |item: Value| {
        json!({"type": "event_msg", "timestamp": "2026-01-01T00:00:02Z",
               "payload": {"type": "item_completed", "item": item}})
    };
    let usage = |input: i64| {
        json!({"type": "token_usage_record", "payload": {"thread_token_usage": {
            "input_tokens": input, "cached_input_tokens": 3, "output_tokens": 2}}})
    };
    let said = |text: &str, kind: &str| {
        item(json!({"type": "message", "role": "user",
                    "content": [{"type": "input_text", "text": text}],
                    "internal_chat_message_metadata_passthrough": {"content_item_kinds": [kind]}}))
    };
    let session = read_lines(
        "codex-rollout 1",
        &[
            json!({"type": "session_meta", "payload": {"id": "s", "cwd": "/w"}}),
            json!({"type": "turn_context", "payload": {"model": "m"}}),
            item(json!({"type": "message", "role": "developer", "content": "Rules"})),
            said("Today is", "environments.environment_context"),
            said("<b>Fix</b> it", "user.text"),
            event(json!({"type": "UserMessage", "id": "u", "content": []})),
            item(json!({"type": "reasoning", "summary": [], "encrypted_content": "x"})),
            item(
                json!({"type": "custom_tool_call", "id": "i", "call_id": "c", "name": "exec",
                        "input": "run()"}),
            ),
            event(
                json!({"type": "CommandExecution", "id": "e1", "command": ["ls"],
                         "aggregated_output": "no", "exit_code": 2, "status": "failed"}),
            ),
            event(
                json!({"type": "FileChange", "id": "e2", "status": "completed",
                         "changes": {"/w/a": {"type": "add", "content": "x"}}, "stdout": "ok"}),
            ),
            usage(5),
            item(json!({"type": "custom_tool_call_output", "call_id": "c",
                        "output": [{"type": "input_text", "text": "out"}]})),
            event(
                json!({"type": "McpToolCall", "id": "e3", "server": "s", "tool": "t",
                         "arguments": {"q": 1}, "error": {"message": "down"}}),
            ),
            item(
                json!({"type": "function_call", "call_id": "d", "name": "look",
                        "arguments": "{\"p\":1}"}),
            ),
            item(json!({"type": "message", "role": "assistant",
                        "content": [{"type": "output_text", "text": "Done"}]})),
            usage(9),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("system", "meta", "Rules"),
            ("user", "meta", "Today is"),
            ("user", "text", "<b>Fix</b> it"),
            ("assistant", "tool_use", "exec: run()"),
            ("user", "tool_result", "out"),
            ("assistant", "tool_use", "look:\n  p: 1"),
            ("assistant", "text", "Done"),
        ]
    );
    let tools: Vec<_> = session
        .tool_uses
        .iter()
        .map(|call| {
            let result = call.result.as_ref().unwrap();
            let lines = (call.line, result.line);
            let name = call.name.as_str();
            (name, lines, result.output.as_str(), result.is_error)
        })
        .collect();
    assert_eq!(
        tools,
        [
            ("exec_command", (8, 12), "no", true),
            ("apply_patch", (8, 12), "ok", false),
            ("mcp__s__t", (13, 13), "down", true),
        ]
    );
    let inputs: Vec<_> = session.tool_uses.iter().map(|c| &c.input_raw).collect();
    assert_eq!(
        inputs,
        [
            r#"{"command":["ls"]}"#,
            r#"{"changes":{"/w/a":{"type":"add"}}}"#,
            r#"{"q":1}"#
        ]
    );
    assert_eq!(
        session.summary,
        Summary {
            title: Some("<b>Fix</b> it".to_string()),
            model: Some("m".to_string()),
            message_count: 6,
            is_empty: false,
            line_count: 16,
            input_tokens: 9,
            output_tokens: 2,
            cached_tokens: 3,
            cost_usd: None,
            cache_creation_input_tokens: 0,
            first_timestamp_ms: Some(1_767_225_601_000),
            last_timestamp_ms: Some(1_767_225_602_000),
        }
    );
    let other = r#"{"type":"event_msg","payload":{}}"#;
    assert!(read("codex-rollout 1", other.as_bytes()).is_err());
}

#[test]
fn a_line_cut_off_is_an_entry_and_one_of_another_kind_is_an_error() {
    let whole = r#"{"type":"user","message":{"content":"a"}}"#;
    let cut = r#"{"type":"user","mess"#;
    let text = format!("{whole}\n\n{cut}");
    let session = read("claude-jsonl 1", text.as_bytes()).unwrap();
    let last = session.entries.last().unwrap();
    assert_eq!((last.line, last.entry_type.as_str()), (3, INVALID_ENTRY));
    let Raw::Invalid(raw) = &last.raw else {
        panic!("{:?}", last.raw);
    };
    let raw: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(raw.get("raw"), Some(&json!(cut)));
    // The blank line counts in where a line is.
    let first = session.entries.first().unwrap();
    let length = whole.len() as u32;
    assert_eq!(first.raw, Raw::Line { start: 0, length });
    assert!(read("claude-jsonl 1", "nonsense".as_bytes()).is_err());
}

#[test]
fn a_line_that_is_too_long_is_an_entry_without_its_text() {
    let whole = r#"{"type":"user","message":{"content":"a"}}"#;
    let long = |size: usize| {
        let (start, end) = (r#"{"type":"system","x":""#, r#""}"#);
        format!("{start}{}{end}", "x".repeat(size - start.len() - end.len()))
    };
    for (end, extra) in [("\n", 1), ("\r\n", 1), ("\n", 100)] {
        let (most, over) = (long(MAX_LINE), long(MAX_LINE + extra));
        let text = [&most, &over, whole, &over].join(end);
        let session = read("claude-jsonl 1", text.as_bytes()).unwrap();
        let entries: Vec<_> = session
            .entries
            .iter()
            .map(|e| (e.line, e.entry_type.as_str()))
            .collect();
        assert_eq!(
            entries,
            [
                (1, "system"),
                (2, INVALID_ENTRY),
                (3, "user"),
                (4, INVALID_ENTRY),
            ]
        );
        // A line is where it is in the content, after one that is left out.
        let line = |n: usize| &session.entries.get(n).unwrap().raw;
        let length = MAX_LINE as u32;
        assert_eq!(line(0), &Raw::Line { start: 0, length });
        let start = (most.len() + over.len() + 2 * end.len()) as u64;
        let length = whole.len() as u32;
        assert_eq!(line(2), &Raw::Line { start, length });
        let Raw::Invalid(raw) = line(3) else {
            panic!("{:?}", line(3));
        };
        assert!(raw.contains("longer than 8388608 bytes"), "{raw}");
    }
}

#[test]
fn a_session_with_too_many_lines_is_refused() {
    let most = "\n".repeat(MAX_LINES as usize);
    assert!(read("claude-jsonl 1", most.as_bytes()).is_ok());
    let error = read("claude-jsonl 1", format!("{most}\n").as_bytes()).unwrap_err();
    assert!(error.contains("more than 1000000 lines"), "{error}");
}

#[test]
fn a_pi_session_is_read() {
    let session = read_lines(
        "pi-jsonl 1",
        &[
            json!({"type": "session", "id": "s", "version": 3, "cwd": "/w"}),
            json!({"type": "message", "id": "a", "message": {"role": "user", "content": "Hello"}}),
            json!({"type": "message", "id": "b", "message": {
                "role": "assistant", "model": "m",
                "usage": {"input": 1, "output": 2, "cacheRead": 3, "cost": {"total": 0.5}},
                "content": [{"type": "text", "text": "Hi"},
                            {"type": "toolCall", "id": "t", "name": "ls", "arguments": {"p": 1}}]}}),
            json!({"type": "message", "id": "c", "message": {
                "role": "toolResult", "toolCallId": "t", "isError": false,
                "content": [{"type": "text", "text": "out"}]}}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "text", "Hello"),
            ("assistant", "tool_use", "Hi\n\nls:\n  p: 1"),
            ("user", "tool_result", "out"),
        ]
    );
    let call = session.tool_uses.first().unwrap();
    assert_eq!(call.result.as_ref().unwrap().output, "out");
    assert_eq!(session.summary.title.as_deref(), Some("Hello"));
    assert_eq!(session.summary.input_tokens, 4);
    assert_eq!(session.summary.cost_usd, Some(0.5));
}
