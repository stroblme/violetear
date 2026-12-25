//! A library: a root folder of photos, the index of what its files and sidecars say, and the
//! worker that keeps the index current.
//!
//! As accent's vault, one worker thread walks and watches the library and writes the index, and
//! reports through [`Event`]s, so the window never waits on the disk. It paints from the stored
//! index while the walk runs, and the reads it asks for run on its own thread through a
//! connection of the library's own.
//!
//! Once a walk is done the worker measures each rendered photo it has not measured at its mtime
//! (`quality`), a small batch at a time between the watcher's news, and with content search on
//! makes the vector of each photo the store knows none of (`content`), and between those batches
//! the vectors of the words it suggests tags by.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, UnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[cfg(feature = "content")]
use crate::content::{Model, Pass};
use crate::fs::Etag;
use crate::index::{self, Index, Lacking, Timeline, Vector};
use crate::photo::{Gps, Kind, Meta, Photo};
use crate::quality::{self, Measures, Suspect, Thresholds};
use crate::query::{Query, Term};
use crate::similar::{self, Alike};
use crate::walk::{self, Walked};
use crate::watch::{News, Watcher};
use crate::{Error, Result, paths, sidecar};
#[cfg(not(feature = "content"))]
use no_content::{Model, Pass};

/// What the worker reports, with paths relative to the library root.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
    /// The walk over the whole library has finished.
    Walked,
    /// A photo or its sidecar changed, or a photo appeared.
    Changed(String),
    Removed(String),
    /// A folder was made or removed, which no photo's news tells of where it is empty, so the
    /// folders are to be listed again.
    Folders,
    /// inotify refused to watch a folder for want of budget (`fs.inotify.max_user_watches`), so
    /// such a folder's changes are heard of only at the next walk. Said once a worker.
    Unwatched,
    /// The analysis pass is done with `measured` photos, each counted once, so their hashes and
    /// quality scores are in the index and the duplicate, similar and quality views can be asked
    /// again, and with content search on so are their vectors, for a listing with a `shows:`. It
    /// has `left` more to look at, none once it is done, which a batch of none says where it
    /// stopped short of the photos it said were left. With `vectors_only` no photo of the batch got
    /// new measures, so the similar and quality views have nothing to ask again for.
    Analysed {
        measured: usize,
        left: usize,
        #[serde(default)]
        vectors_only: bool,
    },
    /// The worker ended by an error or a panic, and why: nothing indexes or watches the library
    /// until it is opened again.
    WorkerGone(String),
    /// The open put back this many photos of a batch rename whose process stopped on its way
    /// (`rename::recover`).
    PutBack(usize),
}

/// What stands in for content search's model in a build without it, where none can be opened, so
/// [`Library::set_content`] takes nothing but `None` there.
#[cfg(not(feature = "content"))]
mod no_content {
    use super::{Arc, Result, Vector};

    pub enum Model {}
    pub struct Pass;

    impl Model {
        pub fn id(&self) -> &str {
            match *self {}
        }

        pub fn text(&self, _words: &str) -> Result<Vector> {
            match *self {}
        }

        pub fn image(&self, _photo: &image::RgbaImage) -> Result<Vector> {
            match *self {}
        }

        pub fn pass(self: &Arc<Self>) -> Pass {
            match **self {}
        }
    }
}

/// A model and the store of the vectors it made ([`index::content_path_in`]).
type Content = (Arc<Model>, PathBuf);

/// Photos the analysis pass looks at between two looks at the worker's inbox, so a stop or the
/// watcher's news waits for a few decodes at most.
const ANALYSE_BATCH: usize = 16;

/// The analysis pass's threads, each holding a whole decoded photo, about 72 MB for a 24 MP
/// JPEG, so four keep its memory bounded and leave the other cores to the window.
const ANALYSE_THREADS: usize = 4;

/// Words the pass makes the vectors of after each batch of photos, about a second's work on a busy
/// machine, so neither waits long for the other.
#[cfg(feature = "content")]
const WORD_BATCH: usize = 8;

/// What the worker is asked to do.
enum Msg {
    News(News),
    /// The library is stopped or gone, which wakes a worker waiting for news. The watcher holds
    /// a sender too, so the inbox never closes by itself.
    Stop,
    /// Walk the whole library again, as asked for by [`Library::rescan`].
    Rescan,
    /// Take up content search or let go of it, as asked for by [`Library::set_content`].
    Content(Option<Content>),
}

pub struct Library {
    root: PathBuf,
    /// The caller's connection: the reads, and the rows [`Library::set_meta`] writes, shared with
    /// the watch of a loose folder, whose index in memory no other connection reaches.
    index: Arc<Mutex<Index>>,
    /// Held across a whole [`Library::set_meta`], so two writes of one photo never cross between
    /// its sidecar and its row, while the reads go on beside a slow disk's fsync.
    writing: Mutex<()>,
    /// The cache dir the index lies in and content search's store too, `None` for a loose folder,
    /// which keeps content search off.
    cache: Option<PathBuf>,
    /// Content search's model while it is on.
    content: Mutex<Option<Arc<Model>>>,
    inbox: Sender<Msg>,
    /// Set as the library stops, so its worker ends at the next folder or batch it takes up.
    stop: Arc<AtomicBool>,
}

impl Library {
    /// Open the library at `root`, its index in colibri's cache dir, and start its worker, whose
    /// events arrive on the receiver.
    pub fn open(root: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_at(root, &paths::cache_dir())
    }

    /// [`open`](Self::open) with the index under `cache` in place of colibri's cache dir, as a
    /// test or a drill keeps it.
    pub fn open_at(root: &Path, cache: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_with(root, cache, true)
    }

    /// [`open_at`](Self::open_at) with neither the watcher nor the analysis pass, as the phone
    /// opens a library, since inotify loses events on Android's shared storage and the pass
    /// decodes four whole photos at once. The worker walks it at once and again at each
    /// [`rescan`](Self::rescan).
    pub fn open_unwatched_at(root: &Path, cache: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_with(root, cache, false)
    }

    fn open_with(root: &Path, cache: &Path, watched: bool) -> Result<(Library, Receiver<Event>)> {
        let db = index::path_in(cache, root)?;
        // Made here, so a read right after the open finds the tables.
        let index = Index::open_at(&db)?;
        let (events, heard) = mpsc::channel();
        let (inbox, asked) = mpsc::channel();
        let news = inbox.clone();
        let worker_root = root.to_path_buf();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::Builder::new()
            .name("colibri-library".to_string())
            .spawn(move || {
                report_end(&events, || {
                    match work(&worker_root, &db, news, &asked, &events, &stopped, watched) {
                        Err(Error::Cancelled) => Ok(()),
                        ended => ended,
                    }
                })
            })
            .map_err(|e| Error::io("the library worker", e))?;
        let library = Library {
            root: root.to_path_buf(),
            index: Arc::new(Mutex::new(index)),
            writing: Mutex::default(),
            cache: Some(cache.to_path_buf()),
            content: Mutex::default(),
            inbox,
            stop,
        };
        Ok((library, heard))
    }

    /// Open the library at `root` for one command, its index brought up to date by a walk on the
    /// caller's thread, with no worker to watch it or to run the analysis pass, so it is let go
    /// of at once.
    pub fn open_once(root: &Path) -> Result<Library> {
        Library::open_once_at(root, &paths::cache_dir())
    }

    /// [`open_once`](Self::open_once) with the index under `cache`, as [`open_at`](Self::open_at)
    /// keeps it.
    pub fn open_once_at(root: &Path, cache: &Path) -> Result<Library> {
        let mut index = Index::open_at(&index::path_in(cache, root)?)?;
        let stop = AtomicBool::new(false);
        walk::walk(&mut index, root, "", &mut |_| {}, &stop)?;
        Ok(Library {
            root: root.to_path_buf(),
            index: Arc::new(Mutex::new(index)),
            writing: Mutex::default(),
            cache: Some(cache.to_path_buf()),
            content: Mutex::default(),
            // Nothing hears it, so the drop's `Stop` goes nowhere.
            inbox: mpsc::channel().0,
            stop: Arc::new(stop),
        })
    }

