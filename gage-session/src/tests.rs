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

#[test]
fn a_copilot_session_is_read() {
    let event = |second: u32, id: &str, kind: &str, data: Value| {
        json!({"type": kind, "data": data, "id": id,
               "timestamp": format!("2026-01-01T00:00:{second:02}.000Z"), "parentId": null})
    };
    let mut asked = event(
        4,
        "e",
        "user.message",
        json!({"content": "Look", "source": "agent-a1"}),
    );
    asked["agentId"] = json!("a1");
    let session = read_lines(
        "copilot-events 1",
        &[
            event(
                0,
                "a",
                "session.start",
                json!({
                "sessionId": "s", "version": 1, "producer": "copilot-agent",
                "copilotVersion": "1.0.129", "startTime": "2026-01-01T00:00:00.000Z",
                "selectedModel": "chosen", "context": {"cwd": "/w"}}),
            ),
            event(
                1,
                "b",
                "system.message",
                json!({"role": "system", "content": "Be brief"}),
            ),
            event(
                2,
                "c",
                "user.message",
                json!({
                "content": "Hello",
                "attachments": [{"type": "file", "path": "/w/a.rs", "displayName": "a.rs"}]}),
            ),
            event(
                3,
                "d",
                "assistant.reasoning",
                json!({"reasoningId": "r", "content": "Hm"}),
            ),
            asked,
            event(
                5,
                "f",
                "assistant.message",
                json!({
                "messageId": "m", "content": "Hi", "model": "answered", "reasoningText": "Hm",
                "toolRequests": [
                    {"toolCallId": "t1", "name": "view", "arguments": {"path": "/w/a.rs"}},
                    {"toolCallId": "t2", "name": "bash", "arguments": {"command": "false"}}]}),
            ),
            event(
                6,
                "g",
                "tool.execution_start",
                json!({
                "toolCallId": "t1", "toolName": "view", "arguments": {"path": "/w/a.rs"}}),
            ),
            event(
                7,
                "h",
                "tool.execution_start",
                json!({
                "toolCallId": "t2", "toolName": "bash", "arguments": {"command": "false"}}),
            ),
            event(
                8,
                "i",
                "tool.execution_complete",
                json!({
                "toolCallId": "t1", "success": true,
                "result": {"content": "fn main", "detailedContent": "1. fn main",
                           "contents": [{"type": "text", "text": "fn main"},
                                        {"type": "image", "data": "aQ==", "mimeType": "image/png"}]}}),
            ),
            event(
                9,
                "j",
                "tool.execution_complete",
                json!({
                "toolCallId": "t2", "success": false,
                "error": {"message": "exit 1", "code": "failure"}}),
            ),
            // A tool that the user ran, which no response asked for
            event(
                10,
                "k",
                "tool.execution_start",
                json!({
                "toolCallId": "t3", "toolName": "bash", "arguments": {"command": "ls"}}),
            ),
            event(
                11,
                "l",
                "assistant.message",
                json!({"messageId": "n", "content": ""}),
            ),
            event(
                12,
                "m",
                "session.compaction_complete",
                json!({
                "success": true, "summaryContent": "So far"}),
            ),
            event(13, "n", "assistant.turn_end", json!({"turnId": "0"})),
            event(
                14,
                "o",
                "session.shutdown",
                json!({
                "shutdownType": "routine", "sessionStartTime": 1, "totalApiDurationMs": 2,
                "codeChanges": {"linesAdded": 0, "linesRemoved": 0, "filesModified": []},
                "modelMetrics": {
                    "answered": {"requests": {"count": 2, "cost": 1},
                                 "usage": {"inputTokens": 10, "outputTokens": 2,
                                           "cacheReadTokens": 6, "cacheWriteTokens": 3}},
                    "other": {"requests": {"count": 1, "cost": 0},
                              "usage": {"inputTokens": 5, "outputTokens": 1,
                                        "cacheReadTokens": 0, "cacheWriteTokens": 0}}}}),
            ),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("system", "meta", "Be brief"),
            ("user", "text", "Hello"),
            ("assistant", "thinking", "Hm"),
            ("user", "meta", "Look"),
            (
                "assistant",
                "tool_use",
                "Hi\n\nview:\n  path: /w/a.rs\n\nbash:\n  command: 'false'"
            ),
            ("user", "tool_result", "fn main"),
            ("user", "tool_result", "exit 1"),
            ("user", "compact_summary", "So far"),
        ]
    );
    let entry = |line: usize| session.entries.get(line - 1).unwrap();
    assert_eq!(entry(3).uuid.as_deref(), Some("c"));
    assert_eq!(entry(3).timestamp, Some(1_767_225_602_000));
    let attached = entry(3).message.as_ref().unwrap().attachments.as_deref();
    let attached: Value = serde_json::from_str(attached.unwrap()).unwrap();
    assert_eq!(attached[0]["ref"], json!([3, 0]));
    let image = entry(9).message.as_ref().unwrap().attachments.as_deref();
    let image: Value = serde_json::from_str(image.unwrap()).unwrap();
    assert_eq!(image[0]["ref"], json!([9, 1]));
    assert_eq!(entry(7).subtype.as_deref(), Some("view"));
    assert_eq!(entry(2).subtype.as_deref(), Some("system"));

    let calls: Vec<_> = session
        .tool_uses
        .iter()
        .map(|call| {
            let result = call.result.as_ref();
            let output =
                result.map(|result| (result.line, result.output.as_str(), result.is_error));
            (call.id.as_str(), call.name.as_str(), call.line, output)
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("t1", "view", 6, Some((9, "fn main", false))),
            ("t2", "bash", 6, Some((10, "exit 1", true))),
            ("t3", "bash", 11, None),
        ]
    );
    assert_eq!(session.tool_uses[0].input_raw, r#"{"path":"/w/a.rs"}"#);
    assert_eq!(session.tool_uses[0].uuid.as_deref(), Some("f"));

    let summary = &session.summary;
    assert_eq!(summary.title.as_deref(), Some("Hello"));
    assert_eq!(summary.model.as_deref(), Some("answered"));
    assert_eq!((summary.message_count, summary.is_empty), (7, false));
    assert_eq!((summary.input_tokens, summary.output_tokens), (15, 3));
    assert_eq!(summary.cached_tokens, 6);
    assert_eq!(summary.cache_creation_input_tokens, 3);
    assert_eq!(summary.cost_usd, None);
    assert_eq!(summary.first_timestamp_ms, Some(1_767_225_600_000));
    assert_eq!(summary.last_timestamp_ms, Some(1_767_225_614_000));
}

#[test]
fn a_copilot_session_with_no_response_has_the_model_that_was_chosen() {
    let start = json!({"type": "session.start", "id": "a", "timestamp": "2026-01-01T00:00:00Z",
                       "data": {"sessionId": "s", "startTime": "2026-01-01T00:00:00Z"}});
    let change = json!({"type": "session.model_change", "id": "b",
                        "data": {"newModel": "chosen"}});
    let session = read_lines("copilot-events 1", &[start, change]);
    assert_eq!(session.summary.model.as_deref(), Some("chosen"));
    assert!(session.summary.is_empty);
    assert_eq!(messages(&session), []);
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
fn a_grok_session_is_read() {
    let line = |method: &str, seconds: i64, ms: Option<i64>, update: Value| {
        let mut params = json!({"sessionId": "s", "update": update});
        if let Some(ms) = ms {
            params["_meta"] = json!({"eventId": "s-1", "agentTimestampMs": ms});
        }
        json!({"timestamp": seconds, "method": method, "params": params})
    };
    let acp = |ms: i64, update: Value| line("session/update", 1_767_225_600, Some(ms), update);
    let own = |update: Value| line("_x.ai/session/update", 1_767_225_603, None, update);
    let text = |text: &str| json!({"type": "text", "text": text});
    let update = |id: &str, more: Value| {
        let mut update = json!({"sessionUpdate": "tool_call_update", "toolCallId": id});
        update
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        update
    };
    let usage = |more: Value| {
        let mut usage = json!({"inputTokens": 10, "outputTokens": 2, "totalTokens": 12,
            "cachedReadTokens": 3, "cacheCreationTokens": 4, "reasoningTokens": 1,
            "modelCalls": 2, "apiDurationMs": 5, "numTurns": 2,
            "modelUsage": {"grok-x": {"inputTokens": 10, "outputTokens": 2}}});
        usage
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        own(
            json!({"sessionUpdate": "turn_completed", "prompt_id": "p", "stop_reason": "end_turn",
                   "usage": usage, "elapsed_ms": 9}),
        )
    };
    let session = read_lines(
        "grok-updates 1",
        &[
            // What a command of Grok's own printed, and a command of the user
            acp(
                1_767_225_601_000,
                json!({"sessionUpdate": "user_message_chunk",
                "content": text("/help"), "_meta": {"hostTurn": true}}),
            ),
            acp(
                1_767_225_601_000,
                json!({"sessionUpdate": "agent_message_chunk",
                "content": text("The commands"), "_meta": {"hostTurn": true}}),
            ),
            acp(
                1_767_225_601_000,
                json!({"sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": "! ls", "_meta": {"bash_command": "ls"}}}),
            ),
            acp(
                1_767_225_601_500,
                json!({"sessionUpdate": "user_message_chunk",
                "content": text("\nFix it\nnow"), "_meta": {"modelId": "grok-x", "promptIndex": 0}}),
            ),
            acp(
                1_767_225_601_500,
                json!({"sessionUpdate": "user_message_chunk",
                "content": {"type": "image", "data": "aGk=", "mimeType": "image/png"},
                "_meta": {"modelId": "grok-y", "promptIndex": 0}}),
            ),
            acp(
                1_767_225_602_000,
                json!({"sessionUpdate": "agent_thought_chunk", "content": text("Hm")}),
            ),
            acp(
                1_767_225_602_000,
                json!({"sessionUpdate": "tool_call", "toolCallId": "c1",
                "title": "run_terminal_cmd", "status": "pending", "rawInput": {"command": "ls"},
                "_meta": {"x.ai/tool": {"name": "bash", "kind": "execute"}}}),
            ),
            acp(
                1_767_225_602_000,
                json!({"sessionUpdate": "tool_call", "toolCallId": "c2",
                "title": "read_file", "status": "pending"}),
            ),
            acp(
                1_767_225_602_000,
                json!({"sessionUpdate": "tool_call", "toolCallId": "c3",
                "title": "Web Search", "kind": "search", "status": "in_progress",
                "rawInput": {"variant": "WebSearch"}, "_meta": {"backend": true}}),
            ),
            acp(
                1_767_225_602_100,
                update("c1", json!({"status": "in_progress", "title": "ls"})),
            ),
            acp(
                1_767_225_602_200,
                update(
                    "c1",
                    json!({"status": "completed", "content": [
                {"type": "content", "content": text("a.rs")},
                {"type": "content", "content": {"type": "image", "data": "aGk=", "mimeType": "image/png"}},
                {"type": "diff", "path": "/w/a.rs", "oldText": "a", "newText": "b"},
                {"type": "content", "content": text("\nb.rs")}],
                "rawOutput": {"exit_code": 0}}),
                ),
            ),
            acp(
                1_767_225_602_300,
                update("c1", json!({"status": "completed", "rawOutput": "again"})),
            ),
            acp(
                1_767_225_602_300,
                update("c2", json!({"rawInput": {"path": "a.rs"}})),
            ),
            acp(
                1_767_225_602_400,
                update("c2", json!({"status": "failed", "rawOutput": "no file"})),
            ),
            acp(
                1_767_225_602_400,
                update("c3", json!({"status": "completed", "rawOutput": {"n": 2}})),
            ),
            acp(
                1_767_225_602_400,
                update("c4", json!({"status": "completed"})),
            ),
            acp(
                1_767_225_602_500,
                json!({"sessionUpdate": "agent_message_chunk", "content": text("Done")}),
            ),
            usage(json!({"costUsdTicks": 5_000_000_000_i64})),
            own(
                json!({"sessionUpdate": "session_summary_generated", "session_summary": " Fixing "}),
            ),
            acp(
                1_767_225_602_500,
                json!({"sessionUpdate": "session_info_update", "title": null}),
            ),
            own(
                json!({"sessionUpdate": "rewind_marker", "target_prompt_index": 0,
                       "created_at": "2026-01-01T00:00:03Z"}),
            ),
            // A prompt that came while the model worked
            acp(
                1_767_225_602_600,
                json!({"sessionUpdate": "user_message_chunk",
                "content": {"type": "text", "text": "<framed>And that</framed>",
                            "_meta": {"displayText": "And that"}},
                "_meta": {"modelId": "grok-x", "interjection": true}}),
            ),
            usage(json!({"costUsdTicks": 5_000_000_000_i64, "costIsPartial": true})),
            usage(json!({"usageIsIncomplete": true})),
            // One of Grok's own with the name of one of the protocol
            own(json!({"sessionUpdate": "agent_message_chunk", "content": text("Not said")})),
            // From before Grok wrote the method and the time
            json!({"sessionId": "s", "update": {"sessionUpdate": "agent_message_chunk",
                                                "content": text("Old")}}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "meta", "/help"),
            ("system", "meta", "The commands"),
            ("user", "meta", "! ls"),
            ("user", "text", "\nFix it\nnow"),
            ("user", "text", ""),
            ("assistant", "thinking", "Hm"),
            ("assistant", "tool_use", "bash:\n  command: ls"),
            ("assistant", "tool_use", "read_file: null"),
            ("assistant", "tool_use", "Web Search:\n  variant: WebSearch"),
            ("user", "tool_result", "a.rs\nb.rs"),
            ("user", "tool_result", "no file"),
            ("user", "tool_result", r#"{"n":2}"#),
            ("user", "tool_result", ""),
            ("assistant", "text", "Done"),
            ("user", "text", "And that"),
            ("assistant", "text", "Old"),
        ]
    );
    let entry = |line: usize| session.entries.get(line - 1).unwrap();
    let kinds: Vec<_> = [4, 5, 7, 10, 11, 18, 21, 25]
        .map(|line| {
            (
                entry(line).entry_type.as_str(),
                entry(line).subtype.as_deref(),
            )
        })
        .into();
    assert_eq!(
        kinds,
        [
            ("user_message_chunk", Some("text")),
            ("user_message_chunk", Some("image")),
            ("tool_call", Some("pending")),
            ("tool_call_update", Some("in_progress")),
            ("tool_call_update", Some("completed")),
            ("turn_completed", None),
            ("rewind_marker", None),
            ("agent_message_chunk", None),
        ]
    );
    let image = entry(5).message.as_ref().unwrap();
    assert_eq!(
        image.attachments.as_deref(),
        Some(r#"[{"data":"aGk=","mimeType":"image/png","ref":[5,0],"type":"image"}]"#)
    );
    assert_eq!(entry(4).message.as_ref().unwrap().attachments, None);
    // To the millisecond when the update says it, otherwise to the second
    assert_eq!(entry(4).timestamp, Some(1_767_225_601_500));
    assert_eq!(entry(18).timestamp, Some(1_767_225_603_000));
    assert_eq!(
        (entry(26).timestamp, entry(26).uuid.as_deref()),
        (None, None)
    );
    let tools: Vec<_> = session
        .tool_uses
        .iter()
        .map(|call| {
            let result = call.result.as_ref().unwrap();
            let lines = (call.line, result.line);
            (
                call.name.as_str(),
                lines,
                call.input_raw.as_str(),
                result.is_error,
            )
        })
        .collect();
    assert_eq!(
        tools,
        [
            ("bash", (7, 11), r#"{"command":"ls"}"#, false),
            ("read_file", (8, 14), r#"{"path":"a.rs"}"#, true),
            ("Web Search", (9, 15), r#"{"variant":"WebSearch"}"#, false),
        ]
    );
    let result = session.tool_uses.first().unwrap().result.as_ref().unwrap();
    assert_eq!(result.output, "a.rs\nb.rs");
    assert_eq!(result.timestamp, Some(1_767_225_602_200));
    let raw: Value = serde_json::from_str(result.raw.as_deref().unwrap()).unwrap();
    assert_eq!(raw.get("rawOutput"), Some(&json!({"exit_code": 0})));
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Fixing".to_string()),
            model: Some("grok-x".to_string()),
            message_count: 15,
            is_empty: false,
            line_count: 26,
            input_tokens: 30,
            output_tokens: 6,
            cached_tokens: 9,
            cost_usd: Some(0.5),
            cache_creation_input_tokens: 12,
            first_timestamp_ms: Some(1_767_225_601_000),
            last_timestamp_ms: Some(1_767_225_603_000),
        }
    );
}

#[test]
fn a_grok_session_takes_its_title_from_the_first_prompt_until_it_is_given_one() {
    let line = |update: Value| {
        json!({"timestamp": 1, "method": "session/update",
               "params": {"sessionId": "s", "update": update}})
    };
    let prompt = line(json!({"sessionUpdate": "user_message_chunk",
                             "content": {"type": "text", "text": "Fix it"}}));
    let session = read_lines("grok-updates 1", std::slice::from_ref(&prompt));
    assert_eq!(session.summary.title.as_deref(), Some("Fix it"));
    assert_eq!(session.summary.model, None);
    assert_eq!(session.summary.cost_usd, None);
    let renamed = line(json!({"sessionUpdate": "session_info_update", "title": "Build"}));
    let session = read_lines("grok-updates 1", &[prompt, renamed]);
    assert_eq!(session.summary.title.as_deref(), Some("Build"));
    // A session that Grok opened and wrote nothing to
    let empty = read("grok-updates 1", "".as_bytes()).unwrap();
    assert!(empty.summary.is_empty);
    assert_eq!(empty.summary.line_count, 0);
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
fn what_this_build_does_not_know_is_refused() {
    assert!(read("codex-rollout 1", "".as_bytes()).is_err());
    assert!(read("copilot-events 1", "".as_bytes()).is_err());
    let other = r#"{"type":"user.message","id":"a","data":{"content":"Hello"}}"#;
    assert!(read("copilot-events 1", other.as_bytes()).is_err());
    assert!(read("pi-jsonl 1", "".as_bytes()).is_err());
    let newer = r#"{"type":"session","id":"s","version":4}"#;
    assert!(read("pi-jsonl 1", newer.as_bytes()).is_err());
    for other in [
        r#"{"type":"user"}"#,
        r#"{"method":"session/update","params":{}}"#,
    ] {
        let error = read("grok-updates 1", other.as_bytes()).unwrap_err();
        assert!(error.contains("not a Grok session"), "{error}");
    }
}

#[test]
fn an_opencode_session_is_read() {
    let part = |id: &str, message: &str, data: Value| {
        json!({"type": "part", "id": id, "message_id": message, "session_id": "ses_1",
               "time_created": 3000, "data": data})
    };
    let prompt = json!({"type": "message", "id": "msg_1", "time_created": 1000,
                        "data": {"role": "user", "time": {"created": 1000}}});
    let response = json!({"type": "message", "id": "msg_2", "time_created": 2000, "data": {
        "role": "assistant", "modelID": "m", "cost": 0.5,
        "tokens": {"input": 1, "output": 2, "reasoning": 4, "cache": {"read": 8, "write": 16}}}});
    let text = part("prt_1", "msg_1", json!({"type": "text", "text": "Fix it"}));
    let session = read_lines(
        "opencode-jsonl 1",
        &[
            json!({"type": "session", "id": "ses_1", "title": "New session - 2026"}),
            prompt.clone(),
            text.clone(),
            part(
                "prt_2",
                "msg_1",
                json!({"type": "text", "text": "file", "synthetic": true}),
            ),
            // Sent again after a push was cut off
            json!({"type": "session", "id": "ses_1", "title": "Fixing"}),
            prompt,
            text,
            response,
            part("prt_3", "msg_2", json!({"type": "step-start"})),
            part("prt_4", "msg_2", json!({"type": "reasoning", "text": "Hm"})),
            part(
                "prt_5",
                "msg_2",
                json!({"type": "tool", "tool": "bash", "callID": "c1", "state": {
                "status": "completed", "input": {"command": "ls"}, "output": "a.rs",
                "metadata": {"exit": 0}, "time": {"start": 2100, "end": 2200}}}),
            ),
            part(
                "prt_6",
                "msg_2",
                json!({"type": "tool", "tool": "read", "callID": "c2", "state": {
                "status": "error", "input": {}, "error": "no file", "time": {"start": 1, "end": 2}}}),
            ),
            part("prt_7", "msg_2", json!({"type": "text", "text": "Done"})),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "text", "Fix it"),
            ("user", "meta", "file"),
            ("assistant", "thinking", "Hm"),
            ("assistant", "tool_use", "bash:\n  command: ls\n\na.rs"),
            ("assistant", "tool_use", "read: {}\n\nno file"),
            ("assistant", "text", "Done"),
        ]
    );
    let [bash, failed] = session.tool_uses.as_slice() else {
        panic!("{:?}", session.tool_uses);
    };
    let result = bash.result.as_ref().unwrap();
    assert_eq!((bash.line, bash.timestamp), (11, Some(2100)));
    assert_eq!((result.output.as_str(), result.is_error), ("a.rs", false));
    assert!(failed.result.as_ref().unwrap().is_error);
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Fixing".to_string()),
            model: Some("m".to_string()),
            message_count: 2,
            is_empty: false,
            line_count: 13,
            input_tokens: 25,
            output_tokens: 6,
            cached_tokens: 8,
            cost_usd: Some(0.5),
            cache_creation_input_tokens: 16,
            first_timestamp_ms: Some(1000),
            last_timestamp_ms: Some(3000),
        }
    );
}

#[test]
fn a_gemini_session_is_read() {
    let at = |second: u32| format!("2026-01-01T00:00:{second:02}.000Z");
    let call = |status: &str, second: u32| {
        json!({"id": "c1", "name": "run_shell_command", "args": {"command": "ls"},
               "status": status, "timestamp": at(second),
               "displayName": "Shell", "description": "ls", "renderOutputAsMarkdown": false})
    };
    let failed = json!({"id": "c2", "name": "read_file", "args": {}, "status": "error",
        "timestamp": at(6), "result": [{"functionResponse": {
            "id": "c2", "name": "read_file", "response": {"error": "no file"}}}]});
    let mut done = call("success", 5);
    done["result"] = json!([{"functionResponse": {
        "id": "c1", "name": "run_shell_command", "response": {"output": "a.rs"}}}]);
    let response = |more: Value| {
        let mut response = json!({"id": "m3", "timestamp": at(3), "type": "gemini",
            "content": "On it", "model": "m",
            "thoughts": [{"subject": "Plan", "description": "List them", "timestamp": at(2)}],
            "tokens": {"input": 10, "output": 2, "cached": 8, "thoughts": 4, "tool": 1,
                       "total": 17}});
        let more = more.as_object().unwrap().clone();
        response.as_object_mut().unwrap().extend(more);
        response
    };
    let session = read_lines(
        "gemini-jsonl 1",
        &[
            json!({"sessionId": "s1", "projectHash": "5e8d", "startTime": at(0),
                   "lastUpdated": at(0), "kind": "main"}),
            json!({"id": "m1", "timestamp": at(1), "type": "info", "content": "Welcome"}),
            json!({"id": "m2", "timestamp": at(1), "type": "user", "content": [
                {"text": "Fix it"}, {"inlineData": {"mimeType": "image/png", "data": "aGk="}}]}),
            json!({"$set": {"lastUpdated": at(1)}}),
            response(json!({})),
            response(json!({"toolCalls": [call("scheduled", 4)]})),
            response(json!({"toolCalls": [done, failed]})),
            json!({"id": "m4", "timestamp": at(7), "type": "user", "content": [
                {"functionResponse": {"id": "c1", "name": "run_shell_command",
                                      "response": {"output": "a.rs"}}}]}),
            json!({"id": "m5", "timestamp": at(8), "type": "gemini", "content": "Done",
                   "thoughts": [], "tokens": null, "model": "m"}),
            json!({"$set": {"summary": "Fixing"}}),
            json!({"$patch": {"updates": [{"id": "m4", "content": [{"text": "masked"}]}],
                              "removeIds": ["m1"]}}),
            json!({"$rewindTo": "m5"}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("system", "meta", "Welcome"),
            ("user", "text", "Fix it"),
            (
                "assistant",
                "tool_use",
                "Plan\nList them\n\nOn it\n\nrun_shell_command:\n  command: ls\n\nread_file: {}"
            ),
            ("user", "tool_result", "a.rs"),
            ("assistant", "text", "Done"),
        ]
    );
    let types: Vec<_> = session
        .entries
        .iter()
        .map(|e| (e.line, e.entry_type.as_str()))
        .collect();
    assert_eq!(
        types,
        [
            (1, "session"),
            (2, "info"),
            (3, "user"),
            (4, "$set"),
            (7, "gemini"),
            (8, "user"),
            (9, "gemini"),
            (10, "$set"),
            (11, "$patch"),
            (12, "$rewindTo"),
        ]
    );
    let prompt = session.entries[2].message.as_ref().unwrap();
    let attached = prompt.attachments.as_deref().unwrap();
    assert!(attached.contains(r#""ref":[3,1]"#), "{attached}");
    let [shell, failed] = session.tool_uses.as_slice() else {
        panic!("{:?}", session.tool_uses);
    };
    let result = shell.result.as_ref().unwrap();
    assert_eq!((shell.line, shell.uuid.as_deref()), (7, Some("m3")));
    assert_eq!(shell.input_raw, r#"{"command":"ls"}"#);
    // The call was first written before it ran
    assert_eq!(result.timestamp.unwrap() - shell.timestamp.unwrap(), 1000);
    assert_eq!((result.output.as_str(), result.is_error), ("a.rs", false));
    let result = failed.result.as_ref().unwrap();
    assert_eq!((result.output.as_str(), result.is_error), ("no file", true));
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Fixing".to_string()),
            model: Some("m".to_string()),
            message_count: 4,
            is_empty: false,
            line_count: 12,
            input_tokens: 11,
            output_tokens: 6,
            cached_tokens: 8,
            cost_usd: None,
            cache_creation_input_tokens: 0,
            first_timestamp_ms: Some(1_767_225_601_000),
            last_timestamp_ms: Some(1_767_225_608_000),
        }
    );

    // A document of an earlier version, as the collector sends it: what the
    // session says of itself comes again with each push
    let header = json!({"sessionId": "s1", "projectHash": "5e8d", "summary": "Later"});
    let prompt = json!({"id": "m1", "timestamp": at(1), "type": "user",
                        "content": "<session_context>x</session_context>"});
    let session = read_lines(
        "gemini-jsonl 1",
        &[
            json!({"sessionId": "s1", "projectHash": "5e8d"}),
            prompt,
            header,
            json!({"id": "m2", "timestamp": at(2), "type": "user", "content": "/help"}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "meta", "<session_context>x</session_context>"),
            ("user", "text", "/help")
        ]
    );
    assert_eq!(session.summary.title.as_deref(), Some("Later"));
    assert!(session.summary.is_empty);

    let error = read("gemini-jsonl 1", "{\"id\":\"m1\"}\n".as_bytes()).unwrap_err();
    assert!(error.contains("not a Gemini CLI session"), "{error}");
}

#[test]
fn a_cursor_session_is_read() {
    let message = |id: &str, data: Value| json!({"type": "message", "id": id, "data": data});
    let header = |name: &str| {
        json!({"type": "session", "id": "s", "directory": "/w", "meta": {
            "agentId": "s", "name": name, "createdAt": 1_788_443_573_805_i64,
            "lastUsedModel": "last"}})
    };
    let prompt = message(
        "b3",
        json!({"role": "user", "content": [{"type": "text", "text":
            "<timestamp>Thursday, Sep 3, 2026, 6:52 AM (UTC-7)</timestamp>\n\
             <user_query>\nFix the build\n</user_query>"}]}),
    );
    let session = read_lines(
        "cursor-jsonl 1",
        &[
            header("New Agent"),
            message(
                "b1",
                json!({"role": "system", "content": "You are an agent."}),
            ),
            message(
                "b2",
                json!({"role": "user", "content": "<user_info>\nOS: linux\n</user_info>"}),
            ),
            prompt.clone(),
            message(
                "b4",
                json!({"id": "1", "role": "assistant", "content": [
                {"type": "reasoning", "text": "Hm", "signature": "c2ln",
                 "providerOptions": {"cursor": {"modelName": "m"}}},
                {"type": "redacted-reasoning", "data": "x"},
                {"type": "tool-call", "toolCallId": "c1", "toolName": "Shell",
                 "args": {"command": "make"}},
                {"type": "tool-call", "toolCallId": "c2", "toolName": "Read", "args": {}}]}),
            ),
            message(
                "b5",
                json!({"role": "tool", "content": [
                {"type": "tool-result", "toolCallId": "c1", "toolName": "Shell", "result": "ok"},
                {"type": "tool-result", "toolCallId": "c2", "toolName": "Read", "isError": true,
                 "result": [{"type": "text", "text": "no file"}]}]}),
            ),
            // A step that Cursor gave up
            message("b6", json!({"id": "1", "role": "assistant", "content": []})),
            // Sent again after a push was cut off
            header("Building"),
            prompt,
            message(
                "b7",
                json!({"role": "user", "content": [{"type": "text", "text": "So far"}],
                       "providerOptions": {"cursor": {"isSummary": true}}}),
            ),
            message("b8", json!({"role": "user", "content": "Now ship it"})),
            message(
                "b9",
                json!({"id": "1", "role": "assistant",
                       "content": [{"type": "text", "text": "Shipped"}]}),
            ),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("system", "meta", "You are an agent."),
            ("user", "meta", "<user_info>\nOS: linux\n</user_info>"),
            ("user", "text", "Fix the build"),
            (
                "assistant",
                "tool_use",
                "Hm\n\nShell:\n  command: make\n\nRead: {}"
            ),
            ("user", "tool_result", "ok\n\nno file"),
            ("user", "compact_summary", "So far"),
            ("user", "text", "Now ship it"),
            ("assistant", "text", "Shipped"),
        ]
    );
    let prompt = session.entries.get(3).unwrap();
    assert_eq!(prompt.uuid.as_deref(), Some("b3"));
    assert_eq!(prompt.subtype.as_deref(), Some("user"));
    // 2026-09-03T13:52:00Z
    assert_eq!(prompt.timestamp, Some(1_788_443_520_000));
    assert_eq!(
        prompt.message.as_ref().unwrap().ide_tags.as_deref(),
        Some("<timestamp>Thursday, Sep 3, 2026, 6:52 AM (UTC-7)</timestamp>")
    );
    // The prompt that came twice is one entry.
    assert_eq!(session.entries.len(), 11);
    let [shell, read] = session.tool_uses.as_slice() else {
        panic!("{:?}", session.tool_uses);
    };
    assert_eq!(
        (shell.name.as_str(), shell.input_raw.as_str(), shell.line),
        ("Shell", r#"{"command":"make"}"#, 5)
    );
    let result = shell.result.as_ref().unwrap();
    assert_eq!(
        (result.output.as_str(), result.is_error, result.line),
        ("ok", false, 6)
    );
    let result = read.result.as_ref().unwrap();
    assert_eq!((result.output.as_str(), result.is_error), ("no file", true));
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Building".to_string()),
            model: Some("m".to_string()),
            message_count: 6,
            is_empty: false,
            line_count: 12,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost_usd: None,
            cache_creation_input_tokens: 0,
            first_timestamp_ms: Some(1_788_443_520_000),
            last_timestamp_ms: Some(1_788_443_573_805),
        }
    );
}

#[test]
fn a_cursor_session_has_the_title_and_the_model_that_its_messages_lack() {
    let header = json!({"type": "session", "id": "s", "meta": {"name": "New Agent",
                        "lastUsedModel": "last"}});
    let failed = json!({"type": "message", "id": "b2", "data": {"role": "tool",
        "content": [{"type": "tool-result", "toolCallId": "c1", "result": {"code": 1}}],
        "providerOptions": {"cursor": {"highLevelToolCallResult": {"isError": true}}}}});
    let session = read_lines(
        "cursor-jsonl 1",
        &[
            header,
            json!({"type": "message", "id": "b0", "data": {"role": "user", "content": [
                {"type": "text", "text": "<timestamp>Sometime (UTC)</timestamp>\n\
                                          <user_query>List them</user_query>"}]}}),
            json!({"type": "message", "id": "b1", "data": {"role": "assistant", "content": [
                {"type": "tool-call", "toolCallId": "c1", "toolName": "Shell", "args": {}}]}}),
            failed,
        ],
    );
    assert_eq!(session.summary.title.as_deref(), Some("List them"));
    assert_eq!(session.summary.model.as_deref(), Some("last"));
    assert_eq!(session.summary.first_timestamp_ms, None);
    let result = session.tool_uses.first().unwrap().result.clone().unwrap();
    assert_eq!(
        (result.output.as_str(), result.is_error),
        (r#"{"code":1}"#, true)
    );

    assert!(read("cursor-jsonl 1", "".as_bytes()).is_err());
    let no_header = r#"{"type":"message","id":"b","data":{"role":"user","content":"Hi"}}"#;
    assert!(read("cursor-jsonl 1", no_header.as_bytes()).is_err());
}

#[test]
fn an_antigravity_conversation_is_read() {
    let step = |idx: i64, step_type: i64, status: i64, seconds: i64, rest: Value| {
        let at = format!("2026-12-15T11:04:{seconds:02}.000Z");
        let mut step = json!({"type": "step", "idx": idx, "step_type": step_type,
                              "status": status, "metadata": {"created_at": at}});
        for (key, value) in rest.as_object().unwrap() {
            match key.as_str() {
                "tool_call" => step["metadata"][key] = value.clone(),
                _ => step[key] = value.clone(),
            }
        }
        step
    };
    let call = |id: &str, name: &str, arguments: &str| json!({"id": id, "name": name, "arguments_json": arguments});
    let ls = call("c1", "run_command", r#"{"CommandLine":"ls"}"#);
    let read = call("c2", "view_file", r#"{"Path":"/x"}"#);
    let old = call("c3", "run_command", "ls");
    let prompt = step(
        0,
        14,
        3,
        1,
        json!({"user_input": {"user_response": "Fix it"}}),
    );
    let response = step(
        1,
        15,
        3,
        2,
        json!({"planner_response": {"thinking": "Hm", "response": "I look",
                                   "tool_calls": [ls, read]}}),
    );
    let session = read_lines(
        "antigravity-jsonl 1",
        &[
            json!({"type": "conversation", "id": "c-1"}),
            prompt.clone(),
            // Sent again after a push was cut off
            json!({"type": "conversation", "id": "c-1", "title": "Fixing"}),
            prompt,
            response,
            step(
                2,
                132,
                3,
                3,
                json!({"tool_call": ls, "generic": {"result": {"result": "a.rs"}}}),
            ),
            step(
                3,
                8,
                7,
                4,
                json!({"tool_call": read, "error": {"short_error": "no file"},
                       "view_file": {"absolute_path_uri": "file:///x"}}),
            ),
            // A call whose response is not there, from before the results
            // of tools were kept in one way
            step(
                4,
                21,
                3,
                5,
                json!({"tool_call": old,
                       "run_command": {"exit_code": 0, "combined_output": {"full": "b.rs"}}}),
            ),
            step(
                5,
                90,
                3,
                6,
                json!({"ephemeral_message": {"content": "Be brief"}}),
            ),
            step(6, 81, 3, 7, json!({})),
            step(
                7,
                15,
                3,
                8,
                json!({"planner_response": {"response": "Done"}}),
            ),
            json!({"type": "generation", "idx": 0, "step_indices": [1], "chat_model": {
                "response_model": "gemini-pro-default", "model_display_name": "Gemini 3.1 Pro",
                "usage": {"input_tokens": 1, "output_tokens": 6, "cache_read_tokens": 8,
                          "cache_write_tokens": 16}}}),
            json!({"type": "generation", "idx": 1, "chat_model": {
                "response_model": "other", "usage": {"input_tokens": 2, "output_tokens": 1}}}),
        ],
    );
    assert_eq!(
        messages(&session),
        [
            ("user", "text", "Fix it"),
            (
                "assistant",
                "tool_use",
                "Hm\n\nI look\n\nrun_command:\n  CommandLine: ls\n\nview_file:\n  Path: /x"
            ),
            ("user", "tool_result", "a.rs"),
            ("user", "tool_result", "no file"),
            ("user", "tool_result", "b.rs"),
            ("user", "meta", "Be brief"),
            ("assistant", "text", "Done"),
        ]
    );
    let kinds: Vec<_> = session
        .entries
        .iter()
        .map(|entry| (entry.entry_type.as_str(), entry.subtype.as_deref()))
        .collect();
    assert_eq!(kinds.get(8), Some(&("step", None)));
    assert_eq!(kinds.get(4), Some(&("step", Some("generic"))));
    let [ls, read, old] = session.tool_uses.as_slice() else {
        panic!("{:?}", session.tool_uses);
    };
    let result = ls.result.as_ref().unwrap();
    assert_eq!((ls.line, ls.name.as_str()), (5, "run_command"));
    assert_eq!(ls.input_raw, r#"{"CommandLine":"ls"}"#);
    assert_eq!((result.line, result.output.as_str()), (6, "a.rs"));
    assert_eq!((result.is_error, result.raw.as_deref()), (false, None));
    let result = read.result.as_ref().unwrap();
    assert_eq!((result.output.as_str(), result.is_error), ("no file", true));
    assert_eq!(
        result.raw.as_deref(),
        Some(r#"{"absolute_path_uri":"file:///x"}"#)
    );
    // Arguments that are not JSON are the text that they are
    assert_eq!((old.line, old.input_raw.as_str()), (8, r#""ls""#));
    assert_eq!(old.result.as_ref().unwrap().output, "b.rs");
    assert_eq!(
        session.summary,
        Summary {
            title: Some("Fixing".to_string()),
            model: Some("Gemini 3.1 Pro".to_string()),
            message_count: 6,
            is_empty: false,
            line_count: 13,
            input_tokens: 27,
            output_tokens: 7,
            cached_tokens: 8,
            cost_usd: None,
            cache_creation_input_tokens: 16,
            first_timestamp_ms: Some(1_797_332_641_000),
            last_timestamp_ms: Some(1_797_332_648_000),
        }
    );
}
