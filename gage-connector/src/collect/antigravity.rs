//! The collector of Antigravity conversations, each a SQLite database at
//! `<store>/conversations/<id>.db`.
//!
//! The stores are the folders of `~/.gemini` that the Antigravity programs
//! keep: `antigravity` for the desktop program, `antigravity-cli` for `agy`,
//! and `antigravity-ide` for an editor from before it shared the first. A
//! conversation that is in two of them is read from the one written last.
//!
//! A database has a row for each step of the conversation, which holds the
//! step as Protocol Buffers. Antigravity publishes no description of them.
//! The numbers and names of the fields here are those of the descriptors
//! that its own programs carry, as `agy` 1.6.2 has them, and only fields
//! that are named in [`schema`] are read. What else a step holds is left
//! out, such as an image, the signature of a block of thinking, and the
//! prompt that was sent to the model.
//!
//! A conversation is sent as lines of JSON: one for the conversation, then
//! one for each step, and one for each call of the model with its tokens.
//! A step changes while it runs, so it is sent when it is finished, and
//! the steps are sent in their order. When a user goes back in a
//! conversation, Antigravity writes other steps in the place of the ones
//! after that point, and the server keeps what it was sent.
//!
//! A conversation from before the databases is a file that ends in `.pb`,
//! which is encrypted. It is not read.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use chrono::DateTime;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::wire::clean;

use super::{
    Batch, Collector, Content, Record, Records, Session, Summary, entries, in_home, project_of,
    title_of,
};

/// The folders of the root that hold conversations.
const STORES: [&str; 3] = ["antigravity", "antigravity-cli", "antigravity-ide"];

/// A step may never be finished, as when Antigravity was stopped. It is
/// sent as it is once the conversation has not changed for this long.
const GIVEN_UP: Duration = Duration::from_secs(60 * 60);

/// The type of the step that is a prompt of the user, and of the one that
/// is a response of the model.
const USER_INPUT: i64 = 14;
const PLANNER_RESPONSE: i64 = 15;

#[derive(Debug)]
pub struct Antigravity;

impl Collector for Antigravity {
    fn session_type(&self) -> &'static str {
        "antigravity"
    }

    fn content_format(&self) -> &'static str {
        "antigravity-jsonl 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        in_home(".gemini")
    }

    /// Other programs keep their files in `~/.gemini` too, so only a store
    /// says that Antigravity ran.
    fn is_present(&self, root: &Path) -> bool {
        !stores(root).is_empty()
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut sessions: HashMap<String, Session> = HashMap::new();
        for store in stores(root) {
            for file in entries(&store.join("conversations"))? {
                let path = file.path();
                let name = file.file_name();
                let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".db")) else {
                    continue;
                };
                let Some((size, modified)) = written(&path) else {
                    continue;
                };
                let directory = known_directory(&path, size, modified);
                let session = Session {
                    id: clean(stem),
                    native_id: stem.to_string(),
                    project: directory.as_deref().map(project_of).unwrap_or_default(),
                    path,
                    size,
                    modified,
                };
                let is_later = sessions
                    .get(&session.id)
                    .is_none_or(|other| other.modified < session.modified);
                if is_later {
                    sessions.insert(session.id.clone(), session);
                }
            }
        }
        Ok(sessions.into_values().collect())
    }

    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        let db = open(&session.path)?;
        Ok(directory_of(&conversation(&db, &session.path)?))
    }

    /// Antigravity keeps the title apart from the conversation. A message
    /// is a prompt, a response, or a step that a tool call made.
    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let db = open(&session.path)?;
        let mut summary = Summary {
            title: title(&session.path),
            is_empty: true,
            ..Summary::default()
        };
        let mut steps = db.prepare("SELECT step_type, step_payload FROM steps ORDER BY idx")?;
        let mut rows = steps.query([])?;
        while let Some(row) = rows.next()? {
            let step_type: i64 = row.get(0)?;
            let payload: Option<Vec<u8>> = row.get(1)?;
            let step = decode(&payload.unwrap_or_default(), schema::STEP)?;
            let is_said = matches!(step_type, USER_INPUT | PLANNER_RESPONSE);
            if is_said || step.pointer("/metadata/tool_call").is_some() {
                summary.messages += 1;
            }
            summary.is_empty &= !is_said;
            if step_type == USER_INPUT && summary.title.is_none() {
                summary.title = title_of(prompt(&step));
            }
        }
        let first = db
            .query_row(
                "SELECT data FROM gen_metadata ORDER BY idx LIMIT 1",
                [],
                blob,
            )
            .optional()?;
        if let Some(data) = first {
            let generation = decode(&data, schema::GENERATION)?;
            let name = |key: &str| {
                let name = generation
                    .pointer(&format!("/chat_model/{key}"))?
                    .as_str()?;
                (!name.is_empty()).then(|| name.to_string())
            };
            summary.model = name("model_display_name").or_else(|| name("response_model"));
        }
        Ok(summary)
    }

    fn content(&self, session: &Session) -> Content {
        Content::Records(Box::new(Steps {
            path: session.path.clone(),
            id: session.native_id.clone(),
            modified: session.modified,
            now: SystemTime::now(),
        }))
    }
}

