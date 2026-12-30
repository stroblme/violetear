//! A violetear library on a Nextcloud, or any WebDAV server, through a client of violetear's own.
//!
//! [`DavLibrary`] offers the reads and writes of `violetear_core::Library` and of violetear-api's
//! `RemoteLibrary`, so a window can hold any of them behind one type. The server's files and
//! sidecars stay the truth, and nothing but the sidecars `set_meta` writes, the journal of a batch
//! rename and the photos an import sends (`upload`) is ever written there, while `delete` deletes
//! photos with their sidecars and `rename` gives both new names (`moves`).
//! The index is the core's own SQLite file in `~/.cache/violetear/index/`, one per address, written
//! through the core's rows by a worker that walks the server (`walk`) and asks it again every
//! [`POLL`]. A photo's or a thumbnail's bytes go into violetear-api's etag cache, so the loupe and
//! the editor decode a local copy (`http` speaks to the server).

pub mod download;
mod http;
pub mod login;
mod moves;
mod upload;
mod walk;

#[cfg(any(test, feature = "test-server"))]
pub mod test_server;
#[cfg(test)]
mod tests;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use violetear_api::transfer::{self, Cache};
use violetear_api::{Error, Result, ssh};
use violetear_core::fs::Etag;
use violetear_core::index::{Index, Timeline};
use violetear_core::rename::{self, Plan, Report};
use violetear_core::{Coming, Event, Kind, Meta, Photo, Query, library, paths, sidecar, thumb};

use crate::http::{PREVIEWS, Server};
use crate::moves::Moves;
use crate::walk::Sidecars;

/// How often the worker asks the server whether the library changed, one request when it has
/// not, since WebDAV tells a client of no change. The Nextcloud desktop client asks as often.
pub const POLL: Duration = Duration::from_secs(30);

