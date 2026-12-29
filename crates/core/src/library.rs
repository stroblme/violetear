//! A library: a root folder of photos, the index of what its files and sidecars say, and the
//! worker that keeps the index current.
//!
//! As accent's vault, one worker thread walks and watches the library and writes the index, and
//! reports through [`Event`]s, so the window never waits on the disk. It paints from the stored
//! index while the walk runs, and the reads it asks for run on its own thread through a
//! connection of the library's own. Once a walk is done the worker takes up the analysis pass
//! (`analysis`).

mod analysis;
#[cfg(feature = "content")]
mod lent;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[cfg(feature = "content")]
use crate::content::{Model, Pass};
use crate::index::{self, Index, Lacking, Timeline};
use crate::photo::{Gps, Kind, Meta, Photo};
use crate::quality::{Suspect, Thresholds};
use crate::query::{Query, Term};
use crate::similar::{self, Alike};
use crate::stack::Stack;
use crate::walk::{self, Stat, Walked};
use crate::watch::{News, Watcher};
use crate::{Error, Result, paths, sidecar};
#[cfg(feature = "content")]
pub use lent::{Owed, VectorPass};
#[cfg(not(feature = "content"))]
use no_content::{Model, Pass};

/// What the worker reports, with paths relative to the library root.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Event {
    /// The walk over the whole library has finished.
    Walked,
    /// The worker starts (`true`) or is done (`false`) walking folders the watcher's news has it
    /// walk, the whole library or a folder moved in, which the open's own walk never says.
    Walking(bool),
    /// A photo or its sidecar changed, or a photo appeared.
    Changed(String),
    Removed(String),
    /// A folder was made or removed, which no photo's news tells of where it is empty, so the
    /// folders are to be listed again.
    Folders,
    /// Photos a walk has listed, their folders with them, and has yet to read, in the order it
    /// reads them, each then told of as [`Changed`](Event::Changed) once its row is in. A long list
    /// comes in parts, and an empty one says that none are coming any more, the walk having failed.
    /// Only a library opened by [`Library::open_served_at`] says so.
    Coming(Vec<String>),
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
    /// The analysis pass has no photo and no word left to make a vector of, said the first time
    /// after content search goes on, so [`Library::suggested_tags`] now goes by all of them.
    AllVectors,
    /// The worker ended by an error or a panic, and why: nothing indexes or watches the library
    /// until it is opened again.
    WorkerGone(String),
    /// The open put back this many photos of a batch rename whose process stopped on its way
    /// (`rename::recover`).
    PutBack(usize),
    /// The open's walk left out this many photos, as their names or those of the folders they lie
    /// in are no UTF-8, which the index keeps names in.
    Unnamed(usize),
}

/// The photos a walk under way has listed and has yet to read, and how many it listed, so the
/// window can hold their places until each lands as [`Event::Changed`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Coming {
    pub photos: Vec<String>,
    pub listed: usize,
}

