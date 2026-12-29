//! `query`: SQL over the sessions of the user who calls it.
//!
//! Every result is written once to the results directory as a JSON
//! file named by a cursor, and every call returns one page of it.
//! A `sql` call runs the query, writes the file, and returns page one with
//! the cursor; a `cursor` call reads a page of a result already written.
//! Page bounds are fixed when the file is written and stored in it, so every page of one result is cut from the same rows
//! regardless of the query's order. Each call first removes the results
//! that are older than the TTL. The results together stay under a set size:
//! the oldest are removed to make room for a new one.

use std::fs::{self, DirBuilder, File};
use std::io::{self, BufReader, BufWriter, ErrorKind, Write};
use std::ops::Range;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gage_query::{Engine, QueryError, QueryLog, Rows, write_yaml_capped};
use gage_store::User;
use gage_store::id::new_id;
use rmcp::ErrorData;
use rmcp::handler::server::router::tool::ToolRoute;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, MetaObject, Tool};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task::spawn_blocking;
use tracing::warn;

use crate::server::{self, GageServer};
use crate::tool::{MAX_DESCRIPTION_BYTES, build_tool, description_byte_len, domain_error, success};
use crate::tools::internal;

const MD: &str = include_str!("../../config/tools/query.md");
const _: () = assert!(
    description_byte_len(MD) <= MAX_DESCRIPTION_BYTES,
    "query description exceeds Claude Code's 4096-character cap",
);

/// The most result text one page holds; a row that alone exceeds it
/// is a page of its own and is reported rather than returned.
const PAGE_CAP_BYTES: usize = 45_000;

/// The result length Claude Code is told to accept, which is a page and the
/// lines around it. Without this a page that is dense in tokens goes to a
/// file and not to the model.
const MAX_RESULT_CHARS: usize = 50_000;

/// How long a written result stays readable by cursor
const CURSOR_TTL: Duration = Duration::from_secs(60 * 60);

/// The most bytes of results that are kept for one user. A result that is
/// larger than this by itself is kept alone.
const MAX_KEPT_BYTES: u64 = 256 * 1024 * 1024;

const FILE_EXT: &str = "json";
const TMP_EXT: &str = "tmp";

pub fn route() -> ToolRoute<GageServer> {
    ToolRoute::new_dyn(definition(), |ctx: ToolCallContext<'_, GageServer>| {
        Box::pin(async move {
            let user = server::user(&ctx.request_context)?;
            let params = ctx.arguments.unwrap_or_default();
            let request = parse_request(&params)?;
            let engine = ctx.service.engine();
            let result = execute(engine, user, request, PAGE_CAP_BYTES).await?;
            Ok(result.into())
        })
    })
}

fn definition() -> Tool {
    let mut meta = JsonObject::new();
    meta.insert(
        "anthropic/maxResultSizeChars".to_string(),
        MAX_RESULT_CHARS.into(),
    );
    build_tool(MD).with_meta(MetaObject(meta))
}

/// One call: run new SQL, or read a page of a written result.
#[derive(Debug, PartialEq, Eq)]
enum QueryRequest {
    Sql(String),
    Page { cursor: String, page: usize },
}

