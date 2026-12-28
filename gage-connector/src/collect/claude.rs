//! The collector of Claude Code sessions, each a file at
//! `projects/<project>/<uuid>.jsonl`.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::bail;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::wire::is_uuid;

use super::{
    At, Collector, Content, Open, Session, SessionFile, Summary, each_line, project_of, root_of,
    session_file_at, session_files, title_of,
};

#[derive(Debug)]
pub struct Claude;

impl Collector for Claude {
    fn session_type(&self) -> &'static str {
        "claude"
    }

    fn content_format(&self) -> &'static str {
        "claude-jsonl 1"
    }

    fn default_root(&self) -> Option<PathBuf> {
        root_of("CLAUDE_CONFIG_DIR", ".claude")
    }

    fn watched(&self, root: &Path) -> PathBuf {
        root.join("projects")
    }

    fn sessions(&self, root: &Path) -> anyhow::Result<Vec<Session>> {
        let files = session_files(&root.join("projects"))?;
        Ok(files.into_iter().filter_map(session).collect())
    }

    fn session_at(&self, root: &Path, path: &Path) -> anyhow::Result<At<Session>> {
        Ok(session_file_at(&root.join("projects"), path)?.and_then(session))
    }

    fn content(&self, session: &Session) -> Content {
        Content::File(session.path.clone())
    }

    fn summary(&self, session: &Session) -> anyhow::Result<Summary> {
        let mut reading = Reading::default();
        each_line(&session.path, |line| reading.add(line))?;
        Ok(reading.summary())
    }

    fn model_name<'a>(&self, model: &'a str) -> &'a str {
        model.strip_prefix("claude-").unwrap_or(model)
    }

    /// Remove the file of the session and the directory beside it, which
    /// has what its subagents wrote.
    fn delete(&self, session: &Session) -> anyhow::Result<()> {
        fs::remove_file(&session.path)?;
        let sidecar = session.path.with_extension("");
        if sidecar.is_dir() {
            fs::remove_dir_all(sidecar)?;
        }
        Ok(())
    }

    fn move_to(&self, root: &Path, session: &Session, project: &Path) -> anyhow::Result<()> {
        let id = &session.native_id;
        let dest_dir = root.join("projects").join(project_of(project));
        if session.path.parent() == Some(dest_dir.as_path()) {
            bail!("session {id} is already in {}", project.display());
        }
        let dest = dest_dir.join(format!("{id}.jsonl"));
        if dest.exists() {
            bail!(
                "destination already holds a session with this id: {}",
                dest.display()
            );
        }
        Ok(move_session(&session.path, &dest_dir, project)?)
    }

    fn is_open(&self, root: &Path, session: &Session) -> anyhow::Result<Open> {
        is_open(root, &session.native_id, local_pid_domain().as_deref())
    }
}

fn session(file: SessionFile) -> Option<Session> {
    is_uuid(&file.stem).then(|| Session {
        id: file.stem.clone(),
        native_id: file.stem,
        project: file.project,
        path: file.path,
        size: file.size,
        modified: file.modified,
    })
}

/// Move the file of a session and the directory beside it into `dest_dir`,
/// with the `cwd` of each record set to `new_cwd`. The new file is whole
/// under another name before it is renamed into place and the old one is
/// removed, so a move that is cut off leaves the session as it was.
fn move_session(path: &Path, dest_dir: &Path, new_cwd: &Path) -> io::Result<()> {
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::other(format!("not a session file: {}", path.display())))?;
    fs::create_dir_all(dest_dir)?;
    let dest = dest_dir.join(file_name);
    let tmp = dest.with_extension("jsonl.tmp");
    if let Err(e) = rewrite_cwd(path, &tmp, new_cwd) {
        // The failure that is reported is the one that stopped the move
        match fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(removal) if removal.kind() == io::ErrorKind::NotFound => {}
            Err(removal) => eprintln!("warning: {} is left behind: {removal}", tmp.display()),
        }
        return Err(e);
    }
    fs::rename(&tmp, &dest)?;
    let sidecar = path.with_extension("");
    if sidecar.is_dir() {
        fs::rename(&sidecar, dest.with_extension(""))?;
    }
    fs::remove_file(path)
}