    /// The photos directly in the folder `dir`, and none of its subfolders', read as a library of
    /// their own into an index held in memory, as a window with no library shows a file and steps
    /// through its folder (user decision 2026-12-19). Nothing but their sidecars is written, so
    /// the folder never becomes a library. A thread of its own watches the folder, not its
    /// subfolders, and brings in what another tool changes there, whose events arrive on the
    /// receiver after the listing's [`Event::Walked`].
    pub fn loose(dir: &Path) -> Result<(Library, Receiver<Event>)> {
        // SQLite's name for a database held in memory, which no other connection shares.
        let index = Arc::new(Mutex::new(Index::open_at(Path::new(":memory:"))?));
        let (events, heard) = mpsc::channel();
        let (inbox, asked) = mpsc::channel();
        let news = inbox.clone();
        // Watched before the listing, so a photo landing meanwhile is heard of.
        let mut watcher = Watcher::new(move |n| {
            let _ = news.send(Msg::News(n));
        })?;
        if watcher.watch(dir) {
            let _ = events.send(Event::Unwatched);
        }
        let mut listed = index.lock().unwrap_or_else(PoisonError::into_inner);
        walk::sync(&mut listed, dir, &own_photos(dir)?, &AtomicBool::new(false))?;
        drop(listed);
        let _ = events.send(Event::Walked);
        let (root, shared) = (dir.to_path_buf(), index.clone());
        std::thread::Builder::new()
            .name("colibri-loose".to_string())
            .spawn(move || {
                let _watching = watcher;
                // Until the library's `Stop`, as the watcher holds a sender too. A rescan lists the
                // folder again as dropped news does, and ends as a library's walk does.
                while let Ok(msg) = asked.recv() {
                    let (news, asked_for) = match msg {
                        Msg::News(news) => (news, false),
                        Msg::Rescan => (News::Rescan, true),
                        Msg::Content(_) => continue,
                        Msg::Stop => break,
                    };
                    match take_loose(&shared, &root, news) {
                        Ok(walked) => report(&events, walked),
                        Err(e) => tracing::warn!("indexing {}: {e}", root.display()),
                    }
                    if asked_for {
                        let _ = events.send(Event::Walked);
                    }
                }
            })
            .map_err(|e| Error::io("the loose folder's watch", e))?;
        let library = Library {
            root: dir.to_path_buf(),
            index,
            writing: Mutex::default(),
            cache: None,
            content: Mutex::default(),
            inbox,
            stop: Arc::default(),
        };
        Ok((library, heard))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // ponytail: the reads run on the caller's thread, the window's main loop. Move them to a
    // thread of their own if a 50k-photo query ever takes longer than a frame.

    /// Every folder of the library, relative to the root, the root itself being `""`.
    pub fn folders(&self) -> Result<Vec<String>> {
        self.index().folders()
    }

    /// The photos directly in `folder` that `q` matches, by capture time and then name.
    pub fn photos(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        self.index_for(q)?.photos(folder, false, q)
    }

    /// The photos in `folder` and every folder below it that `q` matches, `""` searching the
    /// whole library.
    pub fn photos_under(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        self.index_for(q)?.photos(folder, true, q)
    }

    /// The photo at `rel` as the index holds it, `None` where it has no row.
    pub fn photo_at(&self, rel: &str) -> Result<Option<Photo>> {
        self.index().photo_at(rel)
    }

    /// Whether the library has a photo of `size` bytes taken at `taken`, in milliseconds by the
    /// camera's clock, wherever it lies and whatever it is named ([`Index::holds`]).
    pub fn holds(&self, size: u64, taken: i64) -> Result<bool> {
        self.index().holds(size, taken)
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it, `""`
    /// being the whole library, and how many have no capture time.
    pub fn timeline(&self, folder: &str, q: &Query) -> Result<Timeline> {
        self.index_for(q)?.timeline(folder, q)
    }

    /// The photos in `folder` and every folder below it that `q` matches and that the analysis
    /// pass found blurred or badly exposed by `limits`, by capture time, name and folder. Nothing
    /// is rejected by it, which is the user's call through [`set_meta`](Self::set_meta).
    pub fn quality_suspects(
        &self,
        folder: &str,
        q: &Query,
        limits: &Thresholds,
    ) -> Result<Vec<Suspect>> {
        self.index_for(q)?.suspects(folder, q, limits)
    }

    /// How many photos the analysis pass has yet to measure, so a window can show its progress
    /// and tell its end, which no event marks.
    pub fn unanalysed(&self) -> Result<usize> {
        self.index().unanalysed_count()
    }

    /// Each photo in `folder` and every folder below it that `q` matches and that has a place,
    /// as its path, latitude and longitude, for a map. A sidecar's place goes before the EXIF's.
    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        self.index_for(q)?.located(folder, q)
    }

    /// The groups of files in the library that hold the same bytes, newest first. It reads each
    /// file that shares its size with another and whose hash the index does not keep from an
    /// earlier find at its size and mtime, so a window calls it off its main thread. The index is
    /// let go while the files are read.
    pub fn duplicates(&self) -> Result<Vec<Vec<String>>> {
        let mut files = self.index().same_size()?;
        let kept: Vec<bool> = files.iter().map(|f| f.hash.is_some()).collect();
        similar::hash(&self.root, &mut files);
        let read: Vec<_> = (files.iter().zip(kept))
            .filter(|(file, kept)| !kept && file.hash.is_some())
            .map(|(file, _)| file)
            .collect();
        self.index().put_hashes(&read)?;
        Ok(similar::duplicates(files))
    }

    /// The groups of photos whose pHashes lie at most `max_distance` bits apart, linked through
    /// any chain of such pairs, newest first. Only the photos the analysis pass has measured and
    /// `q` matches take part, so RAW and video never do, and a photo left out links no group. It
    /// compares every pair, so a window calls it off its main thread.
    pub fn similar(&self, max_distance: u32, q: &Query) -> Result<Vec<Vec<Alike>>> {
        let hashed = self.index_for(q)?.hashes(q)?;
        let hashes: Vec<u64> = hashed.iter().map(|(_, hash)| *hash).collect();
        let groups = similar::groups(&hashes, max_distance);
        Ok((groups.into_iter())
            .map(|group| {
                (group.into_iter())
                    .map(|(at, distance)| Alike {
                        rel: hashed[at].0.clone(),
                        distance,
                    })
                    .collect()
            })
            .collect())
    }

    /// Write `meta` into the sidecars of the photo at `rel` and into the index, so the next read
    /// shows it without waiting for the watcher, whose news of the sidecars then finds the row up
    /// to date. Where a RAW's own sidecar was written and Lightroom's then failed, the row waits
    /// for that news, as does a photo renamed a moment ago, which has no row until then. The index
    /// is not held while the sidecars are written, so a read never waits for their fsync.
    // ponytail: on the caller's thread, so a walk's batch in progress holds it up to one
    // transaction. A message to the worker would hold it up to the whole walk.
    pub fn set_meta(&self, rel: &str, meta: &Meta) -> Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.root.join(rel);
        // The disk decides, since the index hears of a rename only from the watcher, and a photo
        // gone from the disk never gets a sidecar.
        let listed = rel_of(&self.root, &path).is_some() && Kind::of(&path).is_some();
        if !listed || !path.is_file() {
            return Err(Error::NotFound(rel.to_string()));
        }
        sidecar::write(&path, meta)?;
        self.index().set_meta(rel, meta, walk::xmp_stamp(&path))
    }

    /// [`set_meta`](Self::set_meta) of what an edit changed, the fields that differ between
    /// `before` and `after`, over what the sidecars read as now ([`sidecar::change`]), so another
    /// tool's change to any other field stays. Answers what the sidecars and the row then hold.
    pub fn edit_meta(&self, rel: &str, before: &Meta, after: &Meta) -> Result<Meta> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.root.join(rel);
        let listed = rel_of(&self.root, &path).is_some() && Kind::of(&path).is_some();
        if !listed || !path.is_file() {
            return Err(Error::NotFound(rel.to_string()));
        }
        let meta = sidecar::change(&path, before, after)?;
        self.index().set_meta(rel, &meta, walk::xmp_stamp(&path))?;
        Ok(meta)
    }

    /// Write each place `planned` (`geotag::plan`) into its photo's sidecar and row through
    /// [`edit_meta`](Self::edit_meta), leaving a photo that has a place already, from its sidecar or
    /// its EXIF, as it is unless `replace`. Answers the paths written and those that failed with
    /// why, each in order, as a photo it cannot write does not hold up the others.
    pub fn geotag(
        &self,
        planned: &[(String, Option<Gps>)],
        replace: bool,
    ) -> (Vec<String>, Vec<(String, Error)>) {
        let (mut written, mut failed) = (Vec::new(), Vec::new());
        for (rel, gps) in planned {
            let Some(gps) = gps else {
                continue;
            };
            match self.place(rel, *gps, replace) {
                Ok(true) => written.push(rel.clone()),
                Ok(false) => {}
                Err(e) => failed.push((rel.clone(), e)),
            }
        }
        (written, failed)
    }

    /// Give the photo at `rel` the place `gps` as [`geotag`](Self::geotag) does, answering
    /// whether it wrote it.
    fn place(&self, rel: &str, gps: Gps, replace: bool) -> Result<bool> {
        // The guard is dropped here, before `edit_meta` locks the index again.
        let photo = self.index().photo_at(rel)?;
        let photo = photo.ok_or_else(|| Error::NotFound(rel.to_string()))?;
        if photo.exif.gps.is_some() && !replace {
            return Ok(false);
        }
        let meta = Meta {
            gps: Some(gps),
            ..photo.meta.clone()
        };
        self.edit_meta(rel, &photo.meta, &meta)?;
        Ok(true)
    }

    /// Walk the whole library again, a loose folder's own photos alone, which reports through the
    /// same events and ends in [`Event::Walked`] even where the walk fails, since an unwatched
    /// library's window waits for it, and the rows wait for a root that is gone to come back.
    pub fn rescan(&self) -> Result<()> {
        (self.inbox.send(Msg::Rescan))
            .map_err(|_| Error::Library("its worker has ended".to_string()))
    }

    /// Have `shows:` answered with `model`, which the analysis pass then makes the vectors of the
    /// photos with, or with `None` have it fail as [`Error::ContentOff`] and the pass make no more
    /// after the batch under way. It may be asked at any time, and the model it has changes nothing.
    /// A library without a pass answers from the vectors other libraries' passes made, and a loose
    /// folder keeps content search off.
    pub fn set_content(&self, model: Option<Arc<Model>>) -> Result<()> {
        let Some(cache) = &self.cache else {
            return Ok(());
        };
        // Held to the end, so of two calls at once the worker hears the later one last too.
        let mut held = self.content.lock().unwrap_or_else(PoisonError::into_inner);
        let same = match (&*held, &model) {
            (Some(held), Some(model)) => Arc::ptr_eq(held, model),
            (held, model) => held.is_none() && model.is_none(),
        };
        if same {
            return Ok(());
        }
        // Left off where the store does not attach.
        *held = None;
        let content = model.map(|model| {
            let store = index::content_path_in(cache, model.id());
            (model, store)
        });
        let attached = attach(&mut self.index(), content.as_ref());
        let content = content.filter(|_| attached.is_ok());
        *held = content.as_ref().map(|(model, _)| model.clone());
        // Nobody hears it in a library opened for one command.
        let _ = self.inbox.send(Msg::Content(content));
        attached
    }

    /// Up to five tags for the photo at `rel` that it has not got, going by what it shows. First come
    /// the user's own whose photos it looks like, and then words in `language`, a code such as `de`,
    /// or in English where the list has none in it. In place of a word that ends one of the user's
    /// tags, in whichever language, comes that tag.
    ///
    /// There are none where nothing is close enough, and none for a photo without a vector. Without
    /// content search it fails as [`Error::ContentOff`].
    #[cfg(feature = "content")]
    pub fn suggested_tags(&self, rel: &str, language: &str) -> Result<Vec<String>> {
        self.index().suggested_tags(rel, language)
    }

    /// Stop the worker, which ends at the next folder or batch it takes up, while the reads go
    /// on from the index as it is. A window stops the library it lets go of, which a long query
    /// may still hold, so the next one's worker waits for no more than that ([`worker_lock`]).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.inbox.send(Msg::Stop);
    }

    fn index(&self) -> MutexGuard<'_, Index> {
        // A read that panicked leaves the connection as usable as before.
        self.index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index to answer `q` from. The model makes the vectors of what `q` wants shown before the
    /// index is held and keeps them for the statement, so no other read waits the seconds that the
    /// model's text part takes to load.
    fn index_for(&self, q: &Query) -> Result<MutexGuard<'_, Index>> {
        let content = self.content.lock().unwrap_or_else(PoisonError::into_inner);
        let model = content.clone();
        drop(content);
        for filter in &q.filters {
            if let (Term::Shows(words), Some(model)) = (&filter.term, &model) {
                model.text(words)?;
            }
        }
        Ok(self.index())
    }
}