/// The folders under `root` that have conversations: `root` itself when it
/// is one store, and each store that it holds.
fn stores(root: &Path) -> Vec<PathBuf> {
    let held = STORES.iter().map(|store| root.join(store));
    let stores = [root.to_path_buf()].into_iter().chain(held);
    stores
        .filter(|store| store.join("conversations").is_dir())
        .collect()
}

/// How much of the database at `path` is written, and when it last was.
/// SQLite keeps what was written last in a file beside the database.
/// `None` when the database was removed.
fn written(path: &Path) -> Option<(u64, SystemTime)> {
    let metadata = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let mut size = metadata.len();
    let mut modified = metadata.modified().ok()?;
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    if let Ok(log) = fs::metadata(log) {
        size += log.len();
        modified = modified.max(log.modified().ok()?);
    }
    Some((size, modified))
}

/// The directory of each conversation, by its database, with the size and
/// the time that the database had when it was read. The sources are looked
/// through every few seconds, and to know the directory is to open the
/// database.
type Directories = HashMap<PathBuf, (u64, SystemTime, Option<PathBuf>)>;

static DIRECTORIES: LazyLock<Mutex<Directories>> = LazyLock::new(Mutex::default);

/// The directory of the conversation at `path`, read again only when the
/// database has changed. `None` also for a database that cannot be read,
/// which is said when its conversation is sent.
fn known_directory(path: &Path, size: u64, modified: SystemTime) -> Option<PathBuf> {
    let known = DIRECTORIES
        .lock()
        .expect("no holder panics")
        .get(path)
        .cloned();
    if let Some((known_size, known_modified, directory)) = known
        && (known_size, known_modified) == (size, modified)
    {
        return directory;
    }
    let read = open(path).and_then(|db| conversation(&db, path));
    let directory = read.ok().and_then(|line| directory_of(&line));
    DIRECTORIES
        .lock()
        .expect("no holder panics")
        .insert(path.to_path_buf(), (size, modified, directory.clone()));
    directory
}

fn open(path: &Path) -> anyhow::Result<Connection> {
    // Antigravity can be running, and this never writes.
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags).with_context(|| format!("opening {}", path.display()))
}

fn blob(row: &rusqlite::Row) -> rusqlite::Result<Vec<u8>> {
    Ok(row.get::<_, Option<Vec<u8>>>(0)?.unwrap_or_default())
}

/// The title that Antigravity gave the conversation at `path`, which it
/// keeps in a database of the store. `None` when it gave none, or keeps
/// them in another way.
fn title(path: &Path) -> Option<String> {
    let store = path.parent()?.parent()?;
    let id = path.file_stem()?.to_str()?;
    let db = open(&store.join("conversation_summaries.db")).ok()?;
    let title: Option<String> = db
        .query_row(
            "SELECT title FROM conversation_summaries WHERE conversation_id = ?",
            [id],
            |row| row.get(0),
        )
        .ok()?;
    title.filter(|title| !title.trim().is_empty())
}

/// The line that says what the conversation at `path` is.
fn conversation(db: &Connection, path: &Path) -> anyhow::Result<Value> {
    let mut line = Map::from_iter([("type".to_string(), json!("conversation"))]);
    let ids = db
        .query_row(
            "SELECT cascade_id, trajectory_id, trajectory_type, source FROM trajectory_meta",
            [],
            |row| {
                Ok([
                    ("id", row.get::<_, Option<String>>(0)?.map(Value::from)),
                    (
                        "trajectory_id",
                        row.get::<_, Option<String>>(1)?.map(Value::from),
                    ),
                    (
                        "trajectory_type",
                        row.get::<_, Option<i64>>(2)?.map(Value::from),
                    ),
                    ("source", row.get::<_, Option<i64>>(3)?.map(Value::from)),
                ])
            },
        )
        .optional()?;
    for (name, value) in ids.into_iter().flatten() {
        line.insert(name.to_string(), value.unwrap_or(Value::Null));
    }
    if let Some(title) = title(path) {
        line.insert("title".to_string(), title.into());
    }
    let metadata = db
        .query_row(
            "SELECT data FROM trajectory_metadata_blob WHERE id = 'main'",
            [],
            blob,
        )
        .optional()?;
    if let Some(metadata) = metadata {
        let metadata = decode(&metadata, schema::CONVERSATION)?;
        line.insert("metadata".to_string(), metadata);
    }
    Ok(Value::Object(line))
}

/// The directory that the conversation of `line` ran in: the folder of its
/// first workspace, otherwise the root of the repository of that
/// workspace, otherwise the first folder that it names.
fn directory_of(line: &Value) -> Option<PathBuf> {
    let uri = |pointer: &str| line.pointer(pointer).and_then(Value::as_str);
    [
        "/metadata/workspaces/0/workspace_folder_absolute_uri",
        "/metadata/workspaces/0/git_root_absolute_uri",
        "/metadata/workspace_uris/0",
    ]
    .into_iter()
    .filter_map(uri)
    .find_map(path_of)
}

