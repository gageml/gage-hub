//! The collector of Cursor CLI sessions, each a SQLite database at
//! `chats/<workspace>/<id>/store.db`. `<workspace>` is a hash of the
//! directory that the agent ran in, and `<id>` is the id of the session.
//!
//! Cursor does not publish the layout of the store. What is here is what
//! the programs that read it agree on. The table `meta` has one row, whose
//! value is JSON in hexadecimal: the id of the session, its name, when it
//! was created, and the id of the latest root. The table `blobs` holds
//! blobs by the SHA-256 of their bytes. A blob that starts with `{` is the
//! JSON of one message. A root is a Protocol Buffers message whose field 1
//! repeats the ids of the messages of the conversation, in order, and whose
//! field 9 is the directory as a `file:` URI.
//!
//! A blob never changes, and Cursor writes a new root as the conversation
//! grows. When it sums up a long conversation, the latest root no longer
//! names the messages that the summary stands for, and the roots before it
//! still do. So the messages are those of every root, in the order in which
//! the roots were written.
//!
//! A session is sent as lines of JSON: one for the session, then one for
//! each message, with the JSON that Cursor stored unchanged in `data`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Statement};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::wire::clean;

use super::{
    Batch, Collector, Content, Record, Records, Session, Summary, entries, in_home, project_of,
    title_of,
};

/// The directory of the sessions in the root.
const CHATS: &str = "chats";

/// The database of one session.
const STORE: &str = "store.db";

/// What SQLite keeps beside a database that is being written.
const LOG: &str = "store.db-wal";

/// The name that Cursor gives a session until it has one.
const NO_NAME: &str = "New Agent";

/// What of `meta` is sent. It also holds a key, which is not.
const SENT: [&str; 5] = ["agentId", "name", "mode", "createdAt", "lastUsedModel"];

/// The fields of a root: the ids of the messages, the directory as a URI,
/// and a time, which every root has.
const MESSAGES: u64 = 1;
const WORKSPACE: u64 = 9;
const TIME: u64 = 26;

/// How many bytes the id of a blob has.
const ID_BYTES: usize = 32;

/// How deep the blobs that a root names are followed.
const MAX_DEPTH: usize = 8;

#[derive(Debug)]
pub struct Cursor;

impl Collector for Cursor {
    fn session_type(&self) -> &'static str {
        "cursor"
    }

    fn content_format(&self) -> &'static str {
        "cursor-jsonl 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        in_home(".cursor")
    }

    /// The Cursor editor keeps its extensions in the root.
    fn watched(&self, root: &Path) -> PathBuf {
        root.join(CHATS)
    }

    /// The Cursor editor makes the root too, so only a session says that
    /// the agent ran.
    fn is_present(&self, root: &Path) -> bool {
        fs::read_dir(root.join(CHATS)).is_ok_and(|mut chats| chats.next().is_some())
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let mut sessions = Vec::new();
        for workspace in entries(&root.join(CHATS))? {
            if !workspace.path().is_dir() {
                continue;
            }
            let hash = workspace.file_name().to_string_lossy().into_owned();
            for chat in entries(&workspace.path())? {
                let path = chat.path().join(STORE);
                let Some((size, modified)) = written(&path)? else {
                    continue;
                };
                let native_id = chat.file_name().to_string_lossy().into_owned();
                // The name of the workspace says nothing of the directory.
                let directory = directory(&path, modified).ok().flatten();
                sessions.push(Session {
                    id: clean(&native_id),
                    native_id,
                    project: directory.map_or_else(|| hash.clone(), |d| project_of(&d)),
                    path,
                    size,
                    modified,
                });
            }
        }
        Ok(sessions)
    }

    fn directory(&self, session: &Session) -> anyhow::Result<Option<PathBuf>> {
        directory(&session.path, session.modified)
    }

    /// Cursor keeps the name itself. The context that it puts before a
    /// prompt is not counted.
    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut db = open(&session.path)?;
        let db = db.transaction()?;
        let mut summary = Summary {
            is_empty: true,
            ..Summary::default()
        };
        let Some(meta) = meta(&db)? else {
            return Ok(summary);
        };
        let name = text(&meta, "name").map(str::trim);
        let name = name.filter(|name| !name.is_empty() && *name != NO_NAME);
        let conversation = conversation(&db, text(&meta, "latestRootBlobId"))?;
        let mut blobs = db.prepare(BLOB)?;
        let mut prompt_title = None;
        for id in &conversation.messages {
            let Some(message) = message(&mut blobs, id)? else {
                continue;
            };
            let Ok(message) = serde_json::from_str::<Value>(&message) else {
                continue;
            };
            let content = message.get("content");
            match text(&message, "role") {
                Some("user") => {
                    let Some(prompt) = prompt(&message) else {
                        continue;
                    };
                    summary.messages += 1;
                    summary.is_empty = false;
                    if prompt_title.is_none() {
                        prompt_title = title_of(&prompt);
                    }
                }
                Some("assistant") if !blocks(content).is_empty() => {
                    summary.messages += 1;
                    summary.is_empty = false;
                    if summary.model.is_none() {
                        summary.model = model(content).map(String::from);
                    }
                }
                Some("tool") => summary.messages += 1,
                _ => {}
            }
        }
        summary.title = name.map(String::from).or(prompt_title);
        if summary.model.is_none() {
            summary.model = text(&meta, "lastUsedModel").map(String::from);
        }
        Ok(summary)
    }

    fn content(&self, session: &Session) -> Content {
        Content::Records(Box::new(Messages {
            path: session.path.clone(),
            session_id: session.native_id.clone(),
        }))
    }
}

