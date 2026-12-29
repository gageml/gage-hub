//! Hearing what changed in a source as it changes.
//!
//! The directories of the sources are watched, and a change there has the
//! connector look at what changed, at once and at nothing else. To look
//! through all of a source takes longer the more sessions it has, and an
//! agent at work changes something many times a second.
//!
//! A watch can miss a change: the system drops what comes too fast, and
//! says nothing of what another computer wrote to a shared disk. So the
//! connector also looks through all of its sources now and then, and through
//! one that is not watched every few seconds.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// Watches for as long as it is kept.
pub struct Watch {
    _watcher: RecommendedWatcher,
}

/// The most paths that are kept. With more, it is only known that something
/// changed. They are not taken while the copying is paused.
const MAX_PATHS: usize = 1000;

/// What changed in the directories that are watched.
#[derive(Debug, Default)]
pub struct Changes(Mutex<Kept>);

#[derive(Debug, Default)]
struct Kept {
    /// Whether it was told that something changed, and not yet heard.
    is_told: bool,
    taken: Taken,
    directories: Vec<Directory>,
}

#[derive(Debug)]
struct Directory {
    path: PathBuf,
    /// Where it is once every link on the way is followed, which is how
    /// some systems name what is in it.
    real: PathBuf,
    /// Whether all that changes in it is heard of. Where the system limits
    /// how much is watched, it can be only a part.
    is_watched: bool,
}

/// What changed since it was last asked.
#[derive(Debug, Default, PartialEq)]
pub struct Taken {
    /// Whether something changed that has no path here.
    pub is_unknown: bool,
    /// What changed, by the name of the directory that is watched.
    pub paths: HashSet<PathBuf>,
}

impl Changes {
    /// What changed since the last call.
    pub fn take(&self) -> Taken {
        std::mem::take(&mut self.kept().taken)
    }

    /// Have the next change be told again.
    pub fn heard(&self) {
        self.kept().is_told = false;
    }

    /// Whether all that changes in `directory` is heard of.
    pub fn is_watched(&self, directory: &Path) -> bool {
        let kept = self.kept();
        let mut directories = kept.directories.iter();
        directories.any(|dir| dir.is_watched && dir.path == directory)
    }

    fn add_directory(&self, directory: &Path, is_watched: bool) {
        let real = directory.canonicalize();
        self.kept().directories.push(Directory {
            path: directory.to_path_buf(),
            real: real.unwrap_or_else(|_| directory.to_path_buf()),
            is_watched,
        });
    }