/// Exactly one of `sql` and `cursor` is given; `page` goes with `cursor`
/// and defaults to 1. Anything else is refused, because a parameter that
/// is passed over would leave its caller with rows that it takes to be
/// what it asked for.
fn parse_request(params: &JsonObject) -> Result<QueryRequest, ErrorData> {
    let invalid = |message: String| Err(ErrorData::invalid_params(message, None));
    let (mut sql, mut cursor, mut page) = (None, None, None);
    for (name, value) in params {
        // An explicit null is a parameter left out.
        if value.is_null() {
            continue;
        }
        let has_type = match name.as_str() {
            "sql" => {
                sql = value.as_str();
                sql.is_some()
            }
            "cursor" => {
                cursor = value.as_str();
                cursor.is_some()
            }
            "page" => {
                page = value.as_u64();
                page.is_some()
            }
            _ => return invalid(format!("`{name}` is not a parameter of this tool")),
        };
        if !has_type {
            return invalid(format!("`{name}` has the wrong type"));
        }
    }
    match (sql, cursor, page) {
        (Some(_), Some(_), _) => invalid(
            "`sql` and `cursor` were both given. To read another page of a stored result, send \
             only `cursor` and `page`; to run a new query, send only `sql`"
                .to_string(),
        ),
        (None, None, _) => invalid("missing `sql` or `cursor`".to_string()),
        (Some(_), None, Some(_)) => invalid("`page` applies to `cursor`, not `sql`".to_string()),
        (Some(sql), None, None) => Ok(QueryRequest::Sql(sql.to_string())),
        (None, Some(_), Some(0)) => invalid("`page` starts at 1".to_string()),
        (None, Some(cursor), page) => Ok(QueryRequest::Page {
            cursor: cursor.to_string(),
            page: usize::try_from(page.unwrap_or(1)).map_err(|e| {
                ErrorData::invalid_params(format!("`page` is out of range: {e}"), None)
            })?,
        }),
    }
}

/// Serve one request of `user`. SQL and execution errors, an unknown or
/// expired cursor, and a page past the end are results the model reads; a
/// failure to read or write the store is a protocol error.
async fn execute(
    engine: &Arc<Engine>,
    user: User,
    request: QueryRequest,
    cap_bytes: usize,
) -> Result<CallToolResult, ErrorData> {
    let results = engine.store().results_dir();
    let cache = QueryCache::new(results.clone());
    match request {
        QueryRequest::Sql(sql) => {
            let mut log = QueryLog::start(&user, &sql);
            let engine = Arc::clone(engine);
            let answered = blocking(move || {
                sweep(&results);
                // The place is kept until the result is written and dropped.
                let (rows, note, _place) = match engine.query(&user, &sql) {
                    Ok(answer) => answer,
                    Err(QueryError::Query(e)) => {
                        return Ok(Err(Unanswered::Failed(format!("SQL error: {e}"))));
                    }
                    Err(QueryError::Limit(e)) => return Ok(Err(Unanswered::Refused(e))),
                    Err(QueryError::Server(e)) => return Err(internal("running the query", e)),
                };
                let count = rows.rows.len();
                let mut result = if count == 0 {
                    success("0 rows")
                } else {
                    let pages =
                        page_bounds(&rows, cap_bytes).map_err(|e| internal("writing YAML", e))?;
                    let result = StoredResult { pages, rows };
                    let cursor = cache
                        .write(&result)
                        .map_err(|e| internal("writing the query result", e))?;
                    render_page(&result, &cursor, 1, cap_bytes)?
                };
                result.content.extend(note.map(ContentBlock::text));
                Ok(Ok((count, result)))
            })
            .await
            .inspect_err(|e| log.failed(&e.message))?;
            Ok(match answered {
                Ok((rows, result)) => {
                    log.finished(rows);
                    result
                }
                Err(Unanswered::Failed(error)) => {
                    log.failed(&error);
                    domain_error(error)
                }
                Err(Unanswered::Refused(error)) => {
                    log.refused(&error);
                    domain_error(error)
                }
            })
        }
        QueryRequest::Page { cursor, page } => {
            blocking(move || {
                sweep(&results);
                let result = cache
                    .read(&cursor)
                    .map_err(|e| internal("reading the query result", e))?;
                match result {
                    Some(result) => render_page(&result, &cursor, page, cap_bytes),
                    None => Ok(domain_error(format!(
                        "cursor {cursor} is unknown or expired; re-run the query"
                    ))),
                }
            })
            .await
        }
    }
}

/// Why a query has no result, for the model.
enum Unanswered {
    /// The query is wrong, or ran too long.
    Failed(String),
    /// The query needed more than the server allows.
    Refused(String),
}