/// Have `index` search by `content` in place of what it had, or by none.
fn attach(index: &mut Index, content: Option<&Content>) -> Result<()> {
    index.detach_content()?;
    let Some((model, store)) = content else {
        return Ok(());
    };
    let model = model.clone();
    index.attach_content(store, move |words| model.text(words))
}

impl Drop for Library {
    /// [`Stop`](Library::stop) the worker and wait for none of it, since the window drops a
    /// library on its main thread.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Run a worker's `work`, and where it ends by an error or a panic say why on `events` as
/// [`Event::WorkerGone`], since nothing indexes or watches the library after it.
pub fn report_end<E: std::fmt::Display>(
    events: &Sender<Event>,
    work: impl FnOnce() -> Result<(), E>,
) {
    let why = match catch_unwind(AssertUnwindSafe(work)) {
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

/// The lock a worker holds on the index at `db` while it runs, so a library opened again waits
/// for the worker of the one before it, which a query may still hold, and two never write one
/// index.
// ponytail: one entry for each index the process opened, never taken out, a few bytes each.
fn worker_lock(db: &Path) -> Arc<Mutex<()>> {
    static LOCKS: Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    locks.entry(db.to_path_buf()).or_default().clone()
}

/// The worker's life: the walk, then the watcher's news until the library is dropped, with the
/// analysis pass a batch at a time whenever no news waits. It ends as [`Error::Cancelled`] where
/// `stop` cut a walk short. An unwatched library has neither watcher nor pass, so the worker
/// waits for a rescan.
fn work(
    root: &Path,
    db: &Path,
    news: Sender<Msg>,
    asked: &Receiver<Msg>,
    events: &Sender<Event>,
    stop: &AtomicBool,
    watched: bool,
) -> Result<()> {
    let lock = worker_lock(db);
    // A worker before it that panicked has still ended.
    let _alone = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let mut worker = Worker {
        root,
        index: Index::open_at(db)?,
        watcher: watched
            .then(|| {
                Watcher::new(move |n| {
                    let _ = news.send(Msg::News(n));
                })
            })
            .transpose()?,
        events,
        analysers: watched
            .then(|| {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(ANALYSE_THREADS)
                    .thread_name(|i| format!("colibri-analyse-{i}"))
                    .build()
            })
            .transpose()
            .map_err(|e| Error::Library(format!("the analysis threads: {e}")))?,
        stop,
        measuring: false,
        lacking: None,
        #[cfg(feature = "content")]
        words: false,
        model: None,
        pass: None,
    };
    // Before the walk, which then lists each photo under the name it had before the rename.
    let put_back = crate::rename::recover(root);
    if put_back > 0 {
        let _ = events.send(Event::PutBack(put_back));
    }
    worker.walk("")?;
    let _ = events.send(Event::Walked);
    // Whether photos may wait for the analysis pass: any news may have brought some.
    let mut unanalysed = true;
    // The news before a `Stop` in the inbox is not worked through.
    while !stop.load(Ordering::Relaxed) {
        let msg = match asked.try_recv() {
            Ok(msg) => msg,
            Err(TryRecvError::Empty) if unanalysed => {
                unanalysed = worker.analyse().unwrap_or_else(|e| {
                    tracing::warn!("analysing {}: {e}", root.display());
                    false
                });
                #[cfg(feature = "content")]
                {
                    unanalysed |= worker.make_words().unwrap_or_else(|e| {
                        tracing::warn!("making words for {}: {e}", root.display());
                        false
                    });
                }
                continue;
            }
            Err(TryRecvError::Empty) => match asked.recv() {
                Ok(msg) => msg,
                Err(_) => break,
            },
            Err(TryRecvError::Disconnected) => break,
        };
        let done = match msg {
            Msg::Stop => break,
            Msg::News(News::Rescan) => worker.walk("").map(|()| {
                let _ = events.send(Event::Walked);
            }),
            Msg::Rescan => {
                let walked = worker.walk("");
                if !matches!(walked, Err(Error::Cancelled)) {
                    let _ = events.send(Event::Walked);
                }
                walked
            }
            Msg::News(News::Paths(paths)) => worker.take(&paths),
            Msg::Content(content) => worker.set_content(content),
        };
        unanalysed = true;
        match done {
            Ok(()) | Err(Error::Cancelled) => {}
            Err(e) => tracing::warn!("indexing {}: {e}", root.display()),
        }
    }
    Ok(())
}

struct Worker<'a> {
    root: &'a Path,
    index: Index,
    /// `None` for an unwatched library.
    watcher: Option<Watcher>,
    events: &'a Sender<Event>,
    /// The analysis pass's own threads, apart from the global pool the window's work runs on, and
    /// `None` for an unwatched library, which has no pass.
    analysers: Option<rayon::ThreadPool>,
    stop: &'a AtomicBool,
    /// Whether the pass's last batch said photos were left.
    measuring: bool,
    /// The photos the pass has left of the list it took after the last news, `None` until it takes
    /// one.
    lacking: Option<std::vec::IntoIter<Lacking>>,
    /// Whether the store may lack words to suggest tags by, until it lacks none or the model fails.
    #[cfg(feature = "content")]
    words: bool,
    /// What makes the photos' vectors while content search is on, the index then having its store.
    model: Option<Arc<Model>>,
    /// Held while the pass makes vectors, so the model stays loaded between its batches.
    pass: Option<Pass>,
}

impl Worker<'_> {
    /// Walk the folder `dir`, `""` being the whole library, watching what it keeps.
    fn walk(&mut self, dir: &str) -> Result<()> {
        self.lacking = None;
        let started = std::time::Instant::now();
        let (watcher, events) = (&mut self.watcher, self.events);
        let watch = &mut |d: &Path| {
            if watcher.as_mut().is_some_and(|w| w.watch(d)) {
                let _ = events.send(Event::Unwatched);
            }
        };
        let walked = walk::walk(&mut self.index, self.root, dir, watch, self.stop)?;
        tracing::debug!(
            "walked {:?} of {}: {} read, {} removed in {:?}",
            dir,
            self.root.display(),
            walked.changed.len(),
            walked.removed.len(),
            started.elapsed()
        );
        if let Some(watcher) = &mut self.watcher {
            for rel in &walked.gone {
                watcher.unwatch(&self.root.join(rel));
            }
        }
        // A walk of the whole library ends in `Event::Walked`, which lists the folders again.
        if walked.folders && !dir.is_empty() {
            let _ = self.events.send(Event::Folders);
        }
        report(self.events, walked);
        Ok(())
    }

    /// Take up content search with `content` or let go of it, but in a library without a pass, whose
    /// worker makes no vectors.
    fn set_content(&mut self, content: Option<Content>) -> Result<()> {
        if self.analysers.is_none() {
            return Ok(());
        }
        (self.lacking, self.model, self.pass) = (None, None, None);
        #[cfg(feature = "content")]
        {
            self.words = content.is_some();
        }
        attach(&mut self.index, content.as_ref())?;
        self.model = content.map(|(model, _)| model);
        Ok(())
    }

    /// Take in what the watcher says changed: a path that is or was a folder is walked, and a
    /// photo or sidecar has its photo's row brought up to date.
    fn take(&mut self, paths: &[PathBuf]) -> Result<()> {
        self.lacking = None;
        let mut photos = Vec::new();
        let mut seen = HashSet::new();
        let mut listed = HashMap::new();
        for path in paths {
            let Some(rel) = rel_of(self.root, path) else {
                continue;
            };
            if path.is_dir() || self.index.has_folder(&rel)? {
                self.walk(&rel)?;
                continue;
            }
            for photo in photos_of(self.root, rel, &mut listed) {
                if seen.insert(photo.clone()) {
                    photos.push(photo);
                }
            }
        }
        let walked = walk::sync(&mut self.index, self.root, &photos, self.stop)?;
        report(self.events, walked);
        Ok(())
    }

    /// Look at a batch of the photos the analysis pass has yet to ([`measure`](Self::measure)).
    /// Whether more may wait. A pass that stops with photos its last batch said were left, as they
    /// went from the library or the batch failed, says it ended with a batch of none all the same,
    /// so the window lets go of its bar.
    fn analyse(&mut self) -> Result<bool> {
        let measured = self.measure();
        if !matches!(measured, Ok(true)) {
            self.pass = None;
            if std::mem::take(&mut self.measuring) {
                let _ = self.events.send(Event::Analysed {
                    measured: 0,
                    left: 0,
                    vectors_only: true,
                });
            }
        }
        measured
    }

    /// Look at a batch of the photos that lack measures or a vector, on the pass's own threads, and
    /// write what it found. Whether more may wait.
    ///
    /// Each file owed a vector is hashed first, so one the store knows, renamed or in another
    /// library too, costs a read alone. A file that cannot be read is left as it is and waits for
    /// the next news, while a model that fails ends the vectors until content search is set again.
    fn measure(&mut self) -> Result<bool> {
        use rayon::prelude::*;
        let Some(analysers) = &self.analysers else {
            return Ok(false);
        };
        let mut lacking = match self.lacking.take() {
            Some(lacking) => lacking,
            None => self.index.lacking()?.into_iter(),
        };
        let batch: Vec<Lacking> = lacking.by_ref().take(ANALYSE_BATCH).collect();
        if batch.is_empty() {
            // Kept until the next news, so the words going on alone do not have it listed again, nor
            // a photo that cannot be read tried again.
            self.lacking = Some(lacking);
            return Ok(false);
        }
        let root = self.root;
        let hashes: Vec<Option<blake3::Hash>> = analysers.install(|| {
            (batch.par_iter())
                .map(|photo| {
                    let hash = photo
                        .vector
                        .then(|| similar::content(&root.join(&photo.rel)))?;
                    hash.inspect_err(|e| tracing::debug!("no vector: {e}")).ok()
                })
                .collect()
        });
        let mut models = Vec::new();
        for hash in &hashes {
            let owed = match hash {
                Some(hash) => !self.index.has_vector(hash)?,
                None => false,
            };
            models.push(self.model.as_ref().filter(|_| owed));
        }
        if let (None, Some(model)) = (&self.pass, models.iter().flatten().next()) {
            self.pass = Some(model.pass());
        }
        let looks: Vec<Look> = analysers.install(|| {
            (batch.par_iter().zip(&models))
                .map(|(photo, model)| look(root, photo, model.map(|model| &**model)))
                .collect()
        });
        let tx = self.index.write_tx()?;
        let mut broken = None;
        for ((photo, hash), look) in batch.iter().zip(&hashes).zip(looks) {
            let (id, mtime_ns) = (photo.id, photo.mtime_ns);
            if photo.measures {
                index::put_measures(&tx, id, mtime_ns, look.measures.as_ref())?;
            }
            let Some(hash) = hash.as_ref().filter(|_| look.unchanged) else {
                continue;
            };
            match look.vector {
                None => index::put_hash(&tx, id, mtime_ns, hash)?,
                Some(Ok(vector)) => index::put_vector(&tx, id, mtime_ns, hash, vector.as_ref())?,
                Some(Err(e)) => broken = Some(e),
            }
        }
        tx.commit()?;
        let left = lacking.len();
        let _ = self.events.send(Event::Analysed {
            measured: batch.len(),
            left,
            vectors_only: !batch.iter().any(|photo| photo.measures),
        });
        self.measuring = left > 0;
        if let Some(e) = broken {
            tracing::warn!("no more vectors for {}: {e}", root.display());
            self.set_content(None)?;
            // The photos that lack measures are listed again without the others.
            return Ok(true);
        }
        self.lacking = Some(lacking);
        Ok(left > 0)
    }

    /// Make the vectors of a few of the words tags are suggested by, on the pass's own threads.
    /// Whether more may wait. No [`Event`] tells of them, and with none lacking the model is not
    /// asked, so its text part stays unloaded.
    ///
    /// A word the model fails on is skipped for good, while a model that fails on the whole batch
    /// ends the words until content search is set again.
    #[cfg(feature = "content")]
    fn make_words(&mut self) -> Result<bool> {
        use rayon::prelude::*;
        let (Some(analysers), Some(model), true) = (&self.analysers, &self.model, self.words)
        else {
            return Ok(false);
        };
        // Asked each time, as other libraries' passes make them too.
        let mut words = self.index.lacking_words()?;
        words.truncate(WORD_BATCH);
        let made: Vec<Result<Vector>> =
            analysers.install(|| words.par_iter().map(|word| model.word(word)).collect());
        self.words = made.iter().any(Result::is_ok);
        if self.words {
            let made: Vec<_> = (words.into_iter().zip(made.into_iter().map(Result::ok))).collect();
            self.index.put_words(&made)?;
        } else if let Some(Err(e)) = made.first() {
            tracing::warn!("no words to suggest tags by: {e}");
        }
        Ok(self.words)
    }
}

/// What the analysis pass saw in a photo.
struct Look {
    /// `None` for one that does not decode, or that was not to be measured.
    measures: Option<Measures>,
    /// `None` where none was to be made, and in it none for a photo that does not decode, while an
    /// error is the model's own.
    vector: Option<Result<Option<Vector>>>,
    /// Whether the file, of a photo that lacks a vector, is still the one its row was written from,
    /// so what was read of it before, its hash, belongs to what was decoded.
    unchanged: bool,
}

/// Decode `photo` once for the measures it lacks and, with a `model`, for its vector.
fn look(root: &Path, photo: &Lacking, model: Option<&Model>) -> Look {
    let path = root.join(&photo.rel);
    let decoded = (photo.measures || model.is_some()).then(|| {
        caught(&photo.rel, || {
            let pixels = quality::pixels(&path)?;
            Ok((photo.measures.then(|| quality::measures(&pixels)), pixels))
        })
    });
    let (measures, pixels) = decoded.flatten().unzip();
    Look {
        measures: measures.flatten(),
        vector: model.map(|model| pixels.map(|pixels| model.image(&pixels)).transpose()),
        unchanged: photo.vector
            && Etag::of(&path).is_ok_and(|etag| etag.mtime_ns == photo.mtime_ns),
    }
}

/// Tell the window on `events` of every row a walk wrote or deleted, which the watcher's news of
/// the same change would no longer bring, the row being up to date by then.
fn report(events: &Sender<Event>, walked: Walked) {
    let changed = walked.changed.into_iter().map(Event::Changed);
    for event in changed.chain(walked.removed.into_iter().map(Event::Removed)) {
        let _ = events.send(event);
    }
}

/// The names of the photos directly in the folder `dir`, as a loose library lists them.
fn own_photos(dir: &Path) -> Result<Vec<String>> {
    let listed = std::fs::read_dir(dir).map_err(|e| Error::io(dir.display(), e))?;
    Ok((listed.flatten())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && Kind::of(Path::new(name)).is_some())
        .collect())
}