    /// Keep what `event` says changed. Returns whether that is to be told.
    fn add(&self, event: notify::Result<Event>) -> bool {
        let mut kept = self.kept();
        match event {
            // A read of a file is not a change to it.
            Ok(event) if event.kind.is_access() && !event.need_rescan() => return false,
            Ok(event) if !event.need_rescan() && !event.paths.is_empty() => {
                let is_moved = matches!(
                    event.kind,
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                );
                for path in &event.paths {
                    kept.add(path);
                    // One that is made again in its place is not watched.
                    if is_moved {
                        for dir in &mut kept.directories {
                            let is_gone = dir.path.starts_with(path) || dir.real.starts_with(path);
                            dir.is_watched &= !is_gone;
                        }
                    }
                }
            }
            _ => kept.taken.is_unknown = true,
        }
        !std::mem::replace(&mut kept.is_told, true)
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn watching(directory: &Path) -> Self {
        let changes = Self::default();
        changes.add_directory(directory, true);
        changes
    }

    #[cfg(test)]
    pub fn change(&self, path: &Path) {
        self.kept().add(path);
    }
}

impl Kept {
    fn add(&mut self, path: &Path) {
        let named = self.directories.iter().find_map(|dir| {
            let within = path.strip_prefix(&dir.path);
            let within = within.or_else(|_| path.strip_prefix(&dir.real));
            // To join an empty path would end it with a separator.
            within
                .ok()
                .map(|within| match within.as_os_str().is_empty() {
                    true => dir.path.clone(),
                    false => dir.path.join(within),
                })
        });
        match named {
            Some(path) if self.taken.paths.len() < MAX_PATHS => {
                self.taken.paths.insert(path);
            }
            _ => self.taken.is_unknown = true,
        }
    }
}

/// Watch `directories`, and all under them, and call `changed` when
/// something there changes, which `changes` then has. Nothing more is told
/// until that is [`heard`](Changes::heard): an agent writes a line in more
/// than one step, and each step is a change.
///
/// `None` is a computer where nothing can be watched. A directory that is
/// not there, or that cannot be watched, is passed over, and one that can
/// be in part is, though it does not count as watched.
pub fn start(
    directories: &[PathBuf],
    changes: &Arc<Changes>,
    changed: impl Fn() + Send + 'static,
) -> Option<Watch> {
    let heard = {
        let changes = Arc::clone(changes);
        move |event| {
            if changes.add(event) {
                changed();
            }
        }
    };
    let mut watcher = notify::recommended_watcher(heard).ok()?;
    let mut is_any = false;
    for directory in directories {
        let is_watched = watcher.watch(directory, RecursiveMode::Recursive).is_ok();
        changes.add_directory(directory, is_watched);
        is_any |= is_watched || directory.exists();
    }
    is_any.then_some(Watch { _watcher: watcher })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    use notify::event::{AccessKind, Flag, RemoveKind};

    use super::*;

    #[test]
    fn a_change_is_told_once_until_it_is_heard() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("project");
        fs::create_dir(&nested).unwrap();
        let changes = Arc::new(Changes::default());
        let (tell, heard) = mpsc::channel();
        let watch = start(&[dir.path().to_path_buf()], &changes, move || {
            tell.send(()).unwrap()
        });
        let Some(_watch) = watch else {
            // Nothing can be watched here, which the connector allows for.
            return;
        };
        let wait = Duration::from_secs(5);
        let file = nested.join("session.jsonl");
        fs::write(&file, "one\n").unwrap();
        heard.recv_timeout(wait).unwrap();
        fs::write(&file, "one\ntwo\n").unwrap();
        assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(changes.take().paths.contains(&file));

        changes.heard();
        fs::write(&file, "one\ntwo\nthree\n").unwrap();
        heard.recv_timeout(wait).unwrap();
        assert!(changes.take().paths.contains(&file));
    }

    #[test]
    fn what_has_no_path_that_is_known_is_unknown() {
        let root = Path::new("/watched");
        let changes = Changes::watching(root);
        let file = root.join("p/a.jsonl");
        let modify = || Event::new(EventKind::Any).add_path(file.clone());
        assert!(changes.add(Ok(modify())));
        assert!(!changes.add(Ok(modify())));
        let taken = changes.take();
        assert_eq!((taken.is_unknown, taken.paths.len()), (false, 1));
        assert_eq!(changes.take(), Taken::default());

        let read = Event::new(EventKind::Access(AccessKind::Read)).add_path(file.clone());
        assert!(!changes.add(Ok(read)));
        assert_eq!(changes.take(), Taken::default());

        let elsewhere = Event::new(EventKind::Any).add_path(PathBuf::from("/other"));
        let dropped = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        let failed = Err(notify::Error::generic("no"));
        for event in [Ok(elsewhere), Ok(dropped), failed] {
            changes.add(event);
            assert!(changes.take().is_unknown);
        }

        for i in 0..=MAX_PATHS {
            changes.change(&root.join(i.to_string()));
        }
        let taken = changes.take();
        assert_eq!((taken.is_unknown, taken.paths.len()), (true, MAX_PATHS));
    }

    #[test]
    fn a_directory_that_was_removed_is_no_longer_watched() {
        let root = Path::new("/top/watched");
        let changes = Changes::watching(root);
        let remove = |path: &Path| {
            let event = Event::new(EventKind::Remove(RemoveKind::Any));
            changes.add(Ok(event.add_path(path.to_path_buf())));
        };
        remove(&root.join("p"));
        assert!(changes.is_watched(root));
        remove(root);
        assert!(!changes.is_watched(root));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_is_named_by_the_directory_as_it_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let changes = Changes::watching(&link);
        changes.change(&real.join("a"));
        changes.change(&real);
        let expected = HashSet::from([link.join("a"), link.clone()]);
        assert_eq!(changes.take().paths, expected);
    }
}
