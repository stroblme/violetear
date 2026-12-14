//! A colibri library on a Nextcloud, or any WebDAV server, through a client of colibri's own.
//!
//! [`DavLibrary`] offers the reads and writes of `colibri_core::Library` and of colibri-api's
//! `RemoteLibrary`, so a window can hold any of them behind one type. The server's files and
//! sidecars stay the truth, and nothing but the sidecars `set_meta` writes is ever written there.
//! The index is the core's own SQLite file in `~/.cache/colibri/index/`, one per address, written
//! through the core's rows by a worker that walks the server (`walk`) and asks it again every
//! [`POLL`]. A photo's or a thumbnail's bytes go into colibri-api's etag cache, so the loupe and
//! the editor decode a local copy (`http` speaks to the server).

mod http;
pub mod login;
mod walk;

#[cfg(any(test, feature = "test-server"))]
pub mod test_server;
#[cfg(test)]
mod tests;

use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use colibri_api::transfer::{self, Cache};
use colibri_api::{Error, Result, ssh};
use colibri_core::fs::Etag;
use colibri_core::index::{Index, Timeline};
use colibri_core::stack::{self, Stack};
use colibri_core::{Event, Kind, Meta, Photo, Query, paths, sidecar, thumb};

use crate::http::Server;
use crate::walk::Sidecars;

/// How often the worker asks the server whether the library changed, one request when it has
/// not, since WebDAV tells a client of no change. The Nextcloud desktop client asks as often.
pub const POLL: Duration = Duration::from_secs(30);