/// Bring the `index` of the loose folder `dir` up to what its watch heard: the photos it names
/// directly in the folder, by themselves or by their sidecars, or every photo the folder or the
/// index holds where the kernel dropped news.
// ponytail: the index is held while the files read, so a read of the window's waits that long;
// read them first and write after if a folder of large RAWs makes that felt.
fn take_loose(index: &Mutex<Index>, dir: &Path, news: News) -> Result<Walked> {
    let mut index = index.lock().unwrap_or_else(PoisonError::into_inner);
    let rels: Vec<String> = match news {
        News::Rescan => {
            let held = index.photos("", true, &Query::default())?;
            own_photos(dir)?
                .into_iter()
                .chain(held.into_iter().map(|p| p.rel))
                .collect()
        }
        News::Paths(paths) => {
            let mut listed = HashMap::new();
            (paths.iter().filter_map(|path| rel_of(dir, path)))
                .filter(|rel| !rel.contains('/'))
                .flat_map(|rel| photos_of(dir, rel, &mut listed))
                .collect()
        }
    };
    let mut seen = HashSet::new();
    let rels: Vec<String> = rels
        .into_iter()
        .filter(|r| seen.insert(r.clone()))
        .collect();
    walk::sync(&mut index, dir, &rels, &AtomicBool::new(false))
}