pub struct DavLibrary {
    server: Arc<Server>,
    /// What the worker's walk has yet to read, shared with it.
    coming: Arc<Mutex<Coming>>,
    /// The caller's connection: the reads, and the rows `set_meta` writes.
    index: Mutex<Index>,
    cache: Cache,
    /// Whether a delete goes into the server's trash bin (`Server::keeps_deleted`).
    trash: bool,
    /// Dropped to stop the worker, and sent on to have it walk at once.
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl DavLibrary {
    /// Open the library whose root is at `url`, as `https://cloud.example/remote.php/dav/files/me/Photos`,
    /// logging in as `login` with `password`, a Nextcloud app password. Its index and copies go
    /// into violetear's cache dir, and its events arrive on the receiver as a local library's do.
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
        (index.connection().execute_batch(walk::TABLES)).map_err(violetear_core::Error::from)?;
        let copies = Cache::open(cache.join("dav").join(&key), transfer::limit())?;
        let trash = server.keeps_deleted();
        let (events, heard) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        let coming = Arc::new(Mutex::new(Coming::default()));
        let worker = std::thread::Builder::new()
            .name("violetear-dav".to_string())
            .spawn({
                let (server, coming) = (server.clone(), coming.clone());
                move || {
                    library::report_end(&events, || {
                        work(&server, &db, &stopped, &events, poll, &coming)
                    })
                }
            })
            .map_err(|e| violetear_core::Error::io("the library worker", e))?;
        let library = DavLibrary {
            server,
            coming,
            index: Mutex::new(index),
            cache: copies,
            trash,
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

    /// Every tag the photos have, the one on most of them first.
    pub fn tags(&self) -> Result<Vec<String>> {
        Ok(self.index().tags()?)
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

    /// The photos at `rels` as the index holds them, but for those it has no row of.
    pub fn photos_at(&self, rels: &[String]) -> Result<Vec<Photo>> {
        Ok(self.index().photos_at(rels)?)
    }

    /// The paths alone of what [`photos_under`](Self::photos_under) finds in the whole library.
    pub fn rels(&self, q: &Query) -> Result<Vec<String>> {
        Ok(self.index().rels(q)?)
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it, or with a
    /// `burst_gap` how many stacks they make.
    pub fn timeline(
        &self,
        folder: &str,
        q: &Query,
        burst_gap: Option<Duration>,
    ) -> Result<Timeline> {
        Ok(self.index().timeline(folder, q, burst_gap)?)
    }

    /// Each photo in `folder` and below that `q` matches and that has a place, for a map.
    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        Ok(self.index().located(folder, q)?)
    }

    /// The photos the walk under way has listed and has yet to read, none between walks.
    pub fn coming(&self) -> Coming {
        lock(&self.coming).clone()
    }

    /// None, since the analysis pass does not run over WebDAV, whose photos it would download
    /// whole, so the window's banner of photos still to measure never shows.
    pub fn unanalysed(&self) -> Result<usize> {
        Ok(0)
    }

    /// Write `meta` into the sidecars of the photo at `rel` on the server and into its row, each
    /// sidecar written only where it is still at the etag it was read at, or where none is there
    /// yet, so one changed on the server meanwhile is refused as
    /// [`violetear_core::Error::ChangedOnDisk`].
    pub fn set_meta(&self, rel: &str, meta: &Meta) -> Result<()> {
        if self.index().photo_at(rel)?.is_none() {
            return Err(violetear_core::Error::NotFound(rel.to_string()).into());
        }
        let sidecars = Sidecars::to_write(&self.server);
        sidecar::write_to(Path::new(rel), meta, &sidecars)?;
        // The new etags go in with the row, so the walk that lists the folder for this write
        // finds the photo up to date.
        let stamp = sidecars.stamp(Path::new(rel));
        let mut index = self.index();
        index.set_meta(rel, meta, stamp)?;
        walk::set_stamp(&index, rel, stamp)
    }

    /// [`set_meta`](Self::set_meta) of what an edit changed, the fields that differ between
    /// `before` and `after`, over what the sidecars on the server read as now
    /// ([`sidecar::change_in`]). Answers what they and the row then hold.
    pub fn edit_meta(&self, rel: &str, before: &Meta, after: &Meta) -> Result<Meta> {
        if self.index().photo_at(rel)?.is_none() {
            return Err(violetear_core::Error::NotFound(rel.to_string()).into());
        }
        let sidecars = Sidecars::to_write(&self.server);
        let meta = sidecar::change_in(Path::new(rel), before, after, &sidecars)?;
        let stamp = sidecars.stamp(Path::new(rel));
        let mut index = self.index();
        index.set_meta(rel, &meta, stamp)?;
        walk::set_stamp(&index, rel, stamp)?;
        Ok(meta)
    }

    /// Whether [`delete`](Self::delete) puts the photos into the server's trash bin, from which
    /// they can be restored, as Nextcloud's does, where a plain WebDAV server deletes for good.
    pub fn keeps_deleted(&self) -> bool {
        self.trash
    }

    /// Delete the photos at `rels` on the server, each with its own sidecar and a RAW's Lightroom
    /// sidecar where it is the RAW's, answering each file by its path from the root with how its
    /// delete went. A path the index holds no photo at fails alone and sends nothing, as `""`
    /// would name the library's root. A photo that stays keeps its sidecars, and the worker walks
    /// at once, which finds them gone and tells the window.
    pub fn delete(&self, rels: &[String]) -> Result<Vec<(String, Result<()>)>> {
        let sidecars = Sidecars::new(&self.server, None);
        let mut done = Vec::new();
        for rel in rels {
            let known = (self.index().photo_at(rel).map_err(Error::from)).and_then(|photo| {
                photo.ok_or_else(|| violetear_core::Error::NotFound(rel.clone()).into())
            });
            // Looked for before the photo goes, as it decides whose the sidecar is.
            let lightroom =
                known.and_then(|_| Ok(sidecar::lightroom_in(Path::new(rel), &sidecars)?));
            let lightroom = match lightroom {
                Ok(lightroom) => lightroom,
                Err(e) => {
                    done.push((rel.clone(), Err(e)));
                    continue;
                }
            };
            let gone = self.server.delete(rel);
            let stays = gone.is_err();
            done.push((rel.clone(), gone));
            if stays {
                continue;
            }
            let own = sidecar::path_for(Path::new(rel))
                .to_string_lossy()
                .into_owned();
            match self.server.delete(&own) {
                // A photo without a sidecar of its own.
                Err(Error::Core(violetear_core::Error::NotFound(_))) => {}
                gone => done.push((own, gone)),
            }
            if let Some(lightroom) = lightroom {
                let lightroom = lightroom.to_string_lossy().into_owned();
                let gone = self.server.delete(&lightroom);
                done.push((lightroom, gone));
            }
        }
        self.walk_soon();
        Ok(done)
    }

    /// Plan renaming the photos at `rels` by `template` in their folders, against what the server
    /// lists now, every conflict found before anything moves.
    pub fn rename_plan(&self, rels: &[String], template: &str) -> Result<Plan> {
        let files = Moves::new(&self.server, Some(&self.index));
        Ok(rename::plan_in(Path::new(""), rels, template, &files)?)
    }

    /// Make `plan`'s renames on the server, as [`rename::run_in`] makes them, answering the report
    /// whose plan runs them back. The index follows at once, and the worker walks, which puts back
    /// what a link lost on the way left.
    pub fn rename(&self, plan: &Plan) -> Result<Report> {
        let mut renames = lock(&self.server.renames);
        let ran = rename::run_in(plan, &Moves::new(&self.server, None));
        *renames += 1;
        if ran.is_ok()
            && let Err(e) = walk::follow(&mut self.index(), &plan.moves)
        {
            tracing::warn!("the index follows a rename at the next walk: {e}");
        }
        drop(renames);
        self.walk_soon();
        Ok(ran?)
    }

    /// Have the worker walk at once.
    pub fn walk_soon(&self) {
        if let Some(stop) = &self.stop {
            let _ = stop.send(());
        }
    }

    /// A local copy of a thumbnail of the photo at `rel`, `edge_px` pixels at most either way:
    /// Nextcloud's preview, or where the server makes none one made here from a copy of the photo.
    pub fn thumbnail(&self, rel: &str, edge_px: u32) -> Result<PathBuf> {
        let (etag, fileid) = self.known(rel)?;
        let name = |what: &str| thumbnail_name(what, rel, &etag, edge_px);
        if let Some(fileid) = fileid {
            // What the server answered at this etag, a preview named for its kind or an empty
            // `.none` where it makes none, so a photo without one is asked for only once.
            let preview = name("preview");
            let answered = match self.answered(&preview) {
                Some(copy) => Ok(copy),
                None => self.cache.put(|into| {
                    let ext = self.server.preview(fileid, edge_px, into)?;
                    Ok(format!("{preview}.{}", ext.unwrap_or("none")))
                }),
            };
            match answered {
                Ok(copy) if copy.extension().is_some_and(|ext| ext != "none") => return Ok(copy),
                Ok(_) | Err(Error::Core(violetear_core::Error::NotFound(_))) => {}
                Err(e) => return Err(e),
            }
        }
        if !matches!(Kind::of(Path::new(rel)), Some(Kind::Image)) {
            return Err(violetear_core::Error::Thumb(format!(
                "{rel}: the server makes no preview of it, and violetear no thumbnail of a RAW file or a video yet"
            ))
            .into());
        }
        let (copy, _) = self.read(rel)?;
        (self.cache).get(&format!("{}.png", name("thumbnail")), |into| {
            let png = thumb::png(&copy, edge_px)?;
            (into.write_all(&png))
                .map_err(|e| violetear_core::Error::Thumb(format!("{rel}: {e}")))?;
            Ok(())
        })
    }

    /// The thumbnail [`thumbnail`](Self::thumbnail) answers where the cache holds it already, with
    /// nothing asked of the server.
    pub fn held_thumbnail(&self, rel: &str, edge_px: u32) -> Option<PathBuf> {
        let (etag, _) = self.known(rel).ok()?;
        let name = |what: &str| thumbnail_name(what, rel, &etag, edge_px);
        (self.answered(&name("preview")))
            .filter(|copy| copy.extension().is_some_and(|ext| ext != "none"))
            .or_else(|| self.cache.hit(&format!("{}.png", name("thumbnail"))))
    }

    /// What the server answered of the preview named `preview`, under the extension of each kind.
    fn answered(&self, preview: &str) -> Option<PathBuf> {
        (PREVIEWS.iter().map(|(_, ext)| *ext).chain(["none"]))
            .find_map(|ext| self.cache.hit(&format!("{preview}.{ext}")))
    }

    /// The copy of the photo at `rel` [`read`](Self::read) fetched as the last walk read it, where
    /// the cache holds it still, with nothing asked of the server.
    pub fn held_file(&self, rel: &str) -> Option<PathBuf> {
        let (etag, _) = self.known(rel).ok()?;
        self.cache.hit(&file_name(rel, &etag))
    }

    /// A local copy of the photo at `rel`, and the etag of the file it was fetched as, the
    /// server's etag hashed in place of the inode, since every write moves it as a save's rename
    /// gives a file a new inode.
    pub fn read(&self, rel: &str) -> Result<(PathBuf, Etag)> {
        let (etag, _) = self.known(rel)?;
        let photo = self.index().photo_at(rel)?;
        let photo = photo.ok_or_else(|| violetear_core::Error::NotFound(rel.to_string()))?;
        let name = file_name(rel, &etag);
        let listed = (photo.size, photo.mtime_ns);
        let copy =
            (self.cache).get(&name, |into| self.server.download(rel, &etag, listed, into))?;
        let ino = u64::from_le_bytes(walk::hash8(etag.as_bytes()));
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
        known.ok_or_else(|| violetear_core::Error::NotFound(rel.to_string()).into())
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        lock(&self.index)
    }

    /// Walk the library now on the caller's connection, as the worker does every poll, and
    /// answer what it told of, `None` where the root's etag had not moved.
    #[cfg(test)]
    pub(crate) fn walk(&self) -> Result<Option<walk::Walked>> {
        let walked = std::cell::RefCell::new(walk::Walked::default());
        let tell = |e| match e {
            Event::Changed(rel) => walked.borrow_mut().changed.push(rel),
            Event::Removed(rel) => walked.borrow_mut().removed.push(rel),
            _ => {}
        };
        let listed = walk::walk(&self.server, &mut self.index(), false, &tell, &self.coming)?;
        Ok(listed.then(|| walked.into_inner()))
    }
}

/// `mutex`'s guard, as a holder that panicked leaves what it guards as usable as before.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
    /// walk in progress ends with the requests it has in flight, and the next one goes on from
    /// what it wrote.
    fn drop(&mut self) {
        self.server.stop();
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The worker's life: a walk, then another every `poll`, or at once where `stop` says so, until
/// the library is dropped. A walk that fails is tried again at the next poll, as a link that drops
/// for a while comes back, while a login the server refuses ends the worker. A walk tells of the
/// rows it writes as it writes them.
fn work(
    server: &Server,
    db: &Path,
    stop: &Receiver<()>,
    events: &Sender<Event>,
    poll: Duration,
    coming: &Mutex<Coming>,
) -> Result<()> {
    let mut index = Index::open_at(db)?;
    let mut first = true;
    loop {
        let tell = |e| {
            let _ = events.send(e);
        };
        let walked = walk::walk(server, &mut index, first, &tell, coming);
        // What a walk cut short had yet to read comes at the next one.
        *lock(coming) = Coming::default();
        match walked {
            Ok(listed) => {
                // A poll that finds the root's etag where it was says nothing.
                if listed || first {
                    let _ = events.send(Event::Walked);
                }
                first = false;
            }
            Err(_) if server.stopped() => return Ok(()),
            Err(e @ (Error::Refused(_) | Error::Login(_))) => return Err(e),
            Err(e) => tracing::warn!("walking {}: {e}", server.base),
        }
        match stop.recv_timeout(poll) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// What the cache calls its copy of a thumbnail of the photo at `rel` as it was at `etag`, `what`
/// saying who made it.
fn thumbnail_name(what: &str, rel: &str, etag: &str, edge_px: u32) -> String {
    ssh::hash_of(format!("{what}\0{rel}\0{etag}\0{edge_px}").as_bytes())
}

/// What the cache calls its copy of the photo at `rel` as it was at `etag`.
fn file_name(rel: &str, etag: &str) -> String {
    transfer::named(format!("{rel}\0{etag}").as_bytes(), Path::new(rel))
}