/// The path that a `file` URI names. `None` for any other URI, such as
/// that of a folder on another computer.
fn path_of(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    // A host is not written for a file of this computer.
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::new();
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digits = [rest.next()?, rest.next()?];
        let digits = std::str::from_utf8(&digits).ok()?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
    }
    let path = String::from_utf8(bytes).ok()?;
    // A path of Windows has its drive after the first slash: `/c:/Users`.
    let has_drive =
        matches!(path.as_bytes(), [b'/', drive, b':', ..] if drive.is_ascii_alphabetic());
    let path = match path.strip_prefix('/') {
        Some(from_drive) if has_drive => from_drive,
        _ => &path,
    };
    Some(PathBuf::from(path))
}

/// The prompt of a step that is one: what the user wrote, as Antigravity
/// has it whole or in its parts.
fn prompt(step: &Value) -> &str {
    let text = |pointer: &str| {
        let text = step.pointer(pointer).and_then(Value::as_str);
        text.filter(|text| !text.trim().is_empty())
    };
    text("/user_input/user_response")
        .or_else(|| text("/user_input/query"))
        .or_else(|| text("/user_input/items/0/text"))
        .unwrap_or_default()
}

/// The steps of one conversation, each a record, and then the calls of
/// the model whose steps were all sent.
struct Steps {
    path: PathBuf,
    id: String,
    modified: SystemTime,
    now: SystemTime,
}

/// The statuses of a step that Antigravity changes no more: done, invalid,
/// cleared, canceled, failed, and interrupted.
const FINISHED: [i64; 6] = [3, 4, 5, 6, 7, 12];

impl Records for Steps {
    fn after(&self, cursor: Option<&str>) -> anyhow::Result<Batch> {
        let (mut next_step, mut next_generation) = sent(cursor)?;
        let mut db = open(&self.path)?;
        // One view of the database, though Antigravity may write to it.
        let db = db.transaction()?;
        let age = self.now.duration_since(self.modified).unwrap_or_default();
        let is_given_up = age > GIVEN_UP;
        let mut batch = Batch::default();
        // What says most of the conversation, such as its title, comes to
        // be known later, so the conversation goes with each push.
        let start = |records: &[Record]| -> anyhow::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if records.is_empty() {
                let mut line = conversation(&db, &self.path)?;
                if let Some(line) = line.as_object_mut()
                    && line.get("id").is_none_or(Value::is_null)
                {
                    line.insert("id".to_string(), self.id.clone().into());
                }
                add_line(&mut bytes, &line);
            }
            Ok(bytes)
        };

        let mut steps = db.prepare(
            "SELECT idx, step_type, status, step_payload FROM steps WHERE idx >= ? ORDER BY idx",
        )?;
        let mut rows = steps.query([next_step])?;
        while let Some(row) = rows.next()? {
            let (idx, step_type, status): (i64, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
            if !FINISHED.contains(&status) && !is_given_up {
                batch.is_waiting = true;
                break;
            }
            let payload: Option<Vec<u8>> = row.get(3)?;
            let step = decode(&payload.unwrap_or_default(), schema::STEP)
                .with_context(|| format!("reading step {idx} of {}", self.path.display()))?;
            let mut line = Map::from_iter([
                ("type".to_string(), json!("step")),
                ("idx".to_string(), idx.into()),
                ("step_type".to_string(), step_type.into()),
                ("status".to_string(), status.into()),
            ]);
            if let Value::Object(step) = step {
                line.extend(step);
            }
            let mut bytes = start(&batch.records)?;
            add_line(&mut bytes, &Value::Object(line));
            next_step = idx + 1;
            batch.records.push(Record {
                bytes,
                cursor: format!("{next_step}:{next_generation}"),
            });
        }

        let mut generations =
            db.prepare("SELECT idx, data FROM gen_metadata WHERE idx >= ? ORDER BY idx")?;
        let mut rows = generations.query([next_generation])?;
        while let Some(row) = rows.next()? {
            let idx: i64 = row.get(0)?;
            let data: Option<Vec<u8>> = row.get(1)?;
            let generation = decode(&data.unwrap_or_default(), schema::GENERATION)
                .with_context(|| format!("reading call {idx} of {}", self.path.display()))?;
            let steps = generation.get("step_indices").and_then(Value::as_array);
            let mut steps = steps.into_iter().flatten().filter_map(Value::as_i64);
            // A call is sent after its steps, since it can change until
            // they are finished.
            if steps.any(|step| step >= next_step) && !is_given_up {
                batch.is_waiting = true;
                break;
            }
            let mut line = Map::from_iter([
                ("type".to_string(), json!("generation")),
                ("idx".to_string(), idx.into()),
            ]);
            if let Value::Object(generation) = generation {
                line.extend(generation);
            }
            let mut bytes = start(&batch.records)?;
            add_line(&mut bytes, &Value::Object(line));
            next_generation = idx + 1;
            batch.records.push(Record {
                bytes,
                cursor: format!("{next_step}:{next_generation}"),
            });
        }
        Ok(batch)
    }
}

