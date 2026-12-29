//! The summaries of the sessions of a source, and where they are kept on
//! this computer so that a session is read once.
//!
//! A summary is kept in a file of its own, named for the session, with the
//! time and the size that the session had when it was read. It stands for
//! the session until one of those changes. A file is written under another
//! name and then renamed, so that a reader never sees part of one. A
//! session that cannot be read is kept as well, with why, so that it is
//! not read again until it changes.
//!
//! Only a listing fills the directory, and all of it can be made again:
//! deleting it loses nothing.

use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use gage_connector::collect::{Session, Source, Summary};
use gage_connector::site;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::progress::Indicator;

/// The generation of what a kept summary holds and means. It is raised
/// when a collector reads a summary another way, and a directory of
/// another generation is emptied.
const VERSION: u32 = 1;

/// The file beside the summaries that says what they are of.
const MANIFEST: &str = "manifest.json";

/// The end of the name of a file that is being written.
const TMP: &str = ".tmp";

#[derive(PartialEq, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    source: String,
}

/// The summary of a session as it was when it was read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// The time the session was modified, in milliseconds, and its size.
    mtime_ms: u64,
    size: u64,
    #[serde(flatten)]
    pub summary: Summary,
    /// Why the session could not be read, when it could not. The summary
    /// then says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Kept {
    fn is_of(&self, session: &Session) -> bool {
        (self.mtime_ms, self.size) == (millis(session), session.size)
    }
}

fn millis(session: &Session) -> u64 {
    let since = session.modified.duration_since(UNIX_EPOCH);
    u64::try_from(since.unwrap_or_default().as_millis()).unwrap_or(u64::MAX)
}

/// The directory of the summaries of `source`, under `cache`.
fn dir_of(cache: &Path, source: &Source) -> PathBuf {
    let digest = Sha256::digest(source.url().as_bytes());
    let name: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    cache.join(source.collector.session_type()).join(name)
}

/// Where the summaries of every source are kept.
pub fn cache_dir() -> PathBuf {
    // A directory that cannot be made is found when a summary is kept.
    let cache = site::cache_dir().unwrap_or_else(|_| site::root().join("cache"));
    cache.join("summaries")
}

/// The summaries of `wanted`, in its order. Those that are not kept as the
/// session is now are read, with a row that shows how far that is, and
/// kept. `all` is every session of the source: what is kept of any other
/// is removed. `label` is what the row says.
pub fn of(source: &Source, all: &[Session], wanted: &[&Session], label: &str) -> Vec<Kept> {
    read_in(&cache_dir(), source, all, wanted, label)
}

fn read_in(
    cache: &Path,
    source: &Source,
    all: &[Session],
    wanted: &[&Session],
    label: &str,
) -> Vec<Kept> {
    let dir = dir_of(cache, source);
    // A directory that cannot be written costs a later read, and no more
    let kept_fault = prepare(&dir, source).and_then(|()| prune(&dir, all)).err();
    let mut kept: Vec<Option<Kept>> = wanted
        .iter()
        .map(|session| read(&dir, session).filter(|kept| kept.is_of(session)))
        .collect();
    let missing: Vec<usize> = (0..kept.len())
        .filter(|i| kept.get(*i).is_some_and(Option::is_none))
        .collect();
    let made = summarize(source, &missing, wanted, label);
    let mut fault = kept_fault;
    for (i, made) in missing.into_iter().zip(made) {
        if let Some(session) = wanted.get(i)
            && let Err(e) = write(&dir, session, &made)
        {
            fault.get_or_insert(e);
        }
        if let Some(slot) = kept.get_mut(i) {
            *slot = Some(made);
        }
    }
    if let Some(e) = fault {
        eprintln!("warning: keeping summaries in {}: {e}", dir.display());
    }
    kept.into_iter().flatten().collect()
}

/// Read the summary of each of `wanted` that `missing` names, on every
/// processor, under the row.
fn summarize(source: &Source, missing: &[usize], wanted: &[&Session], label: &str) -> Vec<Kept> {
    if missing.is_empty() {
        return Vec::new();
    }
    let total = missing.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let made: Mutex<Vec<Option<Kept>>> = Mutex::new(vec![None; total]);
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(total);
    let mut indicator = Indicator::start(label);
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let session = missing.get(at).and_then(|i| wanted.get(*i));
                    let Some(session) = session else {
                        break;
                    };
                    let kept = summarize_one(source, session);
                    if let Some(slot) = made.lock().expect("no holder panics").get_mut(at) {
                        *slot = Some(kept);
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        loop {
            let done = done.load(Ordering::Relaxed);
            indicator.set(done, total);
            if done >= total {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
    });
    drop(indicator);
    let made = made.into_inner().expect("no holder panics");
    made.into_iter().flatten().collect()
}

fn summarize_one(source: &Source, session: &Session) -> Kept {
    let (summary, error) = match source.collector.summary(session) {
        Ok(summary) => (summary, None),
        Err(e) => (Summary::default(), Some(format!("{e:#}"))),
    };
    Kept {
        mtime_ms: millis(session),
        size: session.size,
        summary,
        error,
    }
}

/// Bring `dir` to where summaries of `source` can be kept in it: made, and
/// with a manifest of this generation that names the source. What a
/// directory with any other manifest holds is of an unknown shape, and is
/// removed.
fn prepare(dir: &Path, source: &Source) -> io::Result<()> {
    let manifest = Manifest {
        version: VERSION,
        source: source.url(),
    };
    let path = dir.join(MANIFEST);
    let written = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok());
    if written.as_ref() == Some(&manifest) {
        return Ok(());
    }
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::create_dir_all(dir)?;
    fs::write(path, serde_json::to_vec(&manifest)?)
}