/// What stands in for content search's model in a build without it, where none can be opened, so
/// [`Library::set_content`] takes nothing but `None` there.
#[cfg(not(feature = "content"))]
mod no_content {
    use super::{Arc, Result};
    use crate::index::Vector;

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

/// How a library is opened.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// With the watcher and the analysis pass.
    Watched,
    /// With neither.
    Unwatched,
    /// Watched, its walks telling what they list and read as they go.
    Served,
}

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
    /// The library wrote this photo's sidecars and row itself, so the news of it is none.
    Wrote(String, Stat),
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
    /// Open the library at `root`, its index in violetear's cache dir, and start its worker, whose
    /// events arrive on the receiver.
    pub fn open(root: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_at(root, &paths::cache_dir())
    }

    /// [`open`](Self::open) with the index under `cache` in place of violetear's cache dir, as a
    /// test or a drill keeps it.
    pub fn open_at(root: &Path, cache: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_with(root, cache, How::Watched)
    }

    /// [`open_at`](Self::open_at) with neither the watcher nor the analysis pass, as the phone
    /// opens a library, since inotify loses events on Android's shared storage and the pass
    /// decodes four whole photos at once. The worker walks it at once and again at each
    /// [`rescan`](Self::rescan).
    pub fn open_unwatched_at(root: &Path, cache: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_with(root, cache, How::Unwatched)
    }

    /// [`open_at`](Self::open_at) with its walks saying which photos are coming
    /// ([`Event::Coming`]) and that each has landed once its row is in, as a host tells a window
    /// elsewhere, which waits long enough for a large library to see it fill. A walk of a library
    /// here lands too soon for that and says what it read at its end.
    pub fn open_served_at(root: &Path, cache: &Path) -> Result<(Library, Receiver<Event>)> {
        Library::open_with(root, cache, How::Served)
    }

    fn open_with(root: &Path, cache: &Path, how: How) -> Result<(Library, Receiver<Event>)> {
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
            .name("violetear-library".to_string())
            .spawn(move || {
                report_end(&events, || {
                    match work(&worker_root, &db, news, &asked, &events, &stopped, how) {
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
        walk::walk(&mut index, root, "", &mut |_| {}, None, &stop)?;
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
    /// the folder never becomes a library, but for a rename's journal while it runs, which is
    /// played back here as a library's is. A thread of its own watches the folder, not its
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
        put_back(dir, &events);
        let mut listed = index.lock().unwrap_or_else(PoisonError::into_inner);
        let walked = walk::walk_alone(&mut listed, dir)?;
        drop(listed);
        if walked.unnamed > 0 {
            let _ = events.send(Event::Unnamed(walked.unnamed));
        }
        let _ = events.send(Event::Walked);
        let mut links = walked.links.unwrap_or_default();
        let (root, shared) = (dir.to_path_buf(), index.clone());
        std::thread::Builder::new()
            .name("violetear-loose".to_string())
            .spawn(move || {
                let _watching = watcher;
                // Until the library's `Stop`, as the watcher holds a sender too. A rescan lists the
                // folder again as dropped news does, and ends as a library's walk does.
                while let Ok(msg) = asked.recv() {
                    let (news, asked_for) = match msg {
                        Msg::News(news) => (news, false),
                        Msg::Rescan => (News::Rescan, true),
                        // No other process shares its index.
                        Msg::Content(_) | Msg::Wrote(..) => continue,
                        Msg::Stop => break,
                    };
                    match take_loose(&shared, &root, news, &mut links) {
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

    /// Every tag the photos have, the one on most of them first.
    pub fn tags(&self) -> Result<Vec<String>> {
        self.index().tags()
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

    /// The paths alone of what [`photos_under`](Self::photos_under) finds in the whole library.
    pub fn rels(&self, q: &Query) -> Result<Vec<String>> {
        self.index_for(q)?.rels(q)
    }

    /// The photos of the whole library that `q` matches, each with all its partners as the phone
    /// lists it ([`Index::pairs`]).
    pub fn pairs(&self, q: &Query) -> Result<Vec<Stack>> {
        self.index_for(q)?.pairs(q)
    }

    /// The photo at `rel` as the index holds it, `None` where it has no row.
    pub fn photo_at(&self, rel: &str) -> Result<Option<Photo>> {
        self.index().photo_at(rel)
    }

    /// The photos at `rels` as the index holds them, but for those it has no row of.
    pub fn photos_at(&self, rels: &[String]) -> Result<Vec<Photo>> {
        self.index().photos_at(rels)
    }

    /// Whether the library has a photo of `size` bytes taken at `taken`, in milliseconds by the
    /// camera's clock, wherever it lies and whatever it is named ([`Index::holds`]).
    pub fn holds(&self, size: u64, taken: i64) -> Result<bool> {
        self.index().holds(size, taken)
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it, `""`
    /// being the whole library, and how many have no capture time, or with a `burst_gap` how many
    /// stacks they make.
    pub fn timeline(
        &self,
        folder: &str,
        q: &Query,
        burst_gap: Option<Duration>,
    ) -> Result<Timeline> {
        self.index_for(q)?.timeline(folder, q, burst_gap)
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

    /// How many photos the analysis pass has yet to look at, for their measures and, with content
    /// search on, their vectors, so a search by content that found none can say what it may have
    /// missed.
    pub fn unlooked(&self) -> Result<usize> {
        Ok(self.index().lacking()?.len())
    }

    /// How many photos get a vector, a RAW as one with its rendered file and a video none, and how
    /// many of them still wait for it, [`Error::ContentOff`] without content search.
    pub fn vector_counts(&self) -> Result<(usize, usize)> {
        self.index().vector_counts()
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
        self.put_meta(rel, meta, &path)
    }

    /// Bring the row of the photo at `rel` up to the sidecars just written beside `path`.
    fn put_meta(&self, rel: &str, meta: &Meta, path: &Path) -> Result<()> {
        let mut index = self.index();
        index.set_meta(rel, meta, walk::xmp_stamp(path))?;
        if let Some(stat) = index.stat(rel)? {
            // Nobody hears it in a library opened for one command.
            let _ = self.inbox.send(Msg::Wrote(rel.to_string(), stat));
        }
        Ok(())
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
        self.put_meta(rel, &meta, &path)?;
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
    let _ = events.send(Event::WorkerGone(format!("indexing stopped: {why}")));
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
    how: How,
) -> Result<()> {
    let watched = how != How::Unwatched;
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
        tells: how == How::Served,
        analysers: watched
            .then(|| {
                rayon::ThreadPoolBuilder::new()
                    .num_threads(analysis::ANALYSE_THREADS)
                    .thread_name(|i| format!("violetear-analyse-{i}"))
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
        links: HashSet::new(),
        known: HashMap::new(),
    };
    put_back(root, events);
    let (unnamed, journals) = worker.walk("")?;
    // Those of renames without a library, whose folder is walked again as it was before them.
    for folder in journals {
        put_back(&root.join(&folder), events);
        worker.walk(&folder)?;
    }
    if unnamed > 0 {
        let _ = events.send(Event::Unnamed(unnamed));
    }
    let _ = events.send(Event::Walked);
    // Whether photos may wait for the analysis pass: any news may have brought some.
    let mut unanalysed = true;
    // Whether content search went on and the pass has yet to make every vector since.
    let mut filling = false;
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
                if !unanalysed && std::mem::take(&mut filling) {
                    let _ = events.send(Event::AllVectors);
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
            Msg::News(News::Rescan) => {
                let _ = events.send(Event::Walking(true));
                let walked = worker.walk("");
                let _ = events.send(Event::Walking(false));
                walked.map(|_| {
                    let _ = events.send(Event::Walked);
                })
            }
            Msg::Rescan => {
                let walked = worker.walk("");
                if !matches!(walked, Err(Error::Cancelled)) {
                    let _ = events.send(Event::Walked);
                }
                walked.map(|_| ())
            }
            Msg::News(News::Paths(paths)) => {
                let mut walking = false;
                let taken = worker.take(&paths, &mut walking);
                if walking {
                    let _ = events.send(Event::Walking(false));
                }
                taken
            }
            Msg::Content(content) => {
                filling = content.is_some();
                worker.set_content(content)
            }
            Msg::Wrote(rel, stat) => {
                worker.known.insert(rel, stat);
                continue;
            }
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
    /// Whether a walk tells what it lists and reads as it goes ([`How::Served`]).
    tells: bool,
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
    /// The library's file links, shown or not, as the last walk of all of it found them.
    links: HashSet<String>,
    /// The stat of each photo's row as the window last heard of it by the watcher's news or wrote it
    /// itself.
    known: HashMap<String, Stat>,
}

impl Worker<'_> {
    /// Walk the folder `dir`, `""` being the whole library, watching what it keeps, and answer how
    /// many photos it left out for their names and which folders below the root hold a rename's
    /// journal.
    fn walk(&mut self, dir: &str) -> Result<(usize, Vec<String>)> {
        self.lacking = None;
        // A link that goes may show another one elsewhere, which takes the whole library to tell.
        let under = |link: &String| link.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
        let dir = if self.links.iter().any(under) {
            ""
        } else {
            dir
        };
        let started = std::time::Instant::now();
        let (watcher, events) = (&mut self.watcher, self.events);
        let watch = &mut |d: &Path| {
            if watcher.as_mut().is_some_and(|w| w.watch(d)) {
                let _ = events.send(Event::Unwatched);
            }
        };
        let tell = self.tells.then_some(events);
        let walked = walk::walk(&mut self.index, self.root, dir, watch, tell, self.stop);
        if let (Err(_), Some(tell)) = (&walked, tell) {
            let _ = tell.send(Event::Coming(Vec::new()));
        }
        let mut walked = walked?;
        if let Some(links) = walked.links.take() {
            self.links = links.into_iter().collect();
        }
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
        let found = (walked.unnamed, std::mem::take(&mut walked.journals));
        report(self.events, walked);
        Ok(found)
    }

    /// Take in what the watcher says changed: a path that is or was a folder is walked, and a
    /// photo or sidecar has its photo's row brought up to date. The first walk says that it starts
    /// and sets `walking`.
    fn take(&mut self, paths: &[PathBuf], walking: &mut bool) -> Result<()> {
        self.lacking = None;
        let mut photos = Vec::new();
        let mut seen = HashSet::new();
        let mut listed = HashMap::new();
        for path in paths {
            let Some(rel) = rel_of(self.root, path) else {
                continue;
            };
            if path.is_dir() || self.index.has_folder(&rel)? {
                if !std::mem::replace(walking, true) {
                    let _ = self.events.send(Event::Walking(true));
                }
                self.walk(&rel)?;
                continue;
            }
            for photo in photos_of(self.root, rel, &mut listed) {
                if seen.insert(photo.clone()) {
                    photos.push(photo);
                }
            }
        }
        // One gone without a row, as it went before it was listed or was a link not shown, is told
        // of too, since a view may show it still.
        for rel in &photos {
            if self.index.stat(rel)?.is_none() && !self.root.join(rel).exists() {
                let _ = self.events.send(Event::Removed(rel.clone()));
            }
        }
        // News of a file link may hide or show another, which takes the whole library to tell.
        // ponytail: a walk of all for each, a link's target kept if a library of links feels it.
        let linked = |rel: &String| self.links.contains(rel) || self.root.join(rel).is_symlink();
        if photos.iter().any(linked) {
            if !std::mem::replace(walking, true) {
                let _ = self.events.send(Event::Walking(true));
            }
            return self.walk("").map(drop);
        }
        let mut walked = walk::sync(&mut self.index, self.root, &photos, self.stop)?;
        // A row may be up to date already, brought there by another process that shares the index, as
        // `violetear-cli` does, of which the window hears here alone.
        let told: HashSet<String> = walked.changed.iter().cloned().collect();
        for photo in photos {
            if let Some(stat) = self.index.stat(&photo)?
                && self.known.insert(photo.clone(), stat) != Some(stat)
                && !told.contains(&photo)
            {
                walked.changed.push(photo);
            }
        }
        report(self.events, walked);
        Ok(())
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

/// Put back what a rename stopped on its way left at `root` and say so to `events`, before the
/// photos are listed, each then under the name it had before.
fn put_back(root: &Path, events: &Sender<Event>) {
    let photos = crate::rename::recover(root);
    if photos > 0 {
        let _ = events.send(Event::PutBack(photos));
    }
}

/// Bring the `index` of the loose folder `dir` up to what its watch heard: the photos it names
/// directly in the folder, by themselves or by their sidecars, or the whole folder where the kernel
/// dropped news or it names one of the folder's `links`, which may hide or show another.
// ponytail: the index is held while the files read, so a read of the window's waits that long;
// read them first and write after if a folder of large RAWs makes that felt.
fn take_loose(
    index: &Mutex<Index>,
    dir: &Path,
    news: News,
    links: &mut Vec<String>,
) -> Result<Walked> {
    let mut index = index.lock().unwrap_or_else(PoisonError::into_inner);
    if let News::Paths(paths) = news {
        let mut listed = HashMap::new();
        let mut rels: Vec<String> = (paths.iter().filter_map(|path| rel_of(dir, path)))
            .filter(|rel| !rel.contains('/'))
            .flat_map(|rel| photos_of(dir, rel, &mut listed))
            .collect();
        rels.sort_unstable();
        rels.dedup();
        let linked = |rel: &String| links.contains(rel) || dir.join(rel).is_symlink();
        if !rels.iter().any(linked) {
            return walk::sync(&mut index, dir, &rels, &AtomicBool::new(false));
        }
    }
    let mut walked = walk::walk_alone(&mut index, dir)?;
    *links = walked.links.take().unwrap_or_default();
    Ok(walked)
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
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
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

    /// A served library says which photos are coming, the oldest first, before any lands and each as
    /// it does, and nothing twice, where one opened here says nothing of them.
    #[test]
    fn a_served_library_tells_what_is_coming_before_it_reads_it() {
        let root = library();
        let photo = root.path().join("Scans/new.jpg");
        fs::write(&photo, "").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        (fs::File::open(&photo).unwrap()).set_modified(old).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let (_served, events) = Library::open_served_at(root.path(), cache.path()).unwrap();
        let heard = until(&events, &Event::Walked);
        let Some(Event::Coming(coming)) = heard.first() else {
            panic!("{heard:?}");
        };
        assert_eq!(coming[0], "Scans/new.jpg");
        let landed = coming.iter().cloned().map(Event::Changed);
        let want: Vec<Event> = ([heard[0].clone()].into_iter())
            .chain(landed)
            .chain([Event::Walked])
            .collect();
        assert_eq!(heard, want);

        let cache = tempfile::tempdir().unwrap();
        let (_here, events) = Library::open_at(root.path(), cache.path()).unwrap();
        let heard = until(&events, &Event::Walked);
        assert_eq!(heard.len(), coming.len() + 1, "{heard:?}");
    }

    /// The photos no row can name, in a folder of such a name too, are counted once as the library
    /// opens, before its walk ends, and by no later one.
    #[test]
    fn an_open_says_how_many_photos_have_no_utf8_name() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let named = |name: &[u8]| root.path().join(OsStr::from_bytes(name));
        for folder in [&b"Caf\xe9/deep"[..], b".tr\xe9sor"] {
            fs::create_dir_all(named(folder)).unwrap();
        }
        for file in [
            &b"Scans/\xfc.jpg"[..],
            b"Caf\xe9/a.jpg",
            b"Caf\xe9/deep/b.MP4",
            b"Caf\xe9/notes.txt",
            b"Scans/\xfc.jpg.xmp",
            b".tr\xe9sor/c.jpg",
            b"Scans/.\xfc.jpg",
        ] {
            fs::write(named(file), "").unwrap();
        }
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        let mut heard = until(&events, &Event::Walked);
        heard.retain(|e| !matches!(e, Event::Changed(_)));
        assert_eq!(heard, [Event::Unnamed(3), Event::Walked]);
        library.rescan().unwrap();
        let heard = until(&events, &Event::Walked);
        assert!(!heard.contains(&Event::Unnamed(3)), "{heard:?}");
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

    /// A loose folder shows a photo once beside a link to it, and the link once it leads elsewhere,
    /// and says how many of its own photos it leaves out for their names.
    #[test]
    fn a_loose_folder_shows_a_linked_photo_once_and_says_what_it_leaves_out() {
        use std::os::unix::ffi::OsStrExt as _;
        let root = library();
        let alps = root.path().join("2025/2025-08 Alps");
        let raw = |name: &[u8]| alps.join(std::ffi::OsStr::from_bytes(name));
        fs::write(raw(b"\xff.jpg"), "x").unwrap();
        fs::create_dir(raw(b"\xfe")).unwrap();
        fs::write(raw(b"\xfe").join("a.jpg"), "x").unwrap();
        fs::copy(alps.join("IMG_0101.JPG"), root.path().join("away.jpg")).unwrap();
        std::os::unix::fs::symlink("IMG_0101.JPG", alps.join("best.jpg")).unwrap();
        let (loose, events) = Library::loose(&alps).unwrap();
        let heard = until(&events, &Event::Walked);
        assert_eq!(heard, [Event::Unnamed(1), Event::Walked]);
        let shown = |rel: &str| loose.photo_at(rel).unwrap().is_some();
        assert!(shown("IMG_0101.JPG") && !shown("best.jpg"));

        fs::remove_file(alps.join("best.jpg")).unwrap();
        std::os::unix::fs::symlink("../../away.jpg", alps.join("best.jpg")).unwrap();
        until(&events, &Event::Changed("best.jpg".to_string()));
        assert!(shown("best.jpg"));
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

    /// A rename whose process stopped in a loose folder is put back as the folder opens again,
    /// before its photos are listed, or as a library above it does, before that says it walked, and
    /// leaves nothing of its own there.
    #[test]
    fn a_rename_stopped_in_a_loose_folder_is_put_back_there_and_in_a_library_above() {
        let root = library();
        let alps = root.path().join("2025/2025-08 Alps");
        let left = || {
            let names = fs::read_dir(&alps).unwrap().flatten();
            let names = names.map(|e| e.file_name().to_string_lossy().into_owned());
            names
                .filter(|n| n.starts_with(".violetear-rename-"))
                .count()
        };
        // One photo parked and one that has landed.
        let stop = || {
            let mut text = "4194304\x000".to_string();
            for (from, at, to) in [
                (
                    "IMG_0101.JPG",
                    ".violetear-rename-4194304-0-0",
                    "trip-01.JPG",
                ),
                ("IMG_0102.JPG", "trip-02.JPG", "trip-02.JPG"),
            ] {
                fs::rename(alps.join(from), alps.join(at)).unwrap();
                let crate::fs::Etag {
                    mtime_ns,
                    size,
                    ino,
                } = crate::fs::Etag::of(&alps.join(at)).unwrap();
                text.push_str(&format!("\0{mtime_ns}\0{size}\0{ino}\0{from}\0{to}"));
            }
            // A pid above the kernel's largest, which no process has.
            fs::write(alps.join(".violetear-rename-4194304-0.journal"), text).unwrap();
        };
        stop();
        let (loose, events) = Library::loose(&alps).unwrap();
        let heard = until(&events, &Event::Walked);
        assert_eq!(heard, [Event::PutBack(2), Event::Walked]);
        assert!(loose.photo_at("IMG_0101.JPG").unwrap().is_some());
        assert_eq!(left(), 0);
        drop(loose);

        stop();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        let heard = until(&events, &Event::Walked);
        assert!(heard.contains(&Event::PutBack(2)), "{heard:?}");
        let listed = |name: &str| {
            let photo = library.photo_at(&format!("2025/2025-08 Alps/{name}"));
            photo.unwrap().is_some()
        };
        assert!(listed("IMG_0101.JPG") && listed("IMG_0102.JPG") && !listed("trip-02.JPG"));
        assert_eq!(left(), 0);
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

    /// The watcher's news of a link that goes shows the next link to its file, while its delete
    /// and a rename of the one shown leave the file and the link not shown as they are.
    #[test]
    fn a_link_that_goes_shows_the_next_one_to_its_file() {
        let root = library();
        let outside = tempfile::tempdir_in("/tmp").unwrap();
        let file = outside.path().join("IMG_1.jpg");
        fs::write(&file, "x").unwrap();
        for rel in ["Scans/a.jpg", "Scans/b.jpg", "Scans/c.jpg"] {
            std::os::unix::fs::symlink(&file, root.path().join(rel)).unwrap();
        }
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let scans = |library: &Library| {
            let photos = library.photos("Scans", &Query::default()).unwrap();
            photos.into_iter().map(|p| p.rel).collect::<Vec<_>>()
        };
        let others = ["Scans/negative-1.tif", "Scans/postcard-1.png"];
        assert_eq!(scans(&library), [&["Scans/a.jpg"][..], &others].concat());
        crate::trash::delete(root.path(), &["Scans/a.jpg".to_string()]).unwrap();
        until(&events, &Event::Changed("Scans/b.jpg".into()));
        assert_eq!(scans(&library), [&["Scans/b.jpg"][..], &others].concat());
        let plan = crate::rename::plan(root.path(), &["Scans/b.jpg".into()], "z").unwrap();
        crate::rename::run(&plan).unwrap();
        until(&events, &Event::Changed("Scans/c.jpg".into()));
        assert_eq!(fs::read(&file).unwrap(), b"x");
        assert!(root.path().join("Scans/c.jpg").is_symlink());
        assert!(root.path().join("Scans/z.jpg").is_symlink());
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
        // One that came back and went again before it was listed is told of too.
        let news = News::Paths(vec![path("Scans/new.jpg")]);
        library.inbox.send(Msg::News(news)).unwrap();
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
        let heard = until(&events, &Event::Folders);
        // Its walk says that it starts and ends.
        assert!(heard.contains(&Event::Walking(true)), "{heard:?}");
        assert_eq!(events.recv(), Ok(Event::Walking(false)));
        assert!(empty());
        fs::remove_dir(path("Empty")).unwrap();
        until(&events, &Event::Folders);
        assert!(!empty());
        // So does the whole library's once the kernel dropped news.
        library.inbox.send(Msg::News(News::Rescan)).unwrap();
        let heard = until(&events, &Event::Walked);
        assert!(
            heard.ends_with(&[Event::Walking(true), Event::Walking(false), Event::Walked]),
            "{heard:?}"
        );
    }

    /// A write of another process, as `violetear-cli` makes one, brings the row they share up to
    /// date itself, so only the watcher's news tells the window, while a write of its own stays
    /// silent.
    #[test]
    fn the_window_hears_of_another_process_write_and_not_of_its_own() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let (library, events) = Library::open_at(root.path(), cache.path()).unwrap();
        until(&events, &Event::Walked);
        let other = Library::open_once_at(root.path(), cache.path()).unwrap();
        let (first, second) = ("2025/2025-08 Alps/IMG_0101.JPG", "Scans/z.jpg");
        fs::write(root.path().join(second), "x").unwrap();
        until(&events, &Event::Changed(second.to_string()));
        let rated = |stars| Meta {
            rating: Some(stars),
            ..Meta::default()
        };
        library.set_meta(first, &rated(3)).unwrap();
        other.set_meta(second, &rated(4)).unwrap();
        let heard = until(&events, &Event::Changed(second.to_string()));
        assert!(!heard.contains(&Event::Changed(first.to_string())));
        other.set_meta(first, &rated(5)).unwrap();
        until(&events, &Event::Changed(first.to_string()));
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
            copyright: "© Jane Doe".to_string(),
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
}