fn open(path: &Path) -> anyhow::Result<Connection> {
    // Cursor can be running, and this never writes.
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(path, flags).with_context(|| format!("opening {}", path.display()))
}

/// The size of the store at `path` and when it was last written, with what
/// SQLite keeps beside it of a session that is running. `None` when there
/// is no store.
fn written(path: &Path) -> anyhow::Result<Option<(u64, SystemTime)>> {
    let of = |path: &Path| match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some((metadata.len(), metadata.modified()?))),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let Some((size, modified)) = of(path)? else {
        return Ok(None);
    };
    Ok(Some(match of(&path.with_file_name(LOG))? {
        Some((log_size, log_modified)) => (size + log_size, modified.max(log_modified)),
        None => (size, modified),
    }))
}

/// The directory of each store, with when the store was last written as it
/// was read. The sources are looked through every few seconds, and to tell
/// the directory is to read the roots. A directory never changes.
type Directories = HashMap<PathBuf, (SystemTime, Option<PathBuf>)>;

/// How long after its last write a store is taken as it is.
const SETTLED: Duration = Duration::from_secs(2);

static DIRECTORIES: LazyLock<Mutex<Directories>> = LazyLock::new(Mutex::default);

/// The directory that the agent ran the session of the store at `path` in,
/// or `None` while no root says it.
fn directory(path: &Path, modified: SystemTime) -> anyhow::Result<Option<PathBuf>> {
    let known = DIRECTORIES
        .lock()
        .expect("no holder panics")
        .get(path)
        .cloned();
    match known {
        Some((_, Some(directory))) => return Ok(Some(directory)),
        Some((read, None)) if read == modified => return Ok(None),
        _ => {}
    }
    let mut db = open(path)?;
    let db = db.transaction()?;
    let directory = match meta(&db)? {
        Some(meta) => {
            let conversation = conversation(&db, text(&meta, "latestRootBlobId"))?;
            conversation.workspace.as_deref().and_then(path_of)
        }
        None => None,
    };
    // A write right after this one can have the same time, so that there is no
    // directory yet is kept only once the store has been left alone.
    let is_settled = modified.elapsed().is_ok_and(|age| age > SETTLED);
    if directory.is_some() || is_settled {
        DIRECTORIES
            .lock()
            .expect("no holder panics")
            .insert(path.to_path_buf(), (modified, directory.clone()));
    }
    Ok(directory)
}