/// Remove what is kept of a session that is not one of `all`.
fn prune(dir: &Path, all: &[Session]) -> io::Result<()> {
    let ids: HashSet<&str> = all.iter().map(|session| session.id.as_str()).collect();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != MANIFEST && !name.ends_with(TMP) && !ids.contains(name.as_ref()) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn read(dir: &Path, session: &Session) -> Option<Kept> {
    let bytes = fs::read(dir.join(&session.id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write(dir: &Path, session: &Session, kept: &Kept) -> io::Result<()> {
    let tmp = dir.join(format!("{}{TMP}", session.id));
    fs::write(&tmp, serde_json::to_vec(kept)?)?;
    fs::rename(tmp, dir.join(&session.id))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use gage_connector::collect;
    use gage_connector::config::Config;

    use super::*;

    const ID: &str = "11111111-1111-1111-1111-111111111111";

    fn source(root: &Path) -> Source {
        let spec = format!("claude:{}", root.display());
        collect::resolve(&Config::default(), Some(&spec)).unwrap()
    }

    fn write_session(root: &Path, lines: &str) {
        let dir = root.join("projects/-home-ada-work");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{ID}.jsonl")), lines).unwrap();
    }

    fn titles(cache: &Path, source: &Source) -> Vec<Option<String>> {
        let all = source.sessions().unwrap();
        let wanted: Vec<&Session> = all.iter().collect();
        let kept = read_in(cache, source, &all, &wanted, "Reading sessions");
        kept.into_iter().map(|kept| kept.summary.title).collect()
    }

    #[test]
    fn a_summary_is_kept_until_the_session_changes_and_goes_with_it() {
        let home = tempfile::tempdir().unwrap();
        let (root, cache) = (home.path().join("claude"), home.path().join("cache"));
        let source = source(&root);
        write_session(&root, "{\"type\":\"ai-title\",\"aiTitle\":\"One\"}\n");
        assert_eq!(titles(&cache, &source), [Some("One".to_string())]);

        // What is kept is what a listing gives, as long as the session is
        // as it was
        let file = dir_of(&cache, &source).join(ID);
        let mut kept: Kept = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        kept.summary.title = Some("Kept".to_string());
        fs::write(&file, serde_json::to_vec(&kept).unwrap()).unwrap();
        assert_eq!(titles(&cache, &source), [Some("Kept".to_string())]);

        write_session(&root, "{\"type\":\"ai-title\",\"aiTitle\":\"Another\"}\n");
        assert_eq!(titles(&cache, &source), [Some("Another".to_string())]);

        fs::remove_dir_all(root.join("projects")).unwrap();
        assert!(titles(&cache, &source).is_empty());
        assert!(!file.exists());
    }

    #[test]
    fn summaries_of_another_generation_are_removed() {
        let home = tempfile::tempdir().unwrap();
        let source = source(&home.path().join("claude"));
        let dir = dir_of(home.path(), &source);
        prepare(&dir, &source).unwrap();
        fs::write(dir.join("old"), "{}").unwrap();
        prepare(&dir, &source).unwrap();
        assert!(dir.join("old").exists());
        let manifest = format!("{{\"version\":0,\"source\":\"{}\"}}", source.url());
        fs::write(dir.join(MANIFEST), manifest).unwrap();
        prepare(&dir, &source).unwrap();
        assert!(!dir.join("old").exists());
    }

    #[test]
    fn a_session_that_cannot_be_read_is_kept_with_why() {
        let session = Session {
            id: ID.to_string(),
            native_id: ID.to_string(),
            project: String::new(),
            path: PathBuf::from("/there/is/no/such/file"),
            size: 0,
            modified: SystemTime::UNIX_EPOCH,
        };
        let home = tempfile::tempdir().unwrap();
        let kept = summarize_one(&source(home.path()), &session);
        assert!(kept.error.is_some());
        assert!(kept.is_of(&session));
    }
}