/// A record of a session, as far as it says the directory.
#[derive(Deserialize)]
struct Located<'a> {
    #[serde(borrow)]
    cwd: Option<&'a RawValue>,
}

/// Copy the session at `src` to `dest` with the `cwd` of each record set
/// to `new_cwd`. A line is changed at that value alone, and a line without
/// a `cwd` that is a string is copied byte for byte. So is a line that
/// Claude Code stopped writing part way, which starts a record and cannot
/// be read. Any other line that cannot be read is an error that names it.
fn rewrite_cwd(src: &Path, dest: &Path, new_cwd: &Path) -> io::Result<()> {
    let mut out = BufWriter::new(File::create(dest)?);
    let new_cwd = serde_json::to_string(&new_cwd.to_string_lossy())?;
    for (index, line) in BufReader::new(File::open(src)?).lines().enumerate() {
        let line = line?;
        match with_cwd(&line, &new_cwd) {
            Ok(changed) => out.write_all(changed.as_bytes())?,
            Err(e) => {
                let at = format!("{}:{}: {e}", src.display(), index + 1);
                return Err(io::Error::other(at));
            }
        }
        out.write_all(b"\n")?;
    }
    out.flush()
}

/// `line` with its `cwd` replaced by `new_cwd`, which is written as JSON,
/// when it has one that is a string.
fn with_cwd<'a>(line: &'a str, new_cwd: &str) -> serde_json::Result<Cow<'a, str>> {
    if line.trim().is_empty() {
        return Ok(Cow::Borrowed(line));
    }
    let cwd = match serde_json::from_str::<Located>(line) {
        Ok(located) => located.cwd,
        // Cut off part way, with or without the next record after it
        Err(_) if line.trim_start().starts_with('{') => None,
        Err(e) => return Err(e),
    };
    let Some(cwd) = cwd.map(RawValue::get).filter(|cwd| cwd.starts_with('"')) else {
        return Ok(Cow::Borrowed(line));
    };
    // The value is a part of the line, so where it starts is known
    let start = cwd.as_ptr() as usize - line.as_ptr() as usize;
    let (before, after) = (line.get(..start), line.get(start + cwd.len()..));
    let (Some(before), Some(after)) = (before, after) else {
        return Ok(Cow::Borrowed(line));
    };
    Ok(Cow::Owned(format!("{before}{new_cwd}{after}")))
}

/// What Claude Code writes of a session that is running, in
/// `sessions/<pid>.json`, as far as it is read here.
#[derive(Deserialize)]
struct Running {
    #[serde(rename = "sessionId")]
    session_id: String,
    pid: i32,
    #[serde(default, rename = "pidDomain")]
    pid_domain: Option<String>,
    #[serde(default, rename = "updatedAt")]
    updated_at: Option<i64>,
}

/// Whether Claude Code has the session `id` open now. It keeps a file for
/// each session that is running, with the id of the session, the id of its
/// process, and where that process id means something. A session is open
/// when the process of the latest such file runs on this computer. With no
/// such file it is not open. One whose process is somewhere that this
/// computer cannot look, which is not `local`, cannot be told.
fn is_open(root: &Path, id: &str, local: Option<&str>) -> anyhow::Result<Open> {
    let entries = match fs::read_dir(root.join("sessions")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Open::No),
        Err(e) => return Err(e.into()),
    };
    let mut latest: Option<Running> = None;
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // A session that ended since the directory was read
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        // A file of another shape is not of this session
        let Ok(running) = serde_json::from_slice::<Running>(&bytes) else {
            continue;
        };
        let updated = |running: &Running| running.updated_at.unwrap_or(0);
        if running.session_id == id
            && latest
                .as_ref()
                .is_none_or(|l| updated(&running) >= updated(l))
        {
            latest = Some(running);
        }
    }
    let Some(running) = latest else {
        return Ok(Open::No);
    };
    if local.is_none() || running.pid_domain.as_deref() != local {
        return Ok(Open::Unknown(format!(
            "session {id} is recorded in pidDomain {:?}, which this host cannot probe",
            running.pid_domain
        )));
    }
    Ok(match is_running(running.pid) {
        true => Open::Yes,
        false => Open::No,
    })
}