/// What a cursor says was sent: the number of the next step, and of the
/// next call of the model.
fn sent(cursor: Option<&str>) -> anyhow::Result<(i64, i64)> {
    let Some(cursor) = cursor else {
        return Ok((0, 0));
    };
    let numbers = cursor.split_once(':').and_then(|(step, generation)| {
        Some((step.parse::<i64>().ok()?, generation.parse::<i64>().ok()?))
    });
    numbers.with_context(|| format!("'{cursor}' does not say what was sent"))
}

fn add_line(bytes: &mut Vec<u8>, line: &Value) {
    // A line break in a string is written as an escape.
    bytes.extend(line.to_string().bytes());
    bytes.push(b'\n');
}

/// What is read of the messages of Antigravity. The numbers and the names
/// are those of the descriptors that `agy` 1.6.2 carries, where the
/// messages are `gemini_coder.Step` and those of `exa.cortex_pb` and
/// `exa.codeium_common_pb` that it holds.
mod schema {
    use super::Field;
    use super::Kind::{Flag, Message, Number, Text, Time};

    const fn one(number: u32, name: &'static str, kind: super::Kind) -> Field {
        Field {
            number,
            name,
            kind,
            is_repeated: false,
        }
    }

    const fn many(number: u32, name: &'static str, kind: super::Kind) -> Field {
        Field {
            number,
            name,
            kind,
            is_repeated: true,
        }
    }

    /// `ChatToolCall`
    const TOOL_CALL: &[Field] = &[
        one(1, "id", Text),
        one(2, "name", Text),
        one(3, "arguments_json", Text),
        one(4, "invalid_json_str", Text),
        one(5, "invalid_json_err", Text),
    ];

    /// `CortexStepMetadata`
    const METADATA: &[Field] = &[
        one(1, "created_at", Time),
        one(3, "source", Number),
        one(4, "tool_call", Message(TOOL_CALL)),
        one(7, "finished_generating_at", Time),
        one(8, "completed_at", Time),
        one(12, "execution_id", Text),
        one(30, "tool_summary", Text),
        one(32, "started_at", Time),
    ];

    /// `CortexErrorDetails`
    const ERROR: &[Field] = &[
        one(1, "user_error_message", Text),
        one(2, "short_error", Text),
        one(3, "full_error", Text),
        one(7, "error_code", Number),
        one(9, "model_error_message", Text),
    ];

    /// `CortexStepUserInput`, whose items are each a `TextOrScopeItem`
    const USER_INPUT: &[Field] = &[
        one(1, "query", Text),
        one(2, "user_response", Text),
        many(3, "items", Message(&[one(1, "text", Text)])),
        one(6, "is_queued_message", Flag),
    ];

    /// `CortexStepPlannerResponse`
    const PLANNER_RESPONSE: &[Field] = &[
        one(1, "response", Text),
        one(3, "thinking", Text),
        one(6, "message_id", Text),
        many(7, "tool_calls", Message(TOOL_CALL)),
        one(8, "modified_response", Text),
        one(12, "stop_reason", Number),
    ];

    /// `CortexStepGeneric`, with its `GenericStepResult` and the
    /// `StepRenderInfo` of that
    const GENERIC: &[Field] = &[one(
        2,
        "result",
        Message(&[
            one(1, "result", Text),
            one(
                3,
                "step_render_info",
                Message(&[one(1, "title", Text), one(2, "markdown", Text)]),
            ),
            one(7, "full_output_uri", Text),
        ]),
    )];

    /// `RunCommandOutput`
    const OUTPUT: &[Field] = &[one(1, "full", Text), one(2, "truncated", Text)];

    /// `CortexStepRunCommand`
    const RUN_COMMAND: &[Field] = &[
        one(2, "cwd", Text),
        one(4, "stdout", Text),
        one(5, "stderr", Text),
        one(6, "exit_code", Number),
        one(14, "user_rejected", Flag),
        one(21, "combined_output", Message(OUTPUT)),
        one(23, "command_line", Text),
        one(37, "timed_out", Flag),
    ];

    /// `CortexStepViewFile`
    const VIEW_FILE: &[Field] = &[
        one(1, "absolute_path_uri", Text),
        one(2, "start_line", Number),
        one(3, "end_line", Number),
        one(4, "content", Text),
    ];

    /// `CortexStepGrepSearch`
    const GREP_SEARCH: &[Field] = &[
        one(1, "query", Text),
        one(3, "raw_output", Text),
        one(5, "grep_error", Text),
        one(11, "search_path_uri", Text),
    ];

    /// `CortexStepListDirectory`
    const LIST_DIRECTORY: &[Field] = &[
        one(1, "directory_path_uri", Text),
        many(2, "children", Text),
        one(4, "dir_not_found", Flag),
    ];

    /// `CortexStepFind`
    const FIND: &[Field] = &[
        one(1, "pattern", Text),
        one(8, "find_error", Text),
        one(10, "search_directory", Text),
        one(11, "raw_output", Text),
    ];

    /// `CortexStepCommandStatus`
    const COMMAND_STATUS: &[Field] = &[
        one(1, "command_id", Text),
        one(3, "stdout", Text),
        one(4, "stderr", Text),
        one(5, "exit_code", Number),
        one(9, "combined", Text),
    ];