/// What `work` made of the photo at `rel`, `None` where it failed or panicked, as a decoder may
/// on a damaged file. Either way the photo is left empty as one that does not decode, so a panic
/// neither ends the worker nor comes back at every open.
fn caught<T>(rel: &str, work: impl FnOnce() -> Result<T> + UnwindSafe) -> Option<T> {
    match catch_unwind(work) {
        Ok(Ok(made)) => Some(made),
        Ok(Err(e)) => {
            tracing::debug!("not analysed: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("not analysed: decoding {rel} panicked");
            None
        }
    }
}

/// The photos whose rows a change at `rel` may touch: the photo itself, the photo of its
/// `<name>.<ext>.xmp`, or each RAW of the stem of Lightroom's `<stem>.xmp`, whichever it belongs
/// to, from a listing of their folder kept in `listed`.
fn photos_of(root: &Path, rel: String, listed: &mut HashMap<String, Vec<String>>) -> Vec<String> {
    if let Some(photo) = rel.strip_suffix(".xmp")
        && Kind::of(Path::new(photo)).is_some()
    {
        return vec![photo.to_string()];
    }
    if Kind::of(Path::new(&rel)).is_some() {
        return vec![rel];
    }
    let (folder, name) = rel.rsplit_once('/').unwrap_or(("", &rel));
    let Some(stem) = name
        .strip_suffix(".xmp")
        .or_else(|| name.strip_suffix(".XMP"))
    else {
        return Vec::new();
    };
    let names = listed.entry(folder.to_string()).or_insert_with(|| {
        let entries = std::fs::read_dir(root.join(folder)).into_iter().flatten();
        (entries.flatten())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect()
    });
    (names.iter())
        .filter(|name| {
            let path = Path::new(name);
            Kind::of(path) == Some(Kind::Raw) && path.file_stem() == Some(stem.as_ref())
        })
        .map(|name| match folder {
            "" => name.clone(),
            folder => format!("{folder}/{name}"),
        })
        .collect()
}

/// `path` relative to `root` with `/` between folders, `None` outside it or under a hidden name.
fn rel_of(root: &Path, path: &Path) -> Option<String> {
    let names: Option<Vec<&str>> = (path.strip_prefix(root).ok()?.components())
        .map(|c| match c {
            Component::Normal(name) => name.to_str().filter(|n| !n.starts_with('.')),
            _ => None,
        })
        .collect();
    Some(names?.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::tests::library;
    use std::fs;
    use std::time::Duration;

    /// The events up to and with `want`, which has to come within a few seconds.
    fn until(events: &Receiver<Event>, want: &Event) -> Vec<Event> {
        let mut seen = Vec::new();
        while seen.last() != Some(want) {
            match events.recv_timeout(Duration::from_secs(10)) {
                Ok(event) => seen.push(event),
                Err(e) => panic!("no {want:?} ({e}), only {seen:?}"),
            }
        }
        seen
    }

    /// A loose folder lists its own photos and not its subfolders', writes a sidecar on a cull
    /// and leaves no index behind.
    #[test]
    fn a_loose_folder_reads_its_own_photos_alone() {
        let root = library();
        let alps = root.path().join("2025/2025-08 Alps");
        let (loose, _events) = Library::loose(&alps).unwrap();
        let rels: Vec<String> = (loose.photos_under("", &Query::default()).unwrap())
            .into_iter()
            .map(|p| p.rel)
            .collect();
        assert_eq!(rels.len(), 3, "{rels:?}");
        assert!(rels.iter().all(|rel| !rel.contains('/')), "{rels:?}");
        let before = Meta::default();
        let after = Meta {
            rating: Some(4),
            ..Meta::default()
        };
        loose.edit_meta("IMG_0101.JPG", &before, &after).unwrap();
        assert!(alps.join("IMG_0101.JPG.xmp").is_file());
        let photo = loose.photo_at("IMG_0101.JPG").unwrap().unwrap();
        assert_eq!(photo.meta.rating, Some(4));
        assert!(!root.path().join(":memory:").exists() && !Path::new(":memory:").exists());
    }

    /// A loose folder's watch brings in a photo another tool adds, changes and removes there, and
    /// none of a subfolder's, and ends with the library.
    #[test]
    fn a_loose_folder_hears_its_own_photos_land_and_go() {
        let root = library();
        let alps = root.path().join("2025/2025-08 Alps");
        let (loose, events) = Library::loose(&alps).unwrap();
        assert_eq!(until(&events, &Event::Walked), [Event::Walked]);
        let landed = alps.join("IMG_0199.JPG");
        fs::copy(alps.join("IMG_0101.JPG"), &landed).unwrap();
        until(&events, &Event::Changed("IMG_0199.JPG".to_string()));
        assert!(loose.photo_at("IMG_0199.JPG").unwrap().is_some());
        // A rescan lists the folder again and leaves its watch on.
        loose.rescan().unwrap();
        until(&events, &Event::Walked);
        fs::create_dir(alps.join("edited")).unwrap();
        fs::copy(&landed, alps.join("edited/IMG_0199.JPG")).unwrap();
        fs::remove_file(&landed).unwrap();
        let heard = until(&events, &Event::Removed("IMG_0199.JPG".to_string()));
        assert!(
            !heard
                .iter()
                .any(|e| matches!(e, Event::Changed(rel) if rel.contains('/'))),
            "{heard:?}"
        );
        assert!(loose.photo_at("IMG_0199.JPG").unwrap().is_none());
        drop(loose);
        let ended = events.recv_timeout(Duration::from_secs(5));
        assert_eq!(ended, Err(mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn the_worker_walks_and_ends_with_the_library() {
        let root = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        let first = events.recv_timeout(Duration::from_secs(5));
        assert_eq!(first, Ok(Event::Walked));
        drop(library);
        assert!(events.recv().is_err(), "the worker is gone with its sender");
    }

    #[test]
    fn reopening_reads_nothing() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        let first = until(&events, &Event::Walked);
        assert_eq!(
            first.len(),
            9,
            "8 photos read, then the walk's end: {first:?}"
        );
        drop(library);
        let (_library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        assert_eq!(until(&events, &Event::Walked), [Event::Walked]);
    }

    /// An unwatched library walks once and hears nothing more, of a photo landing or of the
    /// analysis pass, until a rescan walks it again through the same events.
    #[test]
    fn an_unwatched_library_hears_nothing_until_it_is_asked_to_rescan() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_unwatched_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        fs::write(root.path().join("Scans/new.jpg"), "x").unwrap();
        let heard = events.recv_timeout(Duration::from_secs(1));
        assert!(heard.is_err(), "{heard:?}");
        library.rescan().unwrap();
        let rescanned = until(&events, &Event::Walked);
        assert_eq!(
            rescanned,
            [Event::Changed("Scans/new.jpg".into()), Event::Walked]
        );
    }

    /// A library opened again waits for the worker of the one before it, so two never write one
    /// index, and a stop ends that worker while a long query still holds its library. A drop
    /// never waits for a worker, as the window drops a library on its main thread.
    #[test]
    fn a_library_opened_again_waits_for_the_worker_before_it_and_a_drop_for_none() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (first, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let (second, again) = Library::open_at(root.path(), cache.path()).unwrap();
        let walked = again.recv_timeout(Duration::from_millis(500));
        assert!(walked.is_err(), "two workers walked one index: {walked:?}");

        let (dropped, done) = mpsc::channel();
        std::thread::spawn(move || {
            drop(second);
            dropped.send(()).unwrap();
        });
        let waited = done.recv_timeout(Duration::from_secs(5));
        assert!(waited.is_ok(), "the drop waited for its worker");
        first.stop();
        let ended = Err(mpsc::RecvTimeoutError::Disconnected);
        let mut last = std::iter::repeat_with(|| events.recv_timeout(Duration::from_secs(10)));
        assert_eq!(last.find(Result::is_err), Some(ended.clone()));
        let walked = again.recv_timeout(Duration::from_secs(10));
        assert_eq!(
            walked, ended,
            "a worker stopped before its walk walks nothing"
        );
        let (_third, walks) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&walks, &Event::Walked);
        drop(first);
    }

    /// A read waits for no sidecar write, here one held up opening a FIFO in the sidecar's
    /// place, as a slow disk holds up its fsync.
    #[test]
    fn a_read_does_not_wait_for_a_sidecar_write() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let rel = "Scans/postcard-1.png";
        let fifo = sidecar::path_for(&root.path().join(rel));
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        std::thread::scope(|s| {
            let writing = s.spawn(|| library.set_meta(rel, &Meta::default()));
            std::thread::sleep(Duration::from_millis(300));
            let (read, answered) = mpsc::channel();
            let library = &library;
            s.spawn(move || read.send(library.folders().is_ok()));
            let answered = answered.recv_timeout(Duration::from_secs(5));
            // The FIFO opened for writing lets the sidecar's read go on, and fail.
            drop(fs::OpenOptions::new().write(true).open(&fifo).unwrap());
            assert!(writing.join().unwrap().is_err());
            assert_eq!(answered, Ok(true), "the read waited for the sidecar write");
        });
    }

    #[test]
    fn the_watcher_sees_photos_sidecars_and_folders_change() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let path = |rel: &str| root.path().join(rel);
        let changed = |rel: &str| Event::Changed(rel.to_string());
        let removed = |rel: &str| Event::Removed(rel.to_string());

        fs::write(path("Scans/new.jpg"), "x").unwrap();
        until(&events, &changed("Scans/new.jpg"));
        fs::write(path("Scans/new.jpg.xmp"), "x").unwrap();
        until(&events, &changed("Scans/new.jpg"));
        fs::write(path("2025/2025-08 Alps/IMG_0102.xmp"), "x").unwrap();
        until(&events, &changed("2025/2025-08 Alps/IMG_0102.CR3"));
        fs::remove_file(path("Scans/new.jpg")).unwrap();
        until(&events, &removed("Scans/new.jpg"));

        fs::create_dir(path("Trip")).unwrap();
        fs::write(path("Trip/a.jpg"), "x").unwrap();
        until(&events, &changed("Trip/a.jpg"));
        assert!(library.folders().unwrap().contains(&"Trip".to_string()));
        fs::remove_dir_all(path("Trip")).unwrap();
        until(&events, &removed("Trip/a.jpg"));
        assert!(!library.folders().unwrap().contains(&"Trip".to_string()));

        // An empty folder, which no photo's news tells of.
        let empty = || library.folders().unwrap().contains(&"Empty".to_string());
        fs::create_dir(path("Empty")).unwrap();
        until(&events, &Event::Folders);
        assert!(empty());
        fs::remove_dir(path("Empty")).unwrap();
        until(&events, &Event::Folders);
        assert!(!empty());
    }

    #[test]
    fn set_meta_is_read_back_and_searched() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let rel = "2025/2025-08 Alps/IMG_0101.JPG";
        let meta = Meta {
            rating: Some(4),
            label: Some(crate::Label::Red),
            tags: vec!["Places/Alps".to_string()],
            caption: "Über the ridge".to_string(),
            ..Default::default()
        };
        library.set_meta(rel, &meta).unwrap();
        let found = |q: &str| -> Vec<String> {
            let photos = library.photos_under("", &Query::parse(q)).unwrap();
            photos.into_iter().map(|p| p.rel).collect()
        };
        assert_eq!(found("rating:>=3 tag:places über"), [rel]);
        assert_eq!(found("ridge -label:red").len(), 0);
        assert_eq!(found("-rating:4").len(), 7);
        let alps = library.photos("2025/2025-08 Alps", &Query::default());
        assert_eq!(alps.unwrap()[0].meta, meta);
        assert_eq!(
            library.set_meta("nowhere.jpg", &meta),
            Err(Error::NotFound("nowhere.jpg".to_string()))
        );
    }

    #[test]
    fn set_meta_finds_a_photo_renamed_before_the_watchers_news_on_the_disk() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let (old, new) = ("Scans/postcard-1.png", "Scans/postcard-2.png");
        fs::rename(root.path().join(old), root.path().join(new)).unwrap();
        // As the index stands until the watcher's news.
        {
            let mut index = library.index();
            let tx = index.write_tx().unwrap();
            index::remove(&tx, new).unwrap();
            tx.commit().unwrap();
        }
        let meta = Meta {
            rating: Some(3),
            ..Default::default()
        };
        library.set_meta(new, &meta).unwrap();
        let written = fs::read_to_string(root.path().join("Scans/postcard-2.png.xmp"));
        assert!(written.unwrap().contains("xmp:Rating=\"3\""));
        // No sidecar for a photo gone from the disk, nor for a file no walk lists.
        for rel in [
            old,
            "Scans/../Scans/postcard-2.png",
            ".trash/IMG_9.jpg",
            "Scans/notes.txt",
        ] {
            assert_eq!(
                library.set_meta(rel, &meta),
                Err(Error::NotFound(rel.to_string()))
            );
        }
        assert!(!root.path().join("Scans/postcard-1.png.xmp").exists());
    }

    /// Wait until the analysis pass has measured `photos` photos, those it cannot decode too, and
    /// answer how many its last batch said were left.
    fn analysed(events: &Receiver<Event>, photos: usize) -> usize {
        let (mut seen, mut left) = (0, usize::MAX);
        while seen < photos {
            match events.recv_timeout(Duration::from_secs(20)) {
                Ok(Event::Analysed {
                    measured, left: l, ..
                }) => (seen, left) = (seen + measured, l),
                Ok(_) => {}
                Err(e) => panic!("{seen} of {photos} photos analysed ({e})"),
            }
        }
        left
    }

    /// A gradient across or down with a dark disc in it.
    fn picture(across: bool, (width, height): (u32, u32)) -> image::RgbImage {
        image::RgbImage::from_fn(width, height, |x, y| {
            let (u, v) = (x as f32 / width as f32, y as f32 / height as f32);
            let disc = (u - 0.3).powi(2) + (v - 0.5).powi(2) < 0.04;
            let level = if disc {
                20
            } else {
                (40.0 + 180.0 * if across { u } else { v }) as u8
            };
            image::Rgb([level, level, level / 2])
        })
    }

    /// Photos the pass said were left that go from the library before its next batch end it with a
    /// batch saying none is, so a window filling its bar by them lets go of it. The worker is
    /// driven by hand, as the watcher's news of the photos going would race its batches.
    #[test]
    fn a_pass_whose_photos_go_ends_saying_none_is_left() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let photo = |n: usize| root.path().join(format!("{n}.png"));
        for n in 0..ANALYSE_BATCH + 4 {
            picture(true, (64, 48)).save(photo(n)).unwrap();
        }
        let cache = tempfile::tempdir().unwrap();
        let (events, heard) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let mut worker = worker(root.path(), cache.path(), &events, &stop);
        worker.walk("").unwrap();
        assert!(worker.analyse().unwrap(), "a whole batch, with 4 left");
        for n in 0..ANALYSE_BATCH + 4 {
            fs::remove_file(photo(n)).unwrap();
        }
        worker.walk("").unwrap();
        assert!(!worker.analyse().unwrap(), "nothing left to measure");
        assert_eq!(said(&heard), [(ANALYSE_BATCH, 4), (0, 0)]);
    }

    /// The worker of the library at `root` without its thread, for a test to take it from batch to
    /// batch.
    fn worker<'a>(
        root: &'a Path,
        cache: &Path,
        events: &'a Sender<Event>,
        stop: &'a AtomicBool,
    ) -> Worker<'a> {
        Worker {
            root,
            index: Index::open_at(&index::path_in(cache, root).unwrap()).unwrap(),
            watcher: Some(Watcher::new(|_| {}).unwrap()),
            events,
            analysers: Some(rayon::ThreadPoolBuilder::new().build().unwrap()),
            stop,
            measuring: false,
            lacking: None,
            #[cfg(feature = "content")]
            words: false,
            model: None,
            pass: None,
        }
    }

    /// What the analysis pass said since it was last asked, the photos of each batch and those left.
    fn said(heard: &Receiver<Event>) -> Vec<(usize, usize)> {
        (heard.try_iter())
            .filter_map(|event| match event {
                Event::Analysed { measured, left, .. } => Some((measured, left)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_copy_is_a_duplicate_and_a_smaller_one_similar() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let path = |rel: &str| root.path().join(rel);
        fs::create_dir(path("Small")).unwrap();
        picture(true, (600, 400)).save(path("a.jpg")).unwrap();
        fs::copy(path("a.jpg"), path("a-copy.jpg")).unwrap();
        let small = picture(true, (240, 160));
        small.save(path("Small/a-small.jpg")).unwrap();
        picture(false, (600, 400)).save(path("b.jpg")).unwrap();
        // Placeholders share their empty size, and no pixels.
        fs::write(path("IMG_1.CR3"), "").unwrap();
        fs::write(path("IMG_2.CR3"), "").unwrap();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        analysed(&events, 4);

        assert_eq!(library.duplicates().unwrap(), [["a-copy.jpg", "a.jpg"]]);
        let similar = library.similar(8, &Query::default()).unwrap();
        let rels: Vec<Vec<&str>> = (similar.iter())
            .map(|g| g.iter().map(|a| a.rel.as_str()).collect())
            .collect();
        assert_eq!(rels, [["Small/a-small.jpg", "a-copy.jpg", "a.jpg"]]);
        assert!(similar[0].iter().all(|a| a.distance <= 2), "{similar:?}");
    }

    #[test]
    fn a_blurred_and_a_clipped_photo_are_suspects_and_a_sharp_one_is_not() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let sharp = picture(true, (600, 400));
        sharp.save(root.path().join("sharp.jpg")).unwrap();
        (image::imageops::blur(&sharp, 2.0))
            .save(root.path().join("blurred.jpg"))
            .unwrap();
        (image::imageops::brighten(&sharp, 120))
            .save(root.path().join("clipped.jpg"))
            .unwrap();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        assert_eq!(
            analysed(&events, 3),
            0,
            "the last batch says the pass is done"
        );
        assert_eq!(library.unanalysed().unwrap(), 0);

        let suspects =
            (library.quality_suspects("", &Query::default(), &Thresholds::default())).unwrap();
        let why: Vec<(&str, &[quality::Reason])> = (suspects.iter())
            .map(|s| (s.photo.rel.as_str(), s.reasons.as_slice()))
            .collect();
        assert_eq!(
            why,
            [
                ("blurred.jpg", &[quality::Reason::Blurred][..]),
                ("clipped.jpg", &[quality::Reason::Overexposed][..]),
            ]
        );
    }

    /// A duplicates find reads a file once and takes its hash from the index after, until a walk
    /// writes its row again for another mtime.
    #[test]
    fn a_duplicates_find_keeps_each_hash_until_its_file_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = |rel: &str| root.path().join(rel);
        fs::write(path("a.CR3"), "same").unwrap();
        fs::write(path("b.CR3"), "same").unwrap();
        fs::write(path("c.CR3"), "else").unwrap();
        let set_mtime = |rel: &str, at| {
            let file = fs::File::options().write(true).open(path(rel)).unwrap();
            file.set_modified(at).unwrap();
        };
        let mtime = fs::metadata(path("c.CR3")).unwrap().modified().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let library = Library::open_once_at(root.path(), cache.path()).unwrap();
        assert_eq!(library.duplicates().unwrap(), [["a.CR3", "b.CR3"]]);

        // Its size and mtime as they were, so only the kept hash can say what it holds.
        fs::write(path("c.CR3"), "same").unwrap();
        set_mtime("c.CR3", mtime);
        assert_eq!(library.duplicates().unwrap(), [["a.CR3", "b.CR3"]]);
        drop(library);

        set_mtime("c.CR3", mtime + Duration::from_secs(1));
        let library = Library::open_once_at(root.path(), cache.path()).unwrap();
        assert_eq!(library.duplicates().unwrap(), [["a.CR3", "b.CR3", "c.CR3"]]);
    }

    /// Times two duplicates finds over 2000 files of one size, each its own bytes, as the
    /// uncompressed RAWs or TIFFs of one camera are.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn duplicates_of_2000_same_size_files() {
        let root = tempfile::tempdir().unwrap();
        let mut state = 7u64;
        for i in 0..2000 {
            let bytes: Vec<u8> = (0..1 << 20)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (state >> 56) as u8
                })
                .collect();
            fs::write(root.path().join(format!("IMG_{i:04}.CR3")), bytes).unwrap();
        }
        let cache = tempfile::tempdir().unwrap();
        let library = Library::open_once_at(root.path(), cache.path()).unwrap();
        let started = std::time::Instant::now();
        let first = library.duplicates().unwrap();
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = std::time::Instant::now();
        library.duplicates().unwrap();
        let again_ms = started.elapsed().as_secs_f64() * 1000.0;
        // What a find that keeps its groups reads, as the window's after a cull.
        let started = std::time::Instant::now();
        library.photos_under("", &Query::default()).unwrap();
        let listed_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "bench duplicates 2000 same-size files of 1 MiB first {first_ms:.0} ms again {again_ms:.0} ms listed {listed_ms:.0} ms groups={}",
            first.len()
        );
    }

    #[test]
    fn a_decoder_that_panics_reads_as_a_photo_that_does_not_decode() {
        assert_eq!(caught::<()>("a.jpg", || panic!("a decoder's bug")), None);
    }

    #[test]
    fn a_folder_qualifier_takes_the_folder_and_those_below_it() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let count = |q: &str| library.photos_under("", &Query::parse(q)).unwrap().len();
        assert_eq!(count("folder:2025"), 4);
        assert_eq!(count(r#"folder:"2025/2025-08 alps/panoramas""#), 1);
        assert_eq!(count("folder:2025/2025-08"), 0, "a folder is named whole");
        assert_eq!(count("-folder:2025"), 4);
    }

    /// A rating changed on the meta the index hands out leaves the sidecar's other fields as
    /// they were, its title and place among them, and gives a photo whose EXIF alone has a place
    /// none in its sidecar.
    #[test]
    fn a_rating_change_keeps_the_sidecars_title_tags_and_place() {
        let root = library();
        let rel = "Scans/postcard-1.png";
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let into = |fixture: &str, path: PathBuf| fs::copy(fixtures.join(fixture), path).unwrap();
        into("exiftool.xmp", sidecar::path_for(&root.path().join(rel)));
        let placed = "Scans/negative-1.tif";
        into(
            "darktable-gps.xmp",
            sidecar::path_for(&root.path().join(placed)),
        );
        let exif_only = "2025/2025-08 Alps/IMG_0101.JPG";
        into("IMG_0104.JPG", root.path().join(exif_only));
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let photos = library.photos("Scans", &Query::parse("beach")).unwrap();
        let mut meta = photos[0].meta.clone();
        assert_eq!(
            (photos[0].rel.as_str(), meta.title.as_str()),
            (rel, "Beach")
        );
        meta.rating = Some(2);
        library.set_meta(rel, &meta).unwrap();
        let read = sidecar::read(&root.path().join(rel)).unwrap();
        assert_eq!(read.rating, Some(2));
        assert_eq!(read.title, "Beach");
        assert_eq!(read.tags, ["beach", "sea"]);

        let all = library.photos_under("", &Query::default()).unwrap();
        let photo = |rel: &str| all.iter().find(|p| p.rel == rel).unwrap().clone();
        let (placed, exif_only) = (photo(placed), photo(exif_only));
        assert!(
            placed.meta.gps.is_some() && placed.exif.gps == placed.meta.gps.map(|g| (g.lat, g.lon))
        );
        assert!(exif_only.exif.gps.is_some() && exif_only.meta.gps.is_none());
        for photo in [placed, exif_only] {
            let meta = Meta {
                rating: Some(3),
                ..photo.meta.clone()
            };
            library.set_meta(&photo.rel, &meta).unwrap();
            let read = sidecar::read(&root.path().join(&photo.rel)).unwrap();
            assert_eq!(
                (read.rating, read.gps),
                (Some(3), photo.meta.gps),
                "{}",
                photo.rel
            );
        }
    }

    #[test]
    fn geotagging_writes_the_planned_places_and_the_map_finds_them() {
        let root = library();
        let exif_only = "2025/2025-08 Alps/IMG_0101.JPG";
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        fs::copy(fixture, root.path().join(exif_only)).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let gps = |lat, lon| Gps {
            lat,
            lon,
            ele: None,
        };
        let postcard = "Scans/postcard-1.png";
        // A photo gone from the disk before the write, which the geotag goes on past.
        let gone = "Scans/gone.png";
        let planned = [
            (gone.to_string(), Some(gps(0.0, 0.0))),
            (postcard.to_string(), Some(gps(38.7223, -9.1393))),
            (exif_only.to_string(), Some(gps(46.5, 8.0))),
            ("Scans/negative-1.tif".to_string(), None),
        ];
        let located = |rel: &str| {
            let all = library.located("", &Query::default()).unwrap();
            all.into_iter().find(|l| l.0 == rel).map(|l| (l.1, l.2))
        };
        let exif_place = located(exif_only).unwrap();
        assert!((exif_place.0 - 46.574_247).abs() < 1e-6, "{exif_place:?}");

        let (written, failed) = library.geotag(&planned, false);
        assert_eq!(written, [postcard]);
        let failed: Vec<&str> = failed.iter().map(|(rel, _)| rel.as_str()).collect();
        assert_eq!(failed, [gone]);
        assert_eq!(located(postcard), Some((38.7223, -9.1393)));
        assert_eq!(
            located(exif_only),
            Some(exif_place),
            "an EXIF place is kept"
        );
        assert_eq!(located("Scans/negative-1.tif"), None);
        assert_eq!(library.geotag(&planned, true).0.len(), 2);
        assert_eq!(
            located(exif_only),
            Some((46.5, 8.0)),
            "the sidecar's goes first"
        );
        let read = sidecar::read(&root.path().join(postcard)).unwrap();
        assert_eq!(read.gps, Some(gps(38.7223, -9.1393)));
    }

    #[cfg(feature = "content")]
    mod content {
        use super::*;
        use crate::testing;

        /// The stand-in model, and the folder it lies in.
        fn model() -> (tempfile::TempDir, Arc<Model>) {
            let dir = tempfile::tempdir().unwrap();
            testing::content_model(dir.path());
            let model = Model::open(dir.path()).unwrap();
            (dir, Arc::new(model))
        }

        #[test]
        fn content_search_goes_on_and_off_but_in_a_loose_folder() {
            let root = library();
            let cache = tempfile::tempdir().unwrap();
            let (_files, model) = model();
            let on = |library: &Library| {
                let found = library.photos_under("", &Query::parse("shows:red"));
                assert!(matches!(found, Ok(_) | Err(Error::ContentOff)), "{found:?}");
                found.is_ok()
            };
            // During the first walk, and twice.
            let (opened, _events) = Library::open_at(root.path(), cache.path()).unwrap();
            assert!(!on(&opened));
            opened.set_content(Some(model.clone())).unwrap();
            opened.set_content(Some(model.clone())).unwrap();
            assert!(on(&opened));
            opened.set_content(None).unwrap();
            assert!(!on(&opened));
            opened.set_content(Some(model.clone())).unwrap();
            assert!(on(&opened));

            let once = Library::open_once_at(root.path(), cache.path()).unwrap();
            once.set_content(Some(model.clone())).unwrap();
            assert!(on(&once));
            let (loose, _events) = Library::loose(root.path()).unwrap();
            loose.set_content(Some(model)).unwrap();
            assert!(!on(&loose));
        }

        const RED: [u8; 3] = [230, 20, 20];
        const GREEN: [u8; 3] = [20, 230, 20];
        const BLUE: [u8; 3] = [20, 20, 230];

        /// Write a photo of `colour` alone to `path`.
        fn plain(path: &Path, colour: [u8; 3]) {
            let photo = image::RgbImage::from_pixel(64, 48, image::Rgb(colour));
            photo.save(path).unwrap();
        }

        /// The photos of `index` that show `words`, in order of their paths.
        fn showing(index: &Index, words: &str) -> Vec<String> {
            let q = Query::parse(&format!("shows:{words}"));
            let mut rels: Vec<String> = (index.photos("", true, &q).unwrap().into_iter())
                .map(|photo| photo.rel)
                .collect();
            rels.sort();
            rels
        }

        #[test]
        fn every_photo_gets_its_vector_once_content_search_goes_on() {
            let root = tempfile::tempdir_in("/tmp").unwrap();
            let at = |rel: &str| root.path().join(rel);
            plain(&at("red.jpg"), RED);
            plain(&at("green.png"), GREEN);
            plain(&at("pair.jpg"), BLUE);
            let raw = testing::dng(&fs::read(at("pair.jpg")).unwrap(), 1, "2026:01:01 00:00:00");
            fs::write(at("pair.dng"), &raw).unwrap();
            fs::write(at("alone.dng"), &raw).unwrap();
            fs::write(at("torn.jpg"), "no JPEG").unwrap();
            fs::write(at("clip.mp4"), "no video").unwrap();
            let cache = tempfile::tempdir().unwrap();
            let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
            assert_eq!(analysed(&events, 4), 0, "the rendered ones");

            let (_files, model) = model();
            library.set_content(Some(model)).unwrap();
            let batch = || testing::wait(&events, |e| matches!(e, Event::Analysed { .. }));
            let said = |measured, vectors_only| Event::Analysed {
                measured,
                left: 0,
                vectors_only,
            };
            assert_eq!(batch(), said(5, true), "and the RAW alone");
            assert_eq!(showing(&library.index(), "red"), ["red.jpg"]);
            assert_eq!(showing(&library.index(), "green"), ["green.png"]);
            // The RAW beside its JPEG is found through it.
            let blue = ["alone.dng", "pair.dng", "pair.jpg"];
            assert_eq!(showing(&library.index(), "blue"), blue);

            // The damaged one is not tried again with the next news.
            plain(&at("later.jpg"), RED);
            assert_eq!(batch(), said(1, false));
            assert_eq!(showing(&library.index(), "red"), ["later.jpg", "red.jpg"]);
        }

        /// The model is gone after the first library's pass, so whoever asks it again gets none.
        #[test]
        fn a_photo_another_library_or_name_had_is_not_shown_to_the_model_again() {
            let (one, other) = (tempfile::tempdir_in("/tmp"), tempfile::tempdir_in("/tmp"));
            let (one, other) = (one.unwrap(), other.unwrap());
            plain(&one.path().join("red.jpg"), RED);
            fs::copy(one.path().join("red.jpg"), other.path().join("copy.jpg")).unwrap();
            let cache = tempfile::tempdir().unwrap();
            let (files, model) = model();
            let open = |root: &Path| {
                let (library, events) = Library::open_at(root, cache.path()).unwrap();
                assert_eq!(analysed(&events, 1), 0);
                library.set_content(Some(model.clone())).unwrap();
                assert_eq!(analysed(&events, 1), 0);
                (library, events)
            };
            let (first, events) = open(one.path());
            fs::remove_file(files.path().join("image.onnx")).unwrap();
            fs::rename(one.path().join("red.jpg"), one.path().join("new.jpg")).unwrap();
            assert_eq!(analysed(&events, 1), 0);
            assert_eq!(showing(&first.index(), "red"), ["new.jpg"]);
            let (second, events) = open(other.path());
            assert_eq!(showing(&second.index(), "red"), ["copy.jpg"]);
            plain(&other.path().join("green.png"), GREEN);
            assert_eq!(analysed(&events, 1), 0);
            assert_eq!(showing(&second.index(), "green"), [""; 0]);
        }

        #[test]
        fn a_photo_that_changes_under_the_pass_waits_for_the_news_of_it() {
            let root = tempfile::tempdir_in("/tmp").unwrap();
            let at = |rel: &str| root.path().join(rel);
            plain(&at("red.png"), RED);
            plain(&at("green.png"), GREEN);
            let cache = tempfile::tempdir().unwrap();
            let (events, _heard) = mpsc::channel();
            let stop = AtomicBool::new(false);
            let mut worker = worker(root.path(), cache.path(), &events, &stop);
            let (_files, model) = model();
            let store = index::content_path_in(cache.path(), model.id());
            worker.set_content(Some((model, store))).unwrap();
            worker.walk("").unwrap();
            fs::rename(at("red.png"), at("moved.png")).unwrap();
            plain(&at("green.png"), BLUE);
            assert!(!worker.analyse().unwrap());
            for rel in ["moved.png", "green.png"] {
                let hash = similar::content(&at(rel)).unwrap();
                assert!(!worker.index.has_vector(&hash).unwrap(), "{rel}");
            }
            worker.walk("").unwrap();
            assert!(!worker.analyse().unwrap());
            assert_eq!(showing(&worker.index, "red"), ["moved.png"]);
            assert_eq!(showing(&worker.index, "blue"), ["green.png"]);
        }

        /// Content search going off, or a model that does not load, ends the vectors and not the
        /// measures, and the next model makes those that are missing.
        #[test]
        fn a_pass_goes_on_without_its_model() {
            let root = tempfile::tempdir_in("/tmp").unwrap();
            let photos = ANALYSE_BATCH + 4;
            for n in 0..photos {
                plain(&root.path().join(format!("{n}.png")), RED);
            }
            let (_files, good) = model();
            let (files, _) = model();
            fs::write(files.path().join("image.onnx"), "no model").unwrap();
            let broken = Arc::new(Model::open(files.path()).unwrap());
            for (model, made) in [(good.clone(), ANALYSE_BATCH), (broken, 0)] {
                let cache = tempfile::tempdir().unwrap();
                let (events, heard) = mpsc::channel();
                let stop = AtomicBool::new(false);
                let mut worker = worker(root.path(), cache.path(), &events, &stop);
                let content = |model: &Arc<Model>| {
                    let store = index::content_path_in(cache.path(), model.id());
                    Some((model.clone(), store))
                };
                worker.walk("").unwrap();
                worker.set_content(content(&model)).unwrap();
                assert!(worker.analyse().unwrap());
                if made > 0 {
                    worker.set_content(None).unwrap();
                }
                assert!(!worker.analyse().unwrap());
                assert_eq!(said(&heard), [(ANALYSE_BATCH, 4), (4, 0)]);
                assert_eq!(worker.index.unanalysed_count().unwrap(), 0);
                worker.set_content(content(&good)).unwrap();
                while worker.analyse().unwrap() {}
                let again: usize = said(&heard).iter().map(|(photos, _)| photos).sum();
                assert_eq!(again, photos - made);
                assert_eq!(showing(&worker.index, "red").len(), photos);
            }
        }

        /// The words' vectors are made with no photo left to look at, told of by nothing and once for
        /// all libraries, as the second model has no text part to make them with.
        #[test]
        fn the_words_are_made_without_a_photo_and_only_once() {
            let root = tempfile::tempdir_in("/tmp").unwrap();
            fs::write(root.path().join("notes.txt"), "no photo").unwrap();
            let cache = tempfile::tempdir().unwrap();
            let (events, heard) = mpsc::channel();
            let stop = AtomicBool::new(false);
            let mut worker = worker(root.path(), cache.path(), &events, &stop);
            worker.walk("").unwrap();
            let (files, textless) = model();
            fs::remove_file(files.path().join("text.onnx")).unwrap();
            let (_files, good) = model();
            let store = index::content_path_in(cache.path(), good.id());
            let mut lacking = Vec::new();
            for (model, more) in [(&textless, false), (&good, true), (&textless, false)] {
                let content = Some((model.clone(), store.clone()));
                worker.set_content(content).unwrap();
                assert!(!worker.analyse().unwrap());
                assert_eq!(worker.make_words().unwrap(), more);
                while worker.make_words().unwrap() {}
                lacking.push(worker.index.lacking_words().unwrap().len());
            }
            assert!(
                lacking[0] > WORD_BATCH && lacking[1..] == [0, 0],
                "{lacking:?}"
            );
            assert_eq!(said(&heard), []);
        }

        #[test]
        fn suggesting_tags_changes_nothing() {
            let root = tempfile::tempdir_in("/tmp").unwrap();
            for n in 0..4 {
                let red = [230, 20, 20 + n];
                plain(&root.path().join(format!("{n}.png")), red);
            }
            let cache = tempfile::tempdir().unwrap();
            let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
            assert_eq!(analysed(&events, 4), 0);
            let off = library.suggested_tags("0.png", "de");
            assert_eq!(off, Err(Error::ContentOff));
            let meta = Meta {
                tags: vec!["Reise/Abend".to_string()],
                ..Default::default()
            };
            for rel in ["1.png", "2.png", "3.png"] {
                library.set_meta(rel, &meta).unwrap();
            }
            let (_files, model) = model();
            library.set_content(Some(model)).unwrap();
            assert_eq!(analysed(&events, 4), 0);
            let state = || {
                let photos = library.photos_under("", &Query::default()).unwrap();
                let files = fs::read_dir(root.path()).unwrap().count();
                (photos, files, library.index().connection().total_changes())
            };
            let before = state();
            assert_eq!(
                library.suggested_tags("0.png", "de").unwrap()[0],
                "Reise/Abend"
            );
            assert_eq!(state(), before);
            // The worker goes on to the words by itself.
            let started = std::time::Instant::now();
            while !library.index().lacking_words().unwrap().is_empty() {
                assert!(
                    started.elapsed() < Duration::from_secs(60),
                    "words are left"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