/// Where a process id of this computer means something, as Claude Code
/// writes it: `linux:<machine id>:<pid namespace>`. It is `None` when a
/// part cannot be read, and then no session can be told to be open.
fn local_pid_domain() -> Option<String> {
    let machine_id = fs::read_to_string("/etc/machine-id").ok()?;
    let machine_id = machine_id.trim();
    if machine_id.is_empty() {
        return None;
    }
    let namespace = fs::read_link("/proc/self/ns/pid").ok()?;
    Some(format!("linux:{machine_id}:{}", namespace.to_str()?))
}

/// Whether `pid` is of a process on this computer.
#[cfg(unix)]
fn is_running(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 sends nothing. It says only whether the process is
    // there and whether this one may signal it.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// No session is told to be open here, since [`local_pid_domain`] is never
/// known.
#[cfg(not(unix))]
fn is_running(_pid: i32) -> bool {
    false
}

/// A record of a session, as far as a summary needs it. What is large is
/// left as it is written, and read only when it is needed.
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Body {
    content: Option<Value>,
}

#[derive(Deserialize)]
struct Model {
    model: Option<String>,
}

/// The model that Claude Code names on a response it wrote itself, such as
/// the text of an error.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// What the records read so far say of a session.
#[derive(Default)]
struct Reading {
    messages: u64,
    has_content: bool,
    /// The title the user gave, the one Claude Code made, and the start of
    /// the first prompt. The first of these that there is, is the title.
    custom_title: Option<String>,
    ai_title: Option<String>,
    prompt_title: Option<String>,
    /// The model that answered first, and the one first asked for.
    model: Option<String>,
    requested_model: Option<String>,
}

impl Reading {
    fn add(&mut self, line: &[u8]) {
        // A record of another shape is not one that a summary counts
        let Ok(line) = serde_json::from_slice::<Line>(line) else {
            return;
        };
        match line.kind.as_deref() {
            Some("user") => {
                self.messages += 1;
                let has_title = self.custom_title.is_some()
                    || self.ai_title.is_some()
                    || self.prompt_title.is_some();
                if self.has_content && has_title {
                    return;
                }
                let content = serde_json::from_str::<Body>(read(line.message))
                    .ok()
                    .and_then(|message| message.content);
                let text = text_of(content.as_ref());
                self.has_content |= match &content {
                    Some(Value::String(_)) => !without_tags(&text).trim().is_empty(),
                    Some(Value::Array(blocks)) => !blocks.is_empty(),
                    _ => false,
                };
                if self.prompt_title.is_none() {
                    self.prompt_title = title_of(without_tags(&text));
                }
            }
            Some("assistant") => {
                self.messages += 1;
                self.has_content = true;
                if self.model.is_none() {
                    self.model = serde_json::from_str::<Model>(read(line.message))
                        .ok()
                        .and_then(|message| message.model)
                        .filter(|model| model != SYNTHETIC_MODEL);
                }
            }
            Some("ai-title") => self.ai_title = line.ai_title.or(self.ai_title.take()),
            Some("custom-title") => {
                self.custom_title = line.custom_title.or(self.custom_title.take());
            }
            Some("api-request") if self.requested_model.is_none() => {
                self.requested_model = serde_json::from_str::<Model>(read(line.params))
                    .ok()
                    .and_then(|params| params.model);
            }
            _ => {}
        }
    }

    fn summary(self) -> Summary {
        Summary {
            title: self.custom_title.or(self.ai_title).or(self.prompt_title),
            model: self.model.or(self.requested_model),
            messages: self.messages,
            is_empty: !self.has_content,
        }
    }
}

/// What is written of a part of a record that was left as it is.
fn read(raw: Option<&RawValue>) -> &str {
    raw.map_or("null", RawValue::get)
}

/// The text of the content of a message: a string as it is, or the text of
/// each block, one to a line.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => {
            let texts: Vec<_> = blocks.iter().map(block_text).collect();
            texts.join("\n")
        }
        _ => String::new(),
    }
}

fn block_text(block: &Value) -> String {
    let text = |key: &str| block.get(key).and_then(Value::as_str).unwrap_or_default();
    match text("type") {
        "text" => text("text").to_string(),
        "tool_result" => text_of(block.get("content")),
        _ => String::new(),
    }
}