/// Run work on files off the threads that serve requests.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ErrorData> + Send + 'static,
) -> Result<T, ErrorData> {
    spawn_blocking(work)
        .await
        .map_err(|e| internal("running the query", e))?
}

/// Cut the rows into pages of at most `cap_bytes` of YAML each. A row
/// that alone exceeds the cap is a page by itself.
fn page_bounds(rows: &Rows, cap_bytes: usize) -> io::Result<Vec<Range<usize>>> {
    let total = rows.rows.len();
    let mut pages = Vec::new();
    let mut start = 0;
    while start < total {
        let mut buf = yaml_open();
        let fit = write_yaml_capped(&mut buf, rows, start..total, cap_bytes)?;
        let len = fit.max(1);
        pages.push(start..start + len);
        start += len;
    }
    Ok(pages)
}

fn render_page(
    result: &StoredResult,
    cursor: &str,
    page: usize,
    cap_bytes: usize,
) -> Result<CallToolResult, ErrorData> {
    let pages = &result.pages;
    let count = pages.len();
    let Some(range) = page.checked_sub(1).and_then(|i| pages.get(i)) else {
        return Ok(domain_error(format!(
            "cursor {cursor} has {count} pages; page {page} does not exist"
        )));
    };
    let mut buf = yaml_open();
    let written = write_yaml_capped(&mut buf, &result.rows, range.clone(), cap_bytes)
        .map_err(|e| internal("writing YAML", e))?;
    if written == 0 {
        let msg = json!({
            "error": format!("row {} of cursor {cursor} exceeds the page cap", range.start + 1),
            "cap_bytes": cap_bytes,
            "suggestion": "SELECT substr(column, 1, 800) instead of the full \
                           column, or omit wide columns entirely.",
        })
        .to_string();
        return Ok(domain_error(msg));
    }
    buf.extend_from_slice(b"\n```\n");
    let yaml = String::from_utf8(buf).map_err(|e| internal("writing YAML", e))?;
    let total = pages.last().map_or(0, |r| r.end);
    let mut text = format!(
        "cursor {cursor}: page {page} of {count}, rows {}-{} of {total}\n{yaml}",
        range.start + 1,
        range.end
    );
    if page < count {
        text.push_str(&format!(
            "Next page: call this tool again with exactly these arguments, and no sql: \
             {{\"cursor\": \"{cursor}\", \"page\": {}}}",
            page + 1
        ));
    }
    Ok(success(text))
}

fn yaml_open() -> Vec<u8> {
    b"```yaml\n".to_vec()
}