    /// `CortexStepSearchWeb`
    const SEARCH_WEB: &[Field] = &[one(1, "query", Text), one(5, "summary", Text)];

    /// `CortexStepMcpTool`
    const MCP_TOOL: &[Field] = &[
        one(1, "server_name", Text),
        one(3, "result_string", Text),
        one(7, "user_rejected", Flag),
        one(8, "result_uri", Text),
    ];

    /// `CortexStepCheckpoint`
    const CHECKPOINT: &[Field] = &[
        one(4, "user_intent", Text),
        one(5, "session_summary", Text),
        one(10, "conversation_title", Text),
    ];

    /// `gemini_coder.Step`, with the kinds of step that are read
    pub const STEP: &[Field] = &[
        one(5, "metadata", Message(METADATA)),
        one(13, "grep_search", Message(GREP_SEARCH)),
        one(14, "view_file", Message(VIEW_FILE)),
        one(15, "list_directory", Message(LIST_DIRECTORY)),
        one(19, "user_input", Message(USER_INPUT)),
        one(20, "planner_response", Message(PLANNER_RESPONSE)),
        one(
            24,
            "error_message",
            Message(&[one(3, "error", Message(ERROR))]),
        ),
        one(28, "run_command", Message(RUN_COMMAND)),
        one(30, "checkpoint", Message(CHECKPOINT)),
        one(31, "error", Message(ERROR)),
        one(34, "find", Message(FIND)),
        one(37, "command_status", Message(COMMAND_STATUS)),
        one(42, "search_web", Message(SEARCH_WEB)),
        one(47, "mcp_tool", Message(MCP_TOOL)),
        one(
            103,
            "ephemeral_message",
            Message(&[one(1, "content", Text)]),
        ),
        one(
            114,
            "system_message",
            Message(&[one(1, "message", Text), one(3, "event_type", Text)]),
        ),
        one(140, "generic", Message(GENERIC)),
    ];

    /// `ModelUsageStats`
    const USAGE: &[Field] = &[
        one(2, "input_tokens", Number),
        one(3, "output_tokens", Number),
        one(4, "cache_write_tokens", Number),
        one(5, "cache_read_tokens", Number),
        one(9, "thinking_output_tokens", Number),
        one(10, "response_output_tokens", Number),
    ];

    /// `ChatModelMetadata`, with its `ChatStartMetadata`
    const CHAT_MODEL: &[Field] = &[
        one(4, "usage", Message(USAGE)),
        one(
            9,
            "chat_start_metadata",
            Message(&[one(4, "created_at", Time)]),
        ),
        one(19, "response_model", Text),
        many(
            20,
            "custom_metadata",
            Message(&[one(1, "key", Text), one(2, "value", Text)]),
        ),
        one(21, "model_display_name", Text),
    ];

    /// `CortexStepGeneratorMetadata`, which is one call of the model
    pub const GENERATION: &[Field] = &[
        one(1, "chat_model", Message(CHAT_MODEL)),
        many(2, "step_indices", Number),
        one(4, "execution_id", Text),
        one(5, "error", Text),
    ];

    /// `CortexTrajectoryMetadata`, with each `CortexWorkspaceMetadata`
    pub const CONVERSATION: &[Field] = &[
        many(
            1,
            "workspaces",
            Message(&[
                one(1, "workspace_folder_absolute_uri", Text),
                one(2, "git_root_absolute_uri", Text),
                one(4, "branch_name", Text),
            ]),
        ),
        one(2, "created_at", Time),
        one(5, "parent_conversation_id", Text),
        one(6, "root_conversation_id", Text),
        many(7, "workspace_uris", Text),
    ];
}

/// A field of a message that is read, under the name it has in JSON.
struct Field {
    number: u32,
    name: &'static str,
    kind: Kind,
    is_repeated: bool,
}

/// What a field holds.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    /// An integer or the number of a value of an enumeration.
    Number,
    Flag,
    /// A `google.protobuf.Timestamp`, which is written as text in UTC.
    Time,
    Message(&'static [Field]),
}

/// A value of a field as it is encoded.
enum Encoded<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    /// A value of a fixed size, which no field that is read has.
    Fixed,
}

