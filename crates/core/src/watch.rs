//! The watcher: one non-recursive inotify watch per folder the walk kept, debounced.
//!
//! A recursive watch would add every hidden tree back, and its own directory opens could overflow
//! the kernel's queue into a rescan that loops, as accent found. The news it hands on is only the
//! paths that changed, since the worker looks at the disk for what each one now is.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{EventKind, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};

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
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    dirs: HashSet<PathBuf>,
}

impl Watcher {
    /// A watcher of nothing yet, which hands its news to `on_news` on the debouncer's thread.
    // ponytail: the debouncer drops a create followed by a remove in one window as a file that
    // never was, so a photo saved over by a rename and deleted within 300 ms keeps its row until
    // the next walk. Accent's `watch::Kept` hands creates on as writes if that ever matters.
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
        let debouncer = new_debouncer(DEBOUNCE, None, handler)
            .map_err(|e| Error::Library(format!("the watcher: {e}")))?;
        Ok(Watcher {
            debouncer,
            dirs: HashSet::new(),
        })
    }

    /// Watch the folder `dir`, unless it is already watched.
    // ponytail: a watch inotify refuses (`fs.inotify.max_user_watches` spent) is logged, and its
    // folder heard of at the next walk. Accent falls back to polling if a library ever needs it.
    pub(crate) fn watch(&mut self, dir: &Path) {
        if self.dirs.insert(dir.to_path_buf())
            && let Err(e) = self.debouncer.watch(dir, RecursiveMode::NonRecursive)
        {
            tracing::warn!("watching {}: {e}", dir.display());
            self.dirs.remove(dir);
        }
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