/// The tags that Claude Code and an editor put before what the user typed,
/// which are not part of the prompt.
const TAGS: [&str; 11] = [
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

/// `text` after the tags of [`TAGS`] that it starts with, each with what
/// it holds.
fn without_tags(text: &str) -> &str {
    let mut rest = text.trim_start();
    loop {
        let Some(after) = rest.strip_prefix('<') else {
            return rest;
        };
        let end = after
            .find(|c: char| c == '>' || c == '/' || c.is_whitespace())
            .unwrap_or(after.len());
        let name = after.get(..end).unwrap_or_default();
        if !TAGS.contains(&name) {
            return rest;
        }
        let close = format!("</{name}>");
        let Some(at) = rest.find(&close) else {
            return rest;
        };
        rest = rest
            .get(at + close.len()..)
            .unwrap_or_default()
            .trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(lines: &[&str]) -> Summary {
        let mut reading = Reading::default();
        for line in lines {
            reading.add(line.as_bytes());
        }
        reading.summary()
    }

    #[test]
    fn a_moved_session_has_the_new_directory_and_takes_what_is_beside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (src_dir, dest_dir) = (tmp.path().join("src"), tmp.path().join("dest"));
        fs::create_dir_all(&src_dir).unwrap();
        let path = src_dir.join("abc.jsonl");
        // The second record was cut off, and the next follows on its line
        let torn = r#"{"type":"user","cwd":"/old","message":"cu{"type":"last-prompt"}"#;
        let lines = |cwd: &str| {
            format!(
                "{{\"type\":\"user\", \"cwd\" : \"{cwd}\",\"n\":1.0}}\n{torn}\n\n\
                 {{\"type\":\"summary\"}}\n{{\"type\":\"assistant\",\"cwd\":7}}\n"
            )
        };
        fs::write(&path, lines("/old")).unwrap();
        let sidecar = path.with_extension("");
        fs::create_dir_all(sidecar.join("subagents")).unwrap();

        move_session(&path, &dest_dir, Path::new("/new \"x\"")).unwrap();

        assert!(!path.exists());
        assert!(!sidecar.exists());
        assert!(dest_dir.join("abc").join("subagents").is_dir());
        // Only the value of a `cwd` that is a string has changed
        let moved = fs::read_to_string(dest_dir.join("abc.jsonl")).unwrap();
        assert_eq!(moved, lines(r#"/new \"x\""#));
        assert!(!dest_dir.join("abc.jsonl.tmp").exists());
    }

    #[test]
    fn a_session_with_a_line_that_is_no_record_is_not_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let (src_dir, dest_dir) = (tmp.path().join("src"), tmp.path().join("dest"));
        fs::create_dir_all(&src_dir).unwrap();
        let path = src_dir.join("abc.jsonl");
        fs::write(&path, "{\"cwd\":\"/old\"}\nnot json\n").unwrap();

        let refusal = move_session(&path, &dest_dir, Path::new("/new")).unwrap_err();
        assert!(refusal.to_string().contains("abc.jsonl:2"), "{refusal}");
        assert!(path.exists());
        assert!(!dest_dir.join("abc.jsonl").exists());
        assert!(!dest_dir.join("abc.jsonl.tmp").exists());
    }

    fn session(root: &Path, project: &str, id: &str) -> Session {
        let dir = root.join("projects").join(project);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}.jsonl"));
        fs::write(&path, "{\"type\":\"user\",\"cwd\":\"/old\"}\n").unwrap();
        Session {
            id: id.to_string(),
            native_id: id.to_string(),
            project: project.to_string(),
            path,
            size: 0,
            modified: std::time::SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_session_moves_to_the_project_of_a_directory_unless_one_is_there() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let found = session(root, "-old", "abc");
        let there = root.join("there");
        let dest = root.join("projects").join(project_of(&there));

        Claude.move_to(root, &found, &there).unwrap();
        assert!(!found.path.exists());
        let moved = fs::read_to_string(dest.join("abc.jsonl")).unwrap();
        // A path of Windows is escaped in the file, so the record is parsed
        let record: serde_json::Value = serde_json::from_str(&moved).unwrap();
        assert_eq!(record["cwd"].as_str(), there.to_str(), "{moved}");

        let again = session(root, &project_of(&there), "abc");
        let refusal = Claude
            .move_to(root, &again, &there)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("already in"), "{refusal}");
        let other = session(root, "-old", "abc");
        let refusal = Claude
            .move_to(root, &other, &there)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("already holds"), "{refusal}");
        assert!(other.path.exists());
    }

    #[test]
    fn a_deleted_session_goes_with_what_is_beside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let found = session(tmp.path(), "-old", "abc");
        let sidecar = found.path.with_extension("");
        fs::create_dir_all(sidecar.join("subagents")).unwrap();
        Claude.delete(&found).unwrap();
        assert!(!found.path.exists());
        assert!(!sidecar.exists());
        assert!(Claude.delete(&found).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_session_is_open_when_the_process_of_its_latest_file_runs_here() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let here = Some("linux:m:pid:[1]");
        assert_eq!(is_open(root, "abc", here).unwrap(), Open::No);

        let dir = root.join("sessions");
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, id: &str, pid: u32, domain: &str, updated: u32| {
            let file = format!(
                r#"{{"sessionId":"{id}","pid":{pid},"pidDomain":"{domain}","updatedAt":{updated}}}"#
            );
            fs::write(dir.join(name), file).unwrap();
        };
        let this = std::process::id();
        fs::write(dir.join("1.key"), "{}").unwrap();
        fs::write(dir.join("0.json"), "not json").unwrap();
        write("1.json", "other", this, "linux:m:pid:[1]", 1);
        assert_eq!(is_open(root, "abc", here).unwrap(), Open::No);

        write("2.json", "abc", this, "linux:m:pid:[1]", 1);
        assert_eq!(is_open(root, "abc", here).unwrap(), Open::Yes);
        assert!(matches!(
            is_open(root, "abc", None).unwrap(),
            Open::Unknown(_)
        ));
        let elsewhere = Some("linux:m:pid:[2]");
        assert!(matches!(
            is_open(root, "abc", elsewhere).unwrap(),
            Open::Unknown(_)
        ));

        // No process has this id, and its file is the later one
        write("3.json", "abc", i32::MAX as u32, "linux:m:pid:[1]", 2);
        assert_eq!(is_open(root, "abc", here).unwrap(), Open::No);
    }

    #[test]
    fn the_title_is_the_users_then_the_agents_then_the_first_prompt() {
        let prompt = r#"{"type":"user","message":{"content":"<ide_opened_file>a.rs</ide_opened_file>\n\nFix the test\nplease"}}"#;
        let ai = r#"{"type":"ai-title","aiTitle":"Fixing a test"}"#;
        let custom = r#"{"type":"custom-title","customTitle":"Mine"}"#;
        assert_eq!(summary(&[prompt]).title.as_deref(), Some("Fix the test"));
        assert_eq!(
            summary(&[prompt, ai]).title.as_deref(),
            Some("Fixing a test")
        );
        assert_eq!(
            summary(&[custom, prompt, ai]).title.as_deref(),
            Some("Mine")
        );
    }

    #[test]
    fn the_model_is_of_the_first_response_that_a_model_wrote() {
        let asked = r#"{"type":"api-request","params":{"model":"claude-asked"}}"#;
        let own = r#"{"type":"assistant","message":{"model":"<synthetic>","content":[]}}"#;
        let answer = r#"{"type":"assistant","message":{"model":"claude-opus","content":[]}}"#;
        assert_eq!(
            summary(&[asked, own]).model.as_deref(),
            Some("claude-asked")
        );
        let read = summary(&[asked, own, answer]);
        assert_eq!(read.model.as_deref(), Some("claude-opus"));
        assert_eq!(read.messages, 2);
        assert_eq!(Claude.model_name("claude-opus"), "opus");
    }

    #[test]
    fn a_session_with_only_tags_and_records_of_other_kinds_is_empty() {
        let tags = r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#;
        let other = r#"{"type":"file-history-snapshot"}"#;
        let read = summary(&[tags, other, "not json"]);
        assert!(read.is_empty);
        assert_eq!((read.messages, read.title), (1, None));
        let result =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#;
        assert!(!summary(&[result]).is_empty);
    }
}