/// The message in `bytes` as JSON, with the fields of `fields` and no
/// others. A field that is not encoded as its kind is left out: a later
/// version of Antigravity then means something else by it.
fn decode(bytes: &[u8], fields: &[Field]) -> anyhow::Result<Value> {
    let mut message = Map::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let key = varint(&mut rest)?;
        let number = u32::try_from(key >> 3).context("a field number is too large")?;
        let encoded = match key & 7 {
            0 => Encoded::Number(varint(&mut rest)?),
            1 => take(&mut rest, 8).map(|_| Encoded::Fixed)?,
            2 => {
                let length = usize::try_from(varint(&mut rest)?).context("a field is too long")?;
                Encoded::Bytes(take(&mut rest, length)?)
            }
            5 => take(&mut rest, 4).map(|_| Encoded::Fixed)?,
            other => bail!("wire type {other} is not one of Protocol Buffers"),
        };
        let Some(field) = fields.iter().find(|field| field.number == number) else {
            continue;
        };
        let values = match (field.kind, encoded) {
            (Kind::Text, Encoded::Bytes(text)) => vec![String::from_utf8_lossy(text).into()],
            // A negative number is encoded as one of 64 bits.
            (Kind::Number, Encoded::Number(n)) => vec![(n as i64).into()],
            // Numbers that repeat are written together.
            (Kind::Number, Encoded::Bytes(mut packed)) if field.is_repeated => {
                let mut numbers = Vec::new();
                while !packed.is_empty() {
                    numbers.push((varint(&mut packed)? as i64).into());
                }
                numbers
            }
            (Kind::Flag, Encoded::Number(n)) => vec![(n != 0).into()],
            (Kind::Time, Encoded::Bytes(time)) => vec![time_of(time)?],
            (Kind::Message(fields), Encoded::Bytes(inner)) => vec![decode(inner, fields)?],
            _ => continue,
        };
        if !field.is_repeated {
            if let Some(value) = values.into_iter().next_back() {
                message.insert(field.name.to_string(), value);
            }
            continue;
        }
        let list = message
            .entry(field.name)
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(list) = list {
            list.extend(values);
        }
    }
    Ok(Value::Object(message))
}

/// A `google.protobuf.Timestamp` as text, such as
/// `2026-12-15T11:04:05.000Z`. Null when it is no time that can be written.
fn time_of(bytes: &[u8]) -> anyhow::Result<Value> {
    let (mut seconds, mut nanos) = (0, 0);
    let mut rest = bytes;
    while !rest.is_empty() {
        let key = varint(&mut rest)?;
        match (key >> 3, key & 7) {
            (1, 0) => seconds = varint(&mut rest)? as i64,
            (2, 0) => nanos = varint(&mut rest)?,
            _ => bail!("a time has a field that is not of one"),
        }
    }
    let time = u32::try_from(nanos)
        .ok()
        .and_then(|nanos| DateTime::from_timestamp(seconds, nanos));
    Ok(time.map_or(Value::Null, |time| {
        time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .into()
    }))
}

fn varint(rest: &mut &[u8]) -> anyhow::Result<u64> {
    let mut number = 0;
    for shift in (0..64).step_by(7) {
        let byte = *take(rest, 1)?.first().context("a number is cut off")?;
        number |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(number);
        }
    }
    bail!("a number is longer than 64 bits")
}