/// The path that a `file:` URI names.
fn path_of(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let [first, after @ ..] = rest {
        let encoded = (*first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match encoded {
            Some(byte) => {
                bytes.push(byte);
                rest = after.get(2..).unwrap_or_default();
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // The path of a drive of Windows has a `/` before the drive.
    let on_drive = path.strip_prefix('/').filter(|rest| {
        let mut chars = rest.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
    });
    match on_drive {
        Some(path) => Some(PathBuf::from(path)),
        None => path.starts_with('/').then(|| PathBuf::from(&path)),
    }
}

/// What `meta` says of the session. `None` for a store that has none yet.
fn meta(db: &Connection) -> anyhow::Result<Option<Value>> {
    let has_tables: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('meta', 'blobs')",
        [],
        |row| row.get(0),
    )?;
    if has_tables < 2 {
        return Ok(None);
    }
    let value = db
        .query_row("SELECT value FROM meta WHERE key = '0'", [], |row| {
            Ok(match row.get_ref(0)? {
                ValueRef::Text(text) => Some(text.to_vec()),
                _ => None,
            })
        })
        .optional()?;
    let Some(value) = value else {
        return Ok(None);
    };
    let bytes = value
        .and_then(|hex| unhex(&hex))
        .context("the meta of the store is not hexadecimal")?;
    let meta: Value = serde_json::from_slice(&bytes).context("reading the meta of the store")?;
    if !meta.is_object() {
        bail!("the meta of the store is not an object");
    }
    Ok(Some(meta))
}

fn unhex(hex: &[u8]) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let pairs = hex.chunks(2);
    pairs
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn blocks(content: Option<&Value>) -> &[Value] {
    content
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The model that a block of a response names.
fn model(content: Option<&Value>) -> Option<&str> {
    let mut names = blocks(content)
        .iter()
        .filter_map(|block| block.pointer("/providerOptions/cursor/modelName")?.as_str());
    names.next()
}

/// What the user wrote in a message of theirs. `None` for what Cursor put
/// there itself: the context before a prompt, which is all in tags, and a
/// summary of the messages before.
fn prompt(message: &Value) -> Option<String> {
    let is_summary = message.pointer("/providerOptions/cursor/isSummary");
    if is_summary.and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let content = message.get("content");
    let said = match content {
        Some(Value::String(said)) => said.clone(),
        content => blocks(content)
            .iter()
            .filter(|block| text(block, "type") == Some("text"))
            .filter_map(|block| text(block, "text"))
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    let query = said
        .split_once("<user_query>")
        .and_then(|(_, rest)| rest.split_once("</user_query>"));
    match query {
        Some((query, _)) => Some(query.trim().to_string()),
        None if said.trim_start().starts_with('<') || said.trim().is_empty() => None,
        None => Some(said),
    }
}

/// A field of a Protocol Buffers message, as far as a root is read.
enum Field<'a> {
    Number,
    Bytes(&'a [u8]),
}

/// The fields of the Protocol Buffers message that `bytes` is. `None` when
/// it is not one to its end.
fn fields(bytes: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut fields = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let key = varint(&mut rest)?;
        let field = key >> 3;
        match key & 7 {
            0 => {
                varint(&mut rest)?;
                fields.push((field, Field::Number));
            }
            1 => rest = rest.get(8..)?,
            2 => {
                let length = usize::try_from(varint(&mut rest)?).ok()?;
                fields.push((field, Field::Bytes(rest.get(..length)?)));
                rest = rest.get(length..)?;
            }
            5 => rest = rest.get(4..)?,
            _ => return None,
        }
    }
    Some(fields)
}

fn varint(rest: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, after) = rest.split_first()?;
        *rest = after;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// What the roots of a store say.
#[derive(Default)]
struct Conversation {
    /// The ids of the blobs that the roots name as messages, each once, in
    /// the order of the roots and of the messages in each.
    messages: Vec<String>,
    /// The directory, as the last root that names one has it.
    workspace: Option<String>,
}

/// One blob, by its id. The bytes are as stored, whichever type the column
/// has.
const BLOB: &str = "SELECT data FROM blobs WHERE id = ?";

/// Whether a blob is JSON, which starts with `{`.
const IS_JSON: &str = "hex(substr(data, 1, 1)) = '7B'";

/// Read the roots of the store, the one that `meta` names as the latest
/// among them.
fn conversation(db: &Connection, latest: Option<&str>) -> anyhow::Result<Conversation> {
    let json: HashSet<String> = db
        .prepare(&format!("SELECT id FROM blobs WHERE {IS_JSON}"))?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut conversation = Conversation::default();
    let mut seen = HashSet::new();
    let mut others = db.prepare(&format!(
        "SELECT id, data FROM blobs WHERE NOT {IS_JSON} ORDER BY rowid"
    ))?;
    let mut blobs = db.prepare(BLOB)?;
    let mut rows = others.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let bytes = match row.get_ref(1)? {
            ValueRef::Blob(bytes) | ValueRef::Text(bytes) => bytes,
            _ => continue,
        };
        let is_latest = latest.is_some_and(|latest| latest.eq_ignore_ascii_case(&id));
        let Some(fields) = fields(bytes) else {
            if is_latest {
                bail!("the latest root of the store is not one that this version reads");
            }
            continue;
        };
        let mut named = Vec::new();
        if is_latest {
            let mut walk = Walk {
                json: &json,
                blobs: &mut blobs,
                visited: HashSet::from([id.clone()]),
            };
            walk.add(&fields, 0, &mut named)?;
        } else {
            // Another blob is a root when it has what every root has, and
            // names only messages.
            let has_time = fields
                .iter()
                .any(|(field, value)| *field == TIME && matches!(value, Field::Number));
            named.extend(children(&fields));
            if !has_time || named.is_empty() || !named.iter().all(|id| json.contains(id)) {
                continue;
            }
        }
        for id in named {
            if seen.insert(id.clone()) {
                conversation.messages.push(id);
            }
        }
        let workspace = fields.iter().find_map(|(field, value)| match value {
            Field::Bytes(bytes) if *field == WORKSPACE => std::str::from_utf8(bytes).ok(),
            _ => None,
        });
        if let Some(workspace) = workspace {
            conversation.workspace = Some(workspace.to_string());
        }
    }
    Ok(conversation)
}

/// The ids that a root or a blob under it names in order.
fn children<'a>(fields: &'a [(u64, Field<'a>)]) -> impl Iterator<Item = String> + 'a {
    fields.iter().filter_map(|(field, value)| match value {
        Field::Bytes(id) if *field == MESSAGES && id.len() == ID_BYTES => Some(hex(id)),
        _ => None,
    })
}

/// Follows what the latest root names. A blob that it names may itself
/// name the messages.
struct Walk<'a, 'db> {
    json: &'a HashSet<String>,
    blobs: &'a mut Statement<'db>,
    visited: HashSet<String>,
}

impl Walk<'_, '_> {
    fn add(
        &mut self,
        node: &[(u64, Field<'_>)],
        depth: usize,
        named: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        for id in children(node) {
            if self.json.contains(&id) {
                named.push(id);
                continue;
            }
            if depth >= MAX_DEPTH || !self.visited.insert(id.clone()) {
                continue;
            }
            // A blob that the store does not have names nothing.
            let Some(bytes) = blob(self.blobs, &id)? else {
                continue;
            };
            if let Some(node) = fields(&bytes) {
                self.add(&node, depth + 1, named)?;
            }
        }
        Ok(())
    }
}

fn blob(blobs: &mut Statement, id: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let bytes = blobs
        .query_row([id], |row| {
            Ok(match row.get_ref(0)? {
                ValueRef::Blob(bytes) | ValueRef::Text(bytes) => Some(bytes.to_vec()),
                _ => None,
            })
        })
        .optional()?;
    Ok(bytes.flatten())
}

/// The JSON of the message that the blob `id` is. `None` for a blob that
/// is not a message: every message is an object with a role.
fn message(blobs: &mut Statement, id: &str) -> anyhow::Result<Option<String>> {
    let Some(bytes) = blob(blobs, id)? else {
        return Ok(None);
    };
    let Ok(json) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let is_message = serde_json::from_str::<Map<String, Value>>(&json)
        .is_ok_and(|message| message.get("role").is_some_and(Value::is_string));
    Ok(is_message.then_some(json))
}

/// The messages of one session, each a record.
struct Messages {
    path: PathBuf,
    session_id: String,
}

impl Records for Messages {
    fn after(&self, cursor: Option<&str>) -> anyhow::Result<Batch> {
        let mut db = open(&self.path)?;
        // One view of the database, though Cursor may write to it.
        let db = db.transaction()?;
        let Some(meta) = meta(&db)? else {
            return Ok(Batch::default());
        };
        let agent = text(&meta, "agentId");
        if !agent.is_some_and(|agent| agent.eq_ignore_ascii_case(&self.session_id)) {
            bail!(
                "the store at {} is not that of session {}",
                self.path.display(),
                self.session_id
            );
        }
        let conversation = conversation(&db, text(&meta, "latestRootBlobId"))?;
        // A message that the server has and the store has no more is not
        // found, and every message is then sent. The server keeps the first
        // of a message that it is sent twice.
        let sent = cursor
            .and_then(|cursor| conversation.messages.iter().position(|id| id == cursor))
            .map_or(0, |last| last + 1);
        let mut blobs = db.prepare(BLOB)?;
        let mut records = Vec::new();
        for id in conversation.messages.iter().skip(sent) {
            let Some(message) = message(&mut blobs, id)? else {
                continue;
            };
            let data: &RawValue = serde_json::from_str(&message)?;
            let mut bytes = Vec::new();
            // What says most of the session, such as its name, comes to be
            // known later, so the session goes with each push.
            if records.is_empty() {
                add_line(&mut bytes, &session_line(&meta, &conversation));
            }
            let line = format!(
                r#"{{"type":"message","id":{},"data":{}}}"#,
                json!(id),
                data.get()
            );
            add_line(&mut bytes, &line);
            records.push(Record {
                bytes,
                cursor: id.clone(),
            });
        }
        Ok(Batch {
            records,
            is_waiting: false,
        })
    }
}

/// The line for the session: what `meta` says of it, and the directory.
fn session_line(meta: &Value, conversation: &Conversation) -> String {
    let sent = SENT
        .into_iter()
        .filter_map(|key| Some((key.to_string(), meta.get(key)?.clone())));
    let directory = conversation.workspace.as_deref().and_then(path_of);
    json!({
        "type": "session",
        "id": meta.get("agentId"),
        "directory": directory,
        "meta": Value::Object(sent.collect()),
    })
    .to_string()
}

/// JSON has a line break only between tokens, where a space means the same.
fn add_line(bytes: &mut Vec<u8>, line: &str) {
    bytes.extend(line.bytes().map(|b| match b {
        b'\n' | b'\r' => b' ',
        b => b,
    }));
    bytes.push(b'\n');
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const ID: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    const WORKSPACE_HASH: &str = "1fcd87990ff06081250de865a4bb5c27";

    /// A store as Cursor writes it. The id of a blob here is a count and
    /// not the hash of the blob, which nothing reads.
    struct Store {
        db: Connection,
        blobs: u8,
    }

    impl Store {
        fn new(root: &Path) -> Self {
            let dir = root.join(CHATS).join(WORKSPACE_HASH).join(ID);
            fs::create_dir_all(&dir).unwrap();
            let db = Connection::open(dir.join(STORE)).unwrap();
            db.execute_batch(
                "CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);",
            )
            .unwrap();
            Self { db, blobs: 0 }
        }

        fn add(&mut self, data: &[u8]) -> [u8; ID_BYTES] {
            self.blobs += 1;
            let id = [self.blobs; ID_BYTES];
            self.db
                .execute("INSERT INTO blobs VALUES (?1, ?2)", (hex(&id), data))
                .unwrap();
            id
        }

        fn message(&mut self, message: &Value) -> [u8; ID_BYTES] {
            self.add(message.to_string().as_bytes())
        }

        /// Add a root that names `messages`, and make it the latest.
        fn root(&mut self, messages: &[[u8; ID_BYTES]], workspace: &str) -> [u8; ID_BYTES] {
            let mut root = names(messages);
            root.extend(bytes_field(WORKSPACE, workspace.as_bytes()));
            root.extend(varint_of(TIME << 3));
            root.extend(varint_of(1_700_000_000_000));
            let id = self.add(&root);
            self.meta(&json!({
                "agentId": ID, "latestRootBlobId": hex(&id), "name": "New Agent",
                "mode": "default", "createdAt": 1_700_000_000_000_i64,
                "lastUsedModel": "last", "blobEncryptionKey": "never sent",
            }));
            id
        }

        fn meta(&self, meta: &Value) {
            self.db
                .execute(
                    "INSERT OR REPLACE INTO meta VALUES ('0', ?1)",
                    [hex(meta.to_string().as_bytes())],
                )
                .unwrap();
        }
    }

    fn varint_of(mut number: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        while number >= 0x80 {
            bytes.push(0x80 | u8::try_from(number & 0x7f).unwrap());
            number >>= 7;
        }
        bytes.push(u8::try_from(number).unwrap());
        bytes
    }

    fn bytes_field(field: u64, bytes: &[u8]) -> Vec<u8> {
        let mut encoded = varint_of(field << 3 | 2);
        encoded.extend(varint_of(bytes.len() as u64));
        encoded.extend(bytes);
        encoded
    }

    /// What names `messages` in a root.
    fn names(messages: &[[u8; ID_BYTES]]) -> Vec<u8> {
        let fields = messages.iter().map(|id| bytes_field(MESSAGES, id));
        fields.flatten().collect()
    }

    fn said(role: &str, text: &str) -> Value {
        json!({"role": role, "content": [{"type": "text", "text": text}]})
    }

    fn session(root: &Path) -> Session {
        let mut sessions = Cursor.sessions(root).unwrap();
        assert_eq!(sessions.len(), 1);
        sessions.remove(0)
    }

    fn after(session: &Session, cursor: Option<&str>) -> Batch {
        let Content::Records(records) = Cursor.content(session) else {
            panic!("a Cursor session is records");
        };
        records.after(cursor).unwrap()
    }

    fn lines(batch: &Batch) -> Vec<Value> {
        let bytes = batch.records.iter().flat_map(|record| record.bytes.clone());
        let text = String::from_utf8(bytes.collect()).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// What each message line says, in order.
    fn texts(batch: &Batch) -> Vec<String> {
        lines(batch)
            .iter()
            .filter(|line| line["type"] == "message")
            .map(|line| {
                line["data"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn a_session_is_found_with_its_directory_and_sent_in_the_order_of_its_root() {
        let root = tempfile::tempdir().unwrap();
        assert!(!Cursor.is_present(root.path()));
        assert_eq!(Cursor.sessions(root.path()).unwrap(), []);
        let mut store = Store::new(root.path());
        // A store with nothing in it yet
        let empty = session(root.path());
        assert_eq!(empty.project, WORKSPACE_HASH);
        assert_eq!(after(&empty, None), Batch::default());
        assert!(Cursor.summary(&empty).unwrap().is_empty);

        let system = store.message(&json!({"role": "system", "content": "You are an agent."}));
        let context =
            store.message(&json!({"role": "user", "content": "<user_info>\nOS\n</user_info>"}));
        let prompt = store.message(&said(
            "user",
            "<timestamp>Monday</timestamp>\n<user_query>\nFix the build\n</user_query>",
        ));
        // Blobs are in the store in another order than the root has them.
        let result = store.message(&json!({"role": "tool", "content": [
            {"type": "tool-result", "toolCallId": "c1", "toolName": "Shell", "result": "ok"}]}));
        let call = store.message(&json!({"id": "1", "role": "assistant", "content": [
            {"type": "reasoning", "text": "Hm", "signature": "c2ln",
             "providerOptions": {"cursor": {"modelName": "first"}}},
            {"type": "tool-call", "toolCallId": "c1", "toolName": "Shell",
             "args": {"command": "make"}}]}));
        let other = store.add(br#"{"not": "a message"}"#);
        store.root(
            &[system, context, prompt, call, other, result],
            "file:///home/ada/my%20app",
        );
        assert!(Cursor.is_present(root.path()));

        let session = session(root.path());
        assert_eq!((session.id.as_str(), session.native_id.as_str()), (ID, ID));
        assert_eq!(session.project, "-home-ada-my-app");
        let directory = Cursor.directory(&session).unwrap();
        assert_eq!(directory, Some(PathBuf::from("/home/ada/my app")));
        assert_eq!(
            Cursor.summary(&session).unwrap(),
            Summary {
                title: Some("Fix the build".to_string()),
                model: Some("first".to_string()),
                messages: 3,
                is_empty: false,
            }
        );

        let batch = after(&session, None);
        let cursors: Vec<_> = batch.records.iter().map(|r| r.cursor.clone()).collect();
        let ids = [system, context, prompt, call, result].map(|id| hex(&id));
        assert_eq!(cursors, ids);
        let sent = lines(&batch);
        assert_eq!(
            sent.first().unwrap(),
            &json!({"type": "session", "id": ID, "directory": "/home/ada/my app", "meta": {
                "agentId": ID, "name": "New Agent", "mode": "default",
                "createdAt": 1_700_000_000_000_i64, "lastUsedModel": "last"}})
        );
        let roles: Vec<_> = sent.iter().skip(1).map(|l| &l["data"]["role"]).collect();
        assert_eq!(roles, ["system", "user", "user", "assistant", "tool"]);
        assert_eq!(sent.get(4).unwrap()["id"], hex(&call));

        // Only what follows the last message that was sent, with the session
        assert_eq!(after(&session, Some(&hex(&result))), Batch::default());
        let rest = after(&session, Some(&hex(&prompt)));
        assert_eq!(rest.records.len(), 2);
        let types: Vec<_> = lines(&rest).iter().map(|l| l["type"].clone()).collect();
        assert_eq!(types, ["session", "message", "message"]);
    }

    #[test]
    fn the_messages_that_a_summary_took_out_of_the_latest_root_are_kept() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::new(root.path());
        let [system, first, answer] = [("system", "s"), ("user", "one"), ("assistant", "two")]
            .map(|(role, text)| store.message(&said(role, text)));
        store.root(&[system, first], "file:///home/ada");
        store.root(&[system, first, answer], "file:///home/ada");
        let session = session(root.path());
        assert_eq!(texts(&after(&session, None)), ["s", "one", "two"]);

        let summary = store.message(&json!({"role": "user", "content": [
            {"type": "text", "text": "So far"}],
            "providerOptions": {"cursor": {"isSummary": true}}}));
        let next = store.message(&said("user", "three"));
        // A blob that names messages and is no root, since it has no time
        store.add(&names(&[next]));
        store.root(&[system, summary, next], "file:///home/ada");
        assert_eq!(
            texts(&after(&session, None)),
            ["s", "one", "two", "So far", "three"]
        );
        assert_eq!(
            texts(&after(&session, Some(&hex(&answer)))),
            ["So far", "three"]
        );
        // The summary is not a prompt.
        let summary = Cursor.summary(&session).unwrap();
        assert_eq!(
            (summary.messages, summary.title.as_deref()),
            (3, Some("one"))
        );

        // A root can name a blob that names the messages.
        let last = store.message(&said("assistant", "four"));
        let node = store.add(&names(&[next, last]));
        // The root also names a blob that the store does not have.
        store.root(&[system, [0xee; ID_BYTES], node], "file:///home/ada");
        assert_eq!(texts(&after(&session, Some(&hex(&next)))), ["four"]);

        // The server has a message that the store has no more.
        assert_eq!(texts(&after(&session, Some("gone"))).len(), 6);
    }

    #[test]
    fn a_store_of_another_session_or_another_layout_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::new(root.path());
        let prompt = store.message(&said("user", "one"));
        let latest = store.root(&[prompt], "file:///home/ada");
        let session = session(root.path());
        let records = |session: &Session| {
            let Content::Records(records) = Cursor.content(session) else {
                panic!("a Cursor session is records");
            };
            records.after(None).map_err(|e| e.to_string())
        };
        assert_eq!(records(&session).unwrap().records.len(), 1);

        store.meta(&json!({"agentId": "another", "latestRootBlobId": hex(&latest)}));
        assert!(
            records(&session)
                .unwrap_err()
                .contains("is not that of session")
        );

        // Not a Protocol Buffers message to its end
        let odd = store.add(&[0x0a, 0x20, 0x01]);
        store.meta(&json!({"agentId": ID, "latestRootBlobId": hex(&odd)}));
        assert!(
            records(&session)
                .unwrap_err()
                .contains("not one that this version reads")
        );

        store
            .db
            .execute("UPDATE meta SET value = 'not hexadecimal'", [])
            .unwrap();
        assert!(records(&session).unwrap_err().contains("not hexadecimal"));
    }

    #[test]
    fn a_session_is_as_new_as_what_sqlite_keeps_beside_its_store() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path());
        let path = root.path().join(CHATS).join(WORKSPACE_HASH).join(ID);
        let before = session(root.path());
        let later = before.modified + Duration::from_secs(60);
        let log = path.join(LOG);
        fs::write(&log, "log").unwrap();
        fs::File::options()
            .write(true)
            .open(&log)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let after = session(root.path());
        assert_eq!(after.modified, later);
        assert_eq!(after.size, before.size + 3);
        drop(store);
    }

    #[test]
    fn a_uri_is_a_path() {
        let path = |uri| path_of(uri).map(|path| path.display().to_string());
        assert_eq!(
            path("file:///home/ada/a%20b%2"),
            Some("/home/ada/a b%2".into())
        );
        assert_eq!(path("file:///C:/Users/ada"), Some("C:/Users/ada".into()));
        assert_eq!(path("vscode-remote://host/home/ada"), None);
        assert_eq!(path("file://host"), None);
    }
}
