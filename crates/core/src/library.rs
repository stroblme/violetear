//! A library: a root folder of photos, the index of what its files and sidecars say, and the
//! worker that keeps the index current.
//!
//! As accent's vault, one worker thread walks and watches the library and writes the index, and
//! reports through [`Event`]s, so the window never waits on the disk.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use crate::photo::{Meta, Photo};
use crate::query::Query;
use crate::{Error, Result};

/// What the worker reports, with paths relative to the library root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The walk over the whole library has finished.
    Walked,
    /// A photo or its sidecar changed, or a photo appeared.
    Changed(String),
    Removed(String),
    /// The worker ended by a panic, and why: nothing indexes or watches the library until it is
    /// opened again.
    WorkerGone(String),
}

/// What the worker is asked to do. The walk, the watcher and the index writes bring theirs.
enum Msg {}

pub struct Library {
    root: PathBuf,
    /// Closed on drop, which ends the worker.
    inbox: Option<Sender<Msg>>,
    worker: Option<JoinHandle<()>>,
}

impl Library {
    /// Open the library at `root` and start its worker, whose events arrive on the receiver.
    pub fn open(root: &Path) -> Result<(Library, Receiver<Event>)> {
        let (events, heard) = mpsc::channel();
        let (inbox, asked) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("colibri-library".to_string())
            .spawn(move || {
                if let Err(panic) = catch_unwind(AssertUnwindSafe(|| work(&asked, &events))) {
                    let why = panic
                        .downcast_ref::<&str>()
                        .copied()
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                        .unwrap_or("a panic");
                    let _ = events.send(Event::WorkerGone(format!(
                        "indexing and watching the library stopped: {why}"
                    )));
                }
            })
            .map_err(|e| Error::io("the library worker", e))?;
        let library = Library {
            root: root.to_path_buf(),
            inbox: Some(inbox),
            worker: Some(worker),
        };
        Ok((library, heard))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every folder of the library, relative to the root, the root itself being `""`.
    pub fn folders(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// The photos directly in `folder` that `q` matches.
    pub fn photos(&self, _folder: &str, _q: &Query) -> Result<Vec<Photo>> {
        Ok(Vec::new())
    }

    /// Write `meta` into the sidecar of the photo at `rel` and into the index.
    pub fn set_meta(&self, _rel: &str, _meta: &Meta) -> Result<()> {
        Ok(())
    }
}

impl Drop for Library {
    /// Close the inbox and wait for the worker, so nothing writes the index once the library is
    /// gone.
    fn drop(&mut self) {
        drop(self.inbox.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The worker's life: the walk, then whatever it is asked until the inbox closes.
fn work(asked: &Receiver<Msg>, events: &Sender<Event>) {
    // ponytail: there is no walk yet, so the library is walked at once.
    let _ = events.send(Event::Walked);
    // Nothing can be asked yet, so this returns as the inbox closes.
    let _ = asked.recv();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_walks_and_ends_with_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let (library, events) = Library::open(dir.path()).unwrap();
        let first = events.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(first, Ok(Event::Walked));
        drop(library);
        assert!(events.recv().is_err(), "the worker is gone with its sender");
    }
}