/// A cursor is a Gage id: 26 lowercase Crockford characters. The check
/// keeps a cursor argument from naming any other path.
fn is_cursor(s: &str) -> bool {
    s.len() == 26
        && s.bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// The written results of one user.
struct QueryCache {
    dir: PathBuf,
    max_bytes: u64,
}

/// A result as it is written, to be read page by page
#[derive(Serialize, Deserialize)]
struct StoredResult {
    pages: Vec<Range<usize>>,
    rows: Rows,
}

impl QueryCache {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            max_bytes: MAX_KEPT_BYTES,
        }
    }

    /// Write a result under a new cursor. The file appears under its final
    /// name only once complete. The oldest results are removed first, as
    /// many as it takes to keep all of them within the most bytes.
    fn write(&self, result: &StoredResult) -> io::Result<String> {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&self.dir)?;
        let cursor = new_id();
        let tmp = self.path(&cursor, TMP_EXT);
        let mut writer = BufWriter::new(File::create(&tmp)?);
        serde_json::to_writer(&mut writer, result)?;
        writer.flush()?;
        drop(writer);
        self.make_room(fs::metadata(&tmp)?.len());
        fs::rename(&tmp, self.path(&cursor, FILE_EXT))?;
        Ok(cursor)
    }

    /// Remove the oldest results until those that are left, with one of
    /// `new_bytes`, are within the most bytes. A failure is logged, and the
    /// new result is written all the same.
    fn make_room(&self, new_bytes: u64) {
        let mut kept: Vec<(SystemTime, u64, PathBuf)> = entries(&self.dir)
            .into_iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == FILE_EXT))
            // Another call can have removed it first.
            .filter_map(|path| {
                let metadata = fs::metadata(&path).ok()?;
                Some((metadata.modified().ok()?, metadata.len(), path))
            })
            .collect();
        kept.sort();
        let mut bytes: u64 = kept.iter().map(|(_, len, _)| len).sum();
        for (_, len, path) in kept {
            if bytes.saturating_add(new_bytes) <= self.max_bytes {
                break;
            }
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "removing a query result for room");
                }
            }
            bytes = bytes.saturating_sub(len);
        }
    }

    /// The result under `cursor`, or `None` when there is none.
    fn read(&self, cursor: &str) -> io::Result<Option<StoredResult>> {
        if !is_cursor(cursor) {
            return Ok(None);
        }
        match File::open(self.path(cursor, FILE_EXT)) {
            Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn path(&self, cursor: &str, ext: &str) -> PathBuf {
        self.dir.join(format!("{cursor}.{ext}"))
    }
}

/// Remove every result under `root` that is older than the
/// TTL. A failure is logged and the sweep goes on, since the call's own
/// write reports a directory that is actually unusable.
fn sweep(root: &Path) {
    let now = SystemTime::now();
    for path in entries(root) {
        // Another call can have removed it first.
        if let Err(e) = sweep_file(&path, now)
            && e.kind() != ErrorKind::NotFound
        {
            warn!(path = %path.display(), error = %e, "removing an old query result");
        }
    }
}

/// The paths in `dir`, which are none when it does not exist.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let listed = fs::read_dir(dir).and_then(|entries| {
        entries
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()
    });
    listed.unwrap_or_else(|e| {
        if e.kind() != ErrorKind::NotFound {
            warn!(dir = %dir.display(), error = %e, "listing old query results");
        }
        Vec::new()
    })
}