fn take<'a>(rest: &mut &'a [u8], length: usize) -> anyhow::Result<&'a [u8]> {
    let (taken, left) = rest
        .split_at_checked(length)
        .context("a message is cut off")?;
    *rest = left;
    Ok(taken)
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

    /// The tables as Antigravity makes them.
    const SCHEMA: &str = "
        CREATE TABLE trajectory_meta(trajectory_id TEXT, cascade_id TEXT,
                                     trajectory_type INTEGER, source INTEGER);
        CREATE TABLE steps(idx INTEGER, step_type INTEGER, status INTEGER,
                           has_subtrajectory INTEGER, metadata BLOB, error_details BLOB,
                           permissions BLOB, task_details BLOB, render_info BLOB,
                           step_payload BLOB, step_format INTEGER);
        CREATE TABLE gen_metadata(idx INTEGER, data BLOB, size INTEGER);
        CREATE TABLE trajectory_metadata_blob(id TEXT, data BLOB);
    ";

    fn number(field: u32, value: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        for mut n in [u64::from(field) << 3, value] {
            while n >= 0x80 {
                bytes.push((n & 0x7f) as u8 | 0x80);
                n >>= 7;
            }
            bytes.push(n as u8);
        }
        bytes
    }

    fn bytes(field: u32, value: &[u8]) -> Vec<u8> {
        let mut bytes = number(field, value.len() as u64);
        // The key of a field that has a length ends in 2.
        bytes[0] |= 2;
        bytes.extend(value);
        bytes
    }

    fn text(field: u32, value: &str) -> Vec<u8> {
        bytes(field, value.as_bytes())
    }

    /// The metadata of a step that was created at `seconds`.
    fn created(seconds: u64) -> Vec<u8> {
        bytes(5, &bytes(1, &number(1, seconds)))
    }

    fn store(root: &Path, name: &str) -> Connection {
        let dir = root.join(name).join("conversations");
        fs::create_dir_all(&dir).unwrap();
        let db = Connection::open(dir.join(format!("{ID}.db"))).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute(
            "INSERT INTO trajectory_meta VALUES ('t-1', ?1, 4, 17)",
            [ID],
        )
        .unwrap();
        let workspace = text(1, "file:///home/ada/my%20app");
        let metadata = [bytes(1, &workspace), text(7, "file:///srv/other")].concat();
        db.execute(
            "INSERT INTO trajectory_metadata_blob VALUES ('main', ?1)",
            [metadata],
        )
        .unwrap();
        db
    }

    fn add_step(db: &Connection, idx: i64, step_type: i64, status: i64, payload: &[u8]) {
        db.execute(
            "INSERT INTO steps (idx, step_type, status, step_payload, step_format) \
             VALUES (?1, ?2, ?3, ?4, 0)",
            (idx, step_type, status, payload),
        )
        .unwrap();
    }

    fn prompt_step(said: &str) -> Vec<u8> {
        [created(1_797_000_000), bytes(19, &text(2, said))].concat()
    }

    fn lines(record: &Record) -> Vec<Value> {
        let text = std::str::from_utf8(&record.bytes).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn cursors(batch: &Batch) -> Vec<&str> {
        batch.records.iter().map(|r| r.cursor.as_str()).collect()
    }

    #[test]
    fn a_message_is_read_by_the_numbers_of_its_fields() {
        let call = [
            text(1, "call-1"),
            text(2, "run_command"),
            text(3, "{\"CommandLine\":\"ls\"}"),
        ]
        .concat();
        let response = [
            text(1, "Done"),
            text(3, "Let me look"),
            // A signature, which is not read
            bytes(14, &[0xff, 0xfe]),
            bytes(7, &call),
            bytes(7, &text(2, "view_file")),
            number(12, 10),
        ]
        .concat();
        let time = [number(1, 1_797_000_000), number(2, 5_000_000)].concat();
        let metadata = [bytes(1, &time), bytes(4, &call)].concat();
        let exit_code = number(6, (-1_i64) as u64);
        let step = [
            number(1, 15),
            bytes(5, &metadata),
            bytes(20, &response),
            bytes(28, &exit_code),
            // A fixed number, and a field with no name here
            [0x09, 1, 2, 3, 4, 5, 6, 7, 8].to_vec(),
            text(9999, "later"),
        ]
        .concat();
        let call = json!({"id": "call-1", "name": "run_command",
                          "arguments_json": "{\"CommandLine\":\"ls\"}"});
        assert_eq!(
            decode(&step, schema::STEP).unwrap(),
            json!({
                "metadata": {"created_at": "2026-12-11T14:40:00.005Z", "tool_call": call},
                "planner_response": {
                    "response": "Done",
                    "thinking": "Let me look",
                    "tool_calls": [call, {"name": "view_file"}],
                    "stop_reason": 10,
                },
                "run_command": {"exit_code": -1},
            })
        );

        // Numbers that repeat are written together, or each apart
        let packed = [bytes(2, &[3, 4]), number(2, 5)].concat();
        assert_eq!(
            decode(&packed, schema::GENERATION).unwrap(),
            json!({"step_indices": [3, 4, 5]})
        );
        // A field that is encoded as something else is left out
        let other = [number(19, 7), text(4, "x")].concat();
        assert_eq!(decode(&other, schema::STEP).unwrap(), json!({}));
        let cut_off = &step[..step.len() - 3];
        assert!(decode(cut_off, schema::STEP).is_err());
    }

    #[test]
    fn a_conversation_is_found_in_each_store_and_once() {
        let root = tempfile::tempdir().unwrap();
        assert!(!Antigravity.is_present(root.path()));
        assert_eq!(Antigravity.sessions(root.path()).unwrap(), []);
        let db = store(root.path(), "antigravity-cli");
        add_step(&db, 0, USER_INPUT, 3, &prompt_step("\nFix it\nnow"));
        let response = [created(1_797_000_001), bytes(20, &text(1, "Done"))].concat();
        add_step(&db, 1, PLANNER_RESPONSE, 3, &response);
        let call = bytes(4, &text(2, "run_command"));
        add_step(&db, 2, 132, 3, &bytes(5, &call));
        add_step(&db, 3, 90, 3, &[]);
        let model = [text(19, "gemini-pro-default"), text(21, "Gemini 3.1 Pro")].concat();
        db.execute(
            "INSERT INTO gen_metadata VALUES (0, ?1, 0)",
            [bytes(1, &model)],
        )
        .unwrap();
        // What is not a database of a conversation
        let conversations = root.path().join("antigravity-cli/conversations");
        fs::write(conversations.join(format!("{ID}.pb")), "x").unwrap();
        fs::write(conversations.join(format!("{ID}.db-shm")), "x").unwrap();

        assert!(Antigravity.is_present(root.path()));
        let mut sessions = Antigravity.sessions(root.path()).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = sessions.remove(0);
        assert_eq!((session.id.as_str(), session.native_id.as_str()), (ID, ID));
        assert_eq!(session.project, "-home-ada-my-app");
        let directory = Antigravity.directory(&session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my app")));
        let summary = Antigravity.summary(&session).unwrap();
        let expected = Summary {
            title: Some("Fix it".to_string()),
            model: Some("Gemini 3.1 Pro".to_string()),
            messages: 3,
            is_empty: false,
        };
        assert_eq!(summary, expected);

        // A store alone is a root too, and a title is kept beside it
        let alone = root.path().join("antigravity-cli");
        assert_eq!(Antigravity.sessions(&alone).unwrap(), [session]);
        let titles = Connection::open(alone.join("conversation_summaries.db")).unwrap();
        titles
            .execute_batch(&format!(
                "CREATE TABLE conversation_summaries (conversation_id TEXT, title TEXT);
                 INSERT INTO conversation_summaries VALUES ('{ID}', 'Fixing it');"
            ))
            .unwrap();
        let session = Antigravity.sessions(&alone).unwrap().remove(0);
        let title = Antigravity.summary(&session).unwrap().title;
        assert_eq!(title, Some("Fixing it".to_string()));

        // The same conversation in another store, which is written later
        let later = store(root.path(), "antigravity");
        add_step(&later, 0, USER_INPUT, 3, &prompt_step("Other"));
        let path = root
            .path()
            .join(format!("antigravity/conversations/{ID}.db"));
        let time = session.modified + Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let sessions = Antigravity.sessions(root.path()).unwrap();
        let paths: Vec<_> = sessions.iter().map(|s| s.path.clone()).collect();
        assert_eq!(paths, [path]);
    }

    #[test]
    fn the_directory_is_the_path_of_a_uri_of_a_file() {
        let path = |uri| path_of(uri).map(|path| path.display().to_string());
        assert_eq!(path("file:///home/ada/app"), Some("/home/ada/app".into()));
        assert_eq!(path("file:///c%3A/Users/ada"), Some("c:/Users/ada".into()));
        assert_eq!(path("file:///D:/a%20b"), Some("D:/a b".into()));
        for other in [
            "vscode-remote://ssh-remote%2Bbox/srv",
            "file://box/srv",
            "file:///a%2",
        ] {
            assert_eq!(path(other), None, "{other}");
        }
    }

    #[test]
    fn a_step_is_collected_once_when_it_is_finished() {
        let root = tempfile::tempdir().unwrap();
        let db = store(root.path(), "antigravity");
        add_step(&db, 0, USER_INPUT, 3, &prompt_step("Fix it"));
        // The response is being written
        add_step(&db, 1, PLANNER_RESPONSE, 8, &bytes(20, &text(1, "Do")));
        let usage = [number(2, 10), number(3, 4), number(5, 100)].concat();
        let generation = [bytes(1, &bytes(4, &usage)), bytes(2, &[1])].concat();
        db.execute("INSERT INTO gen_metadata VALUES (0, ?1, 0)", [generation])
            .unwrap();
        let session = Antigravity.sessions(root.path()).unwrap().remove(0);
        let at = |seconds| Steps {
            path: session.path.clone(),
            id: session.native_id.clone(),
            modified: UNIX_EPOCH,
            now: UNIX_EPOCH + Duration::from_secs(seconds),
        };

        let batch = at(1).after(None).unwrap();
        assert_eq!(cursors(&batch), ["1:0"]);
        assert!(batch.is_waiting);
        let first = lines(batch.records.first().unwrap());
        let [conversation, step] = first.as_slice() else {
            panic!("{first:?}");
        };
        assert_eq!(
            *conversation,
            json!({"type": "conversation", "id": ID, "trajectory_id": "t-1",
                   "trajectory_type": 4, "source": 17,
                   "metadata": {
                       "workspaces": [{"workspace_folder_absolute_uri":
                                       "file:///home/ada/my%20app"}],
                       "workspace_uris": ["file:///srv/other"]}})
        );
        assert_eq!(
            *step,
            json!({"type": "step", "idx": 0, "step_type": 14, "status": 3,
                   "metadata": {"created_at": "2026-12-11T14:40:00.000Z"},
                   "user_input": {"user_response": "Fix it"}})
        );
        let nothing_yet = Batch {
            records: Vec::new(),
            is_waiting: true,
        };
        assert_eq!(at(1).after(Some("1:0")).unwrap(), nothing_yet);

        // The response is finished, and so the call that made it is sent
        db.execute(
            "UPDATE steps SET status = 3, step_payload = ?1 WHERE idx = 1",
            [bytes(20, &text(1, "Done"))],
        )
        .unwrap();
        let batch = at(1).after(Some("1:0")).unwrap();
        assert_eq!(cursors(&batch), ["2:0", "2:1"]);
        assert!(!batch.is_waiting);
        let records: Vec<_> = batch.records.iter().map(lines).collect();
        let [response, generation] = records.as_slice() else {
            panic!("{records:?}");
        };
        // The conversation goes with each push
        assert_eq!(response.len(), 2);
        assert_eq!(response[1]["planner_response"], json!({"response": "Done"}));
        assert_eq!(
            *generation,
            [json!({"type": "generation", "idx": 0, "step_indices": [1],
                    "chat_model": {"usage": {"input_tokens": 10, "output_tokens": 4,
                                             "cache_read_tokens": 100}}})]
        );
        assert_eq!(at(1).after(Some("2:1")).unwrap(), Batch::default());

        // A step that is never finished is sent as it is, in the end
        add_step(&db, 2, 132, 2, &[]);
        assert_eq!(at(1).after(Some("2:1")).unwrap(), nothing_yet);
        let late = 1 + GIVEN_UP.as_secs();
        assert_eq!(cursors(&at(late).after(Some("2:1")).unwrap()), ["3:1"]);
        assert!(at(1).after(Some("x")).is_err());
    }
}