pub struct DavLibrary {
    server: Arc<Server>,
    /// The caller's connection: the reads, and the rows `set_meta` writes.
    index: Mutex<Index>,
    cache: Cache,
    /// Dropped to stop the worker.
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl DavLibrary {
    /// Open the library whose root is at `url`, as `https://cloud.example/remote.php/dav/files/me/Photos`,
    /// logging in as `login` with `password`, a Nextcloud app password. Its index and copies go
    /// into colibri's cache dir, and its events arrive on the receiver as a local library's do.
    /// An address or a login the server refuses fails here.
    pub fn open(url: &str, login: &str, password: &str) -> Result<(DavLibrary, Receiver<Event>)> {
        DavLibrary::open_at(url, login, password, &paths::cache_dir())
    }

    /// [`open`](Self::open) with the index and the copies under `cache`, as a test keeps them.
    pub fn open_at(
        url: &str,
        login: &str,
        password: &str,
        cache: &Path,
    ) -> Result<(DavLibrary, Receiver<Event>)> {
        DavLibrary::open_with(url, login, password, cache, POLL)
    }

    /// [`open_at`](Self::open_at), asking the server again every `poll`.
    pub(crate) fn open_with(
        url: &str,
        login: &str,
        password: &str,
        cache: &Path,
        poll: Duration,
    ) -> Result<(DavLibrary, Receiver<Event>)> {
        let server = Arc::new(Server::new(url, login, password)?);
        let root = server.list("", 0)?;
        if !root.iter().any(|e| e.rel.is_empty() && e.folder) {
            return Err(Error::Refused(format!("{} is no folder", server.base)));
        }
        let key = ssh::hash_of(server.base.as_bytes());
        let db = cache.join("index").join(format!("{key}.db"));
        let index = Index::open_at(&db)?;
        (index.connection().execute_batch(walk::TABLES)).map_err(colibri_core::Error::from)?;
        let copies = Cache::open(cache.join("dav").join(&key), transfer::LIMIT)?;
        let (events, heard) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("colibri-dav".to_string())
            .spawn({
                let server = server.clone();
                move || {
                    let why = match catch_unwind(AssertUnwindSafe(|| {
                        work(&server, &db, &stopped, &events, poll)
                    })) {
                        Ok(Ok(())) => return,
                        Ok(Err(e)) => e.to_string(),
                        Err(panic) => (panic.downcast_ref::<&str>().copied())
                            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                            .unwrap_or("a panic")
                            .to_string(),
                    };
                    let _ = events.send(Event::WorkerGone(format!(
                        "indexing and watching the library stopped: {why}"
                    )));
                }
            })
            .map_err(|e| colibri_core::Error::io("the library worker", e))?;
        let library = DavLibrary {
            server,
            index: Mutex::new(index),
            cache: copies,
            stop: Some(stop),
            worker: Some(worker),
        };
        Ok((library, heard))
    }

    /// The address of the library's root, ending in `/`.
    pub fn root(&self) -> &str {
        &self.server.base
    }

    /// Every folder of the library, relative to the root, the root itself being `""`.
    pub fn folders(&self) -> Result<Vec<String>> {
        Ok(self.index().folders()?)
    }

    /// The photos directly in `folder` that `q` matches, by capture time and then name.
    pub fn photos(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        Ok(self.index().photos(folder, false, q)?)
    }

    /// The photos in `folder` and every folder below it that `q` matches, `""` searching the
    /// whole library.
    pub fn photos_under(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        Ok(self.index().photos(folder, true, q)?)
    }

    /// The photos [`photos_under`](Self::photos_under) answers as stacks, as a local library
    /// works them out.
    pub fn stacks_under(&self, folder: &str, q: &Query, burst_gap: Duration) -> Result<Vec<Stack>> {
        Ok(stack::stacks(self.photos_under(folder, q)?, burst_gap))
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it.
    pub fn timeline(&self, folder: &str, q: &Query) -> Result<Timeline> {
        Ok(self.index().timeline(folder, q)?)
    }

    /// Each photo in `folder` and below that `q` matches and that has a place, for a map.
    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        Ok(self.index().located(folder, q)?)
    }

    /// None, since the analysis pass does not run over WebDAV, whose photos it would download
    /// whole, so the window's banner of photos still to measure never shows.
    pub fn unanalysed(&self) -> Result<usize> {
        Ok(0)
    }

    /// Write `meta` into the sidecars of the photo at `rel` on the server and into its row, each
    /// sidecar written only where it is still at the etag it was read at, or where none is there
    /// yet, so one changed on the server meanwhile is refused as
    /// [`colibri_core::Error::ChangedOnDisk`].
    pub fn set_meta(&self, rel: &str, meta: &Meta) -> Result<()> {
        if self.index().photo_at(rel)?.is_none() {
            return Err(colibri_core::Error::NotFound(rel.to_string()).into());
        }
        let sidecars = Sidecars::new(&self.server, None);
        sidecar::write_to(Path::new(rel), meta, &sidecars)?;
        // The new etags go in with the row, so the walk that lists the folder for this write
        // finds the photo up to date.
        let stamp = sidecars.stamp(Path::new(rel));
        let mut index = self.index();
        index.set_meta(rel, meta, stamp)?;
        walk::set_stamp(&index, rel, stamp)
    }

    /// A local copy of a thumbnail of the photo at `rel`, `edge_px` pixels at most either way:
    /// Nextcloud's preview, or where the server makes none one made here from a copy of the photo.
    pub fn thumbnail(&self, rel: &str, edge_px: u32) -> Result<PathBuf> {
        let (etag, fileid) = self.known(rel)?;
        let name =
            |what: &str| ssh::hash_of(format!("{what}\0{rel}\0{etag}\0{edge_px}").as_bytes());
        if let Some(fileid) = fileid {
            let preview = (self.cache).get(&name("preview"), |into| {
                self.server.preview(fileid, edge_px, into)
            });
            match preview {
                Err(Error::Core(colibri_core::Error::NotFound(_))) => {}
                made => return made,
            }
        }
        if !matches!(Kind::of(Path::new(rel)), Some(Kind::Image)) {
            return Err(colibri_core::Error::Thumb(format!(
                "{rel}: the server makes no preview of it, and colibri no thumbnail of a RAW file or a video yet"
            ))
            .into());
        }
        let (copy, _) = self.read(rel)?;
        (self.cache).get(&format!("{}.png", name("thumbnail")), |into| {
            let png = thumb::png(&copy, edge_px)?;
            (into.write_all(&png))
                .map_err(|e| colibri_core::Error::Thumb(format!("{rel}: {e}")))?;
            Ok(())
        })
    }

    /// A local copy of the photo at `rel`, and the etag of the file it was fetched as, the
    /// server's etag hashed in place of the inode, since every write moves it as a save's rename
    /// gives a file a new inode.
    pub fn read(&self, rel: &str) -> Result<(PathBuf, Etag)> {
        let (etag, _) = self.known(rel)?;
        let photo = self.index().photo_at(rel)?;
        let photo = photo.ok_or_else(|| colibri_core::Error::NotFound(rel.to_string()))?;
        let key = ssh::hash_of(format!("{rel}\0{etag}").as_bytes());
        let name = match Path::new(rel).extension().and_then(|e| e.to_str()) {
            Some(ext) => format!("{key}.{ext}"),
            None => key,
        };
        let copy = (self.cache).get(&name, |into| self.server.download(rel, &etag, into))?;
        let hash = blake3::hash(etag.as_bytes());
        let ino = u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"));
        Ok((
            copy,
            Etag {
                mtime_ns: photo.mtime_ns,
                size: photo.size,
                ino,
            },
        ))
    }

    /// The etag and Nextcloud's id of the photo at `rel` as the last walk read them.
    fn known(&self, rel: &str) -> Result<(String, Option<i64>)> {
        let known = walk::file(&self.index(), rel)?;
        known.ok_or_else(|| colibri_core::Error::NotFound(rel.to_string()).into())
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        // A read that panicked leaves the connection as usable as before.
        self.index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Walk the library now on the caller's connection, as the worker does every poll.
    #[cfg(test)]
    pub(crate) fn walk(&self) -> Result<Option<walk::Walked>> {
        walk::walk(&self.server, &mut self.index())
    }
}

/// The names of the folders directly in the folder at `url`, by name, as a folder chooser lists
/// an account's folders one level at a time, since Nextcloud refuses a listing of every level.
pub fn list_folders(url: &str, login: &str, password: &str) -> Result<Vec<String>> {
    let server = Server::new(url, login, password)?;
    let mut names: Vec<String> = (server.list("", 1)?.into_iter())
        .filter(|e| e.folder && !e.rel.is_empty() && !e.rel.starts_with('.'))
        .map(|e| e.rel)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

impl Drop for DavLibrary {
    /// Stop the worker and wait for it, so nothing writes the index once the library is gone. A
    /// walk in progress runs to its end first.
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The worker's life: a walk, then another every `poll` until the library is dropped. A walk that
/// fails is tried again at the next poll, as a link that drops for a while comes back, while a
/// login the server refuses ends the worker.
fn work(
    server: &Server,
    db: &Path,
    stop: &Receiver<()>,
    events: &Sender<Event>,
    poll: Duration,
) -> Result<()> {
    let mut index = Index::open_at(db)?;
    let mut first = true;
    loop {
        match walk::walk(server, &mut index) {
            Ok(walked) => {
                if let Some(walked) = &walked {
                    let changed = walked.changed.iter().cloned().map(Event::Changed);
                    let removed = walked.removed.iter().cloned().map(Event::Removed);
                    for event in changed.chain(removed) {
                        let _ = events.send(event);
                    }
                }
                // A poll that finds the root's etag where it was says nothing.
                if walked.is_some() || first {
                    let _ = events.send(Event::Walked);
                }
                first = false;
            }
            Err(e @ (Error::Refused(_) | Error::Login(_))) => return Err(e),
            Err(e) => tracing::warn!("walking {}: {e}", server.base),
        }
        match stop.recv_timeout(poll) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return Ok(()),
        }
    }
}