fn sweep_file(path: &Path, now: SystemTime) -> io::Result<()> {
    let modified = fs::metadata(path)?.modified()?;
    let expired = now
        .duration_since(modified)
        .is_ok_and(|age| age > CURSOR_TTL);
    if expired {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gage_query::help_topics;
    use gage_store::Store;
    use rmcp::model::ErrorCode;
    use serde_json::Value;
    use tempfile::TempDir;

    use super::*;

    const ADA: u64 = 1;

    fn user(id: u64) -> User {
        User {
            id,
            login: format!("user{id}"),
        }
    }

    /// An engine over a store with two sessions, each of its own project.
    fn engine() -> (TempDir, Arc<Engine>) {
        let data = tempfile::tempdir().unwrap();
        for n in 1..=2 {
            let dir = data.path().join(format!("data/sessions/claude/1-{n}"));
            fs::create_dir_all(&dir).unwrap();
            let attrs = json!({
                "site": "box", "session_type": "claude",
                "content_format": "claude-jsonl 1", "source": "claude:/x",
                "native_id": format!("1-{n}"), "project": format!("p1{n}"),
                "native_mtime": n, "native_size": 0,
            });
            fs::write(dir.join("attrs.json"), attrs.to_string()).unwrap();
        }
        let store = Store::open(data.path()).unwrap();
        let engine = Engine::new(Arc::new(store));
        engine.update();
        (data, Arc::new(engine))
    }

    const ALL: &str = "SELECT project FROM session ORDER BY project";

    fn sql(sql: &str) -> QueryRequest {
        QueryRequest::Sql(sql.to_string())
    }

    fn page(cursor: &str, page: usize) -> QueryRequest {
        QueryRequest::Page {
            cursor: cursor.to_string(),
            page,
        }
    }

    /// The text of a result, and whether it is an error.
    async fn run(
        engine: &Arc<Engine>,
        id: u64,
        request: QueryRequest,
        cap: usize,
    ) -> (String, bool) {
        let result = execute(engine, user(id), request, cap).await.unwrap();
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect();
        (text, result.is_error == Some(true))
    }

    /// The cursor named on the first line of a page
    fn cursor_of(text: &str) -> String {
        let rest = text.strip_prefix("cursor ").unwrap();
        rest.split_once(':').unwrap().0.to_string()
    }

    #[tokio::test]
    async fn a_user_reads_their_own_sessions_as_yaml_with_a_cursor() {
        let (_data, engine) = engine();
        let (text, is_error) = run(&engine, ADA, sql(ALL), PAGE_CAP_BYTES).await;
        assert!(!is_error);
        let cursor = cursor_of(&text);
        assert!(is_cursor(&cursor), "{cursor}");
        assert_eq!(
            text,
            format!(
                "cursor {cursor}: page 1 of 1, rows 1-2 of 2\n\
                 ```yaml\nproject: p11\n---\nproject: p12\n\n```\n"
            )
        );
    }

    #[tokio::test]
    async fn no_rows_and_sql_errors_are_results_the_model_reads() {
        let (_data, engine) = engine();
        let none = "SELECT id FROM session WHERE size > 5";
        assert_eq!(
            run(&engine, ADA, sql(none), PAGE_CAP_BYTES).await,
            ("0 rows".to_string(), false)
        );
        for bad in ["SELECT nope FROM session", "DROP TABLE session"] {
            let (text, is_error) = run(&engine, ADA, sql(bad), PAGE_CAP_BYTES).await;
            assert!(is_error && text.starts_with("SQL error: "), "{text}");
        }
    }

    #[tokio::test]
    async fn a_result_over_the_cap_is_read_page_by_page_through_its_cursor() {
        let (_data, engine) = engine();
        // One row is 13 bytes after the 8-byte opener, so this holds one.
        let cap = 30;
        let (first, _) = run(&engine, ADA, sql(ALL), cap).await;
        let cursor = cursor_of(&first);
        assert_eq!(
            first,
            format!(
                "cursor {cursor}: page 1 of 2, rows 1-1 of 2\n\
                 ```yaml\nproject: p11\n\n```\n\
                 Next page: call this tool again with exactly these arguments, and no sql: \
                 {{\"cursor\": \"{cursor}\", \"page\": 2}}"
            )
        );
        let (second, _) = run(&engine, ADA, page(&cursor, 2), cap).await;
        assert_eq!(
            second,
            format!(
                "cursor {cursor}: page 2 of 2, rows 2-2 of 2\n\
                 ```yaml\nproject: p12\n\n```\n"
            )
        );
        assert_eq!(run(&engine, ADA, page(&cursor, 1), cap).await.0, first);
        assert_eq!(
            run(&engine, ADA, page(&cursor, 3), cap).await,
            (
                format!("cursor {cursor} has 2 pages; page 3 does not exist"),
                true
            )
        );
    }

    #[tokio::test]
    async fn a_row_over_the_cap_is_its_own_page_and_is_reported() {
        let (_data, engine) = engine();
        let (text, is_error) = run(&engine, ADA, sql(ALL), 10).await;
        assert!(is_error);
        assert!(text.contains("row 1 of cursor"), "{text}");
        assert!(text.contains("exceeds the page cap"), "{text}");
    }

    #[tokio::test]
    async fn a_cursor_that_is_not_one_is_unknown() {
        let (_data, engine) = engine();
        let (text, _) = run(&engine, ADA, sql(ALL), PAGE_CAP_BYTES).await;
        let known = cursor_of(&text);
        let path = format!("../results/{known}");
        for cursor in [&path, "../../etc/passwd", "x"] {
            assert_eq!(
                run(&engine, ADA, page(cursor, 1), PAGE_CAP_BYTES).await,
                (
                    format!("cursor {cursor} is unknown or expired; re-run the query"),
                    true
                )
            );
        }
    }

    #[test]
    fn the_oldest_results_make_room_for_a_new_one() {
        let data = tempfile::tempdir().unwrap();
        let rows = || Rows {
            columns: vec!["a".to_string()],
            rows: vec![vec!["x".repeat(1000).into()]],
        };
        let result = || StoredResult {
            pages: page_bounds(&rows(), 45_000).unwrap(),
            rows: rows(),
        };
        let mut cache = QueryCache::new(data.path().join("1"));
        cache.max_bytes = 2500;
        let other = QueryCache::new(data.path().join("2"));
        let of_other = other.write(&result()).unwrap();
        let now = SystemTime::now();
        let mut cursors = Vec::new();
        for age in [30, 20, 10] {
            let cursor = cache.write(&result()).unwrap();
            let file = File::options()
                .write(true)
                .open(cache.path(&cursor, FILE_EXT))
                .unwrap();
            file.set_modified(now - Duration::from_secs(age)).unwrap();
            cursors.push(cursor);
        }
        let [first, second, third] = cursors.as_slice() else {
            panic!("{cursors:?}")
        };
        // Two fit, so the third had the first removed.
        assert!(cache.read(first).unwrap().is_none());
        assert!(cache.read(second).unwrap().is_some());
        assert!(cache.read(third).unwrap().is_some());
        assert!(other.read(&of_other).unwrap().is_some());

        // One that is too large by itself is kept alone.
        cache.max_bytes = 500;
        let large = cache.write(&result()).unwrap();
        assert!(cache.read(second).unwrap().is_none());
        assert!(cache.read(third).unwrap().is_none());
        assert!(cache.read(&large).unwrap().is_some());
    }

    #[tokio::test]
    async fn a_call_sweeps_old_results() {
        let (_data, engine) = engine();
        let mut paths = Vec::new();
        for age in [61, 59] {
            let (text, _) = run(&engine, ADA, sql(ALL), PAGE_CAP_BYTES).await;
            let path =
                QueryCache::new(engine.store().results_dir()).path(&cursor_of(&text), FILE_EXT);
            paths.push((path, age));
        }
        for (path, age) in &paths {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(age * 60))
                .unwrap();
        }
        run(&engine, ADA, page("x", 1), PAGE_CAP_BYTES).await;
        for (path, age) in paths {
            assert_eq!(path.exists(), age < 60, "{age}");
        }
    }

    fn parse(params: Value) -> Result<QueryRequest, ErrorData> {
        parse_request(params.as_object().unwrap())
    }

    #[test]
    fn a_request_has_sql_or_a_cursor_with_a_page() {
        assert_eq!(parse(json!({"sql": "SELECT 1"})), Ok(sql("SELECT 1")));
        assert_eq!(parse(json!({"cursor": "c"})), Ok(page("c", 1)));
        assert_eq!(parse(json!({"cursor": "c", "page": 3})), Ok(page("c", 3)));
        assert_eq!(
            parse(json!({"sql": "SELECT 1", "cursor": null})),
            Ok(sql("SELECT 1"))
        );
        for bad in [
            json!({}),
            json!({"sql": 1}),
            json!({"sql": "SELECT 1", "cursor": "c"}),
            json!({"sql": "SELECT 1", "page": 2}),
            json!({"cursor": "c", "page": 0}),
            json!({"cursor": "c", "page": "2"}),
            json!({"sql": "SELECT 1", "native": "claude:"}),
        ] {
            let e = parse(bad.clone()).unwrap_err();
            assert_eq!(e.code, ErrorCode::INVALID_PARAMS, "{bad}");
        }
    }

    /// The topics listed in the description are those of the help table,
    /// in order and with the same short lines.
    #[test]
    fn the_description_lists_the_help_topics() {
        let tool = definition();
        assert_eq!(tool.name, "query");
        let listed: Vec<(&str, &str)> = tool
            .description
            .as_deref()
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once(": "))
            .filter(|(topic, _)| {
                !topic.is_empty() && topic.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            })
            .collect();
        let topics: Vec<_> = help_topics().iter().map(|t| (t.topic, t.short)).collect();
        assert_eq!(listed, topics);
    }
}
