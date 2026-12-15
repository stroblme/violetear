//! The watcher: one non-recursive inotify watch per folder the walk kept, debounced.
//!
//! A recursive watch would add every hidden tree back, and its own directory opens could overflow
//! the kernel's queue into a rescan that loops, as accent found. The news it hands on is only the
//! paths that changed, since the worker looks at the disk for what each one now is.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::event::{DataChange, ModifyKind, RenameMode};
use notify::{Event, EventHandler, EventKind, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer_opt};

use crate::{Error, Result};

/// How long a path stays quiet before its news is handed on.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// What the watcher heard.
#[derive(Debug)]
pub(crate) enum News {
    /// These paths were made, changed, renamed or removed, each named once.
    Paths(Vec<PathBuf>),
    /// The kernel dropped news, so the whole library is to be walked again.
    Rescan,
}

/// Owns the debouncer, and dropping it stops the watching.
pub(crate) struct Watcher {
    debouncer: Debouncer<Kept<notify::RecommendedWatcher>, RecommendedCache>,
    dirs: HashSet<PathBuf>,
    /// Whether inotify refused a watch for want of budget, which is said once.
    starved: bool,
}

/// inotify with its creates and renames' targets handed to the debouncer as writes, after
/// accent's `watch::Kept`. The debouncer takes a remove after a create, or after a move in, for a
/// file that never was and drops both, while a create is also how a photo saved over by a rename
/// reaches it. A remove after a rename takes the rename's place, both its paths with it. As
/// writes the remove stands, and the rename's source keeps its own news, since only the paths
/// are handed on.
struct Kept<W>(W);

impl<W: notify::Watcher> notify::Watcher for Kept<W> {
    fn new<F: EventHandler>(mut handler: F, config: notify::Config) -> notify::Result<Self> {
        let written = move |mut event: notify::Result<Event>| {
            if let Ok(e) = &mut event
                && matches!(
                    e.kind,
                    EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To))
                )
            {
                e.kind = EventKind::Modify(ModifyKind::Data(DataChange::Any));
            }
            handler.handle_event(event);
        };
        W::new(written, config).map(Kept)
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        self.0.watch(path, mode)
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.0.unwatch(path)
    }

    fn kind() -> notify::WatcherKind {
        W::kind()
    }
}

impl Watcher {
    /// A watcher of nothing yet, which hands its news to `on_news` on the debouncer's thread.
    pub(crate) fn new(mut on_news: impl FnMut(News) + Send + 'static) -> Result<Watcher> {
        let handler = move |result: DebounceEventResult| match result {
            Ok(events) if events.iter().any(|e| e.need_rescan()) => on_news(News::Rescan),
            Ok(events) => {
                let mut seen = HashSet::new();
                // The walk's own reads open every folder and file, which inotify reports too.
                let paths: Vec<PathBuf> = (events.into_iter())
                    .filter(|e| !matches!(e.kind, EventKind::Access(_)))
                    .flat_map(|e| e.event.paths)
                    .filter(|p| seen.insert(p.clone()))
                    .collect();
                if !paths.is_empty() {
                    on_news(News::Paths(paths));
                }
            }
            Err(errors) => {
                for e in errors {
                    tracing::warn!("watching the library: {e}");
                }
            }
        };
        let debouncer = new_debouncer_opt(
            DEBOUNCE,
            None,
            handler,
            RecommendedCache::new(),
            notify::Config::default(),
        )
        .map_err(|e| Error::Library(format!("the watcher: {e}")))?;
        Ok(Watcher {
            debouncer,
            dirs: HashSet::new(),
            starved: false,
        })
    }

    /// Watch the folder `dir`, unless it is already watched, and whether inotify refused it for
    /// want of budget for the first time, as where `fs.inotify.max_user_watches` is spent, other
    /// programs' watches counted. Such a folder is heard of at the next walk.
    // ponytail: no fallback to polling as accent's, which swaps in a second debouncer and would
    // stat every photo every 2 s. Add it if a refused watch is ever more than rare.
    pub(crate) fn watch(&mut self, dir: &Path) -> bool {
        if !self.dirs.insert(dir.to_path_buf()) {
            return false;
        }
        let Err(e) = self.debouncer.watch(dir, RecursiveMode::NonRecursive) else {
            return false;
        };
        tracing::warn!("watching {}: {e}", dir.display());
        self.dirs.remove(dir);
        matches!(e.kind, notify::ErrorKind::MaxFilesWatch)
            && !std::mem::replace(&mut self.starved, true)
    }

    /// Stop watching the folder `dir` and every folder below it.
    pub(crate) fn unwatch(&mut self, dir: &Path) {
        let below: Vec<PathBuf> = (self.dirs.iter())
            .filter(|d| d.starts_with(dir))
            .cloned()
            .collect();
        for d in below {
            self.dirs.remove(&d);
            // A removed folder's watch went with it, which makes this fail.
            let _ = self.debouncer.unwatch(&d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::{self, Receiver};

    /// A watcher of `dir` and what it names, path by path.
    fn start(dir: &Path) -> (Watcher, Receiver<PathBuf>) {
        let (tx, rx) = mpsc::channel();
        let mut watcher = Watcher::new(move |news| {
            if let News::Paths(paths) = news {
                paths.into_iter().for_each(|p| tx.send(p).unwrap());
            }
        })
        .unwrap();
        watcher.watch(dir);
        (watcher, rx)
    }

    /// A photo saved over by a rename, moved in from outside the library or renamed, and deleted
    /// within one debounce window is named, or its row would outlive it: the debouncer takes a
    /// create, and a move in, followed by a remove for a file that never was, and a remove after
    /// a rename for the rename's whole news.
    #[test]
    fn a_photo_deleted_right_after_a_save_a_move_in_or_a_rename_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let (root, outside) = (dir.path().join("library"), dir.path().join("outside"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let root = root.canonicalize().unwrap();
        let (saved, moved, renamed) = (root.join("a.jpg"), root.join("b.jpg"), root.join("c.jpg"));
        for path in [&saved, &moved, &renamed, &outside.join("b.jpg")] {
            fs::write(path, "x").unwrap();
        }
        let (_watcher, named) = start(&root);

        crate::fs::write(&saved, b"y", None).unwrap();
        fs::remove_file(&saved).unwrap();
        fs::rename(outside.join("b.jpg"), &moved).unwrap();
        fs::remove_file(&moved).unwrap();
        fs::rename(&renamed, root.join("d.jpg")).unwrap();
        fs::remove_file(root.join("d.jpg")).unwrap();

        // The first news may wait on a loaded machine, and the rest comes close behind it.
        let first = named.recv_timeout(Duration::from_secs(10)).ok();
        let rest = std::iter::from_fn(|| named.recv_timeout(DEBOUNCE * 3).ok());
        let named: HashSet<PathBuf> = first.into_iter().chain(rest).collect();
        for path in [&saved, &moved, &renamed] {
            assert!(
                named.contains(path),
                "{} not named: {named:?}",
                path.display()
            );
        }
    }
}
