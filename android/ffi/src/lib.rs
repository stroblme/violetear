//! The shared library the Android app loads, violetear's core behind UniFFI, as much of it as the
//! phone shows. Every call blocks, so Kotlin makes each off its main thread.
//!
//! A panic in a call does not take the app down unseen. UniFFI catches it at the boundary and
//! Kotlin throws it as an `InternalException` carrying the panic's message, which the app says
//! as it says a [`VioletearError`]. One on the library's worker ends the worker, which says why in
//! [`Event::WorkerGone`].

mod camera;
mod content;
mod edit;
mod map;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use violetear_core::photo::{Flag, Kind, Meta, Photo};
use violetear_core::query::{self, Query};
use violetear_core::{index, library, motion, share, stack, thumb, trash};

use crate::content::{ContentCount, ContentModel};

uniffi::setup_scaffolding!();

/// The core's warnings, a failed rescan's reason among them, into logcat, where Android keeps an
/// app's log, as nothing else on the phone receives them. Set once, the first open's.
#[cfg(target_os = "android")]
fn log_to_logcat() {
    struct Logcat;
    impl std::io::Write for Logcat {
        fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
            #[link(name = "log")]
            unsafe extern "C" {
                fn __android_log_write(
                    priority: i32,
                    tag: *const std::ffi::c_char,
                    text: *const std::ffi::c_char,
                ) -> i32;
            }
            // `ANDROID_LOG_WARN`, which a warning is.
            const WARN: i32 = 5;
            let text = String::from_utf8_lossy(line).trim_end().replace('\0', "");
            if let Ok(text) = std::ffi::CString::new(text) {
                // SAFETY: both strings are NUL-terminated and outlive the call.
                unsafe { __android_log_write(WARN, c"violetear".as_ptr(), text.as_ptr()) };
            }
            Ok(line.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _ = (tracing_subscriber::fmt())
        .with_writer(|| Logcat)
        .without_time()
        .with_max_level(tracing_subscriber::filter::LevelFilter::WARN)
        .try_init();
}

/// Why a call failed, in the core's words, which read as the end of "Cannot <what>: <why>".
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum VioletearError {
    #[error("{reason}")]
    Failed { reason: String },
    /// A `shows:` was asked of a library that has no [`ContentModel`].
    #[error("content search is off for this library")]
    ContentOff,
}

impl From<violetear_camera::Error> for VioletearError {
    fn from(e: violetear_camera::Error) -> Self {
        VioletearError::Failed {
            reason: e.to_string(),
        }
    }
}

impl From<violetear_core::Error> for VioletearError {
    fn from(e: violetear_core::Error) -> Self {
        match e {
            violetear_core::Error::ContentOff => VioletearError::ContentOff,
            e => VioletearError::Failed {
                reason: e.to_string(),
            },
        }
    }
}

type Answer<T> = Result<T, VioletearError>;

/// What the library's worker says, narrowed to what the phone acts on.
#[derive(Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Event {
    /// A walk over the whole library ended, the first or a rescan's.
    Walked,
    /// Photos or folders changed, so the listing is out of date.
    Changed,
    /// The open's walk left out this many photos, as their names or those of the folders they lie
    /// in are no UTF-8.
    Unnamed { count: u32 },
    /// The worker ended, and why, so nothing reads the library until it is opened again.
    WorkerGone { why: String },
}

impl Event {
    fn of(event: library::Event) -> Option<Event> {
        match event {
            library::Event::Walked => Some(Event::Walked),
            library::Event::Changed(_) | library::Event::Removed(_) | library::Event::Folders => {
                Some(Event::Changed)
            }
            library::Event::WorkerGone(why) => Some(Event::WorkerGone { why }),
            library::Event::Unnamed(count) => Some(Event::Unnamed {
                count: count as u32,
            }),
            // A phone's library has neither the watcher nor the analysis pass, and the walk after
            // a rename put back reports the photos it moved.
            library::Event::Unwatched
            | library::Event::Walking(_)
            | library::Event::Coming(_)
            | library::Event::Analysed { .. }
            | library::Event::AllVectors
            | library::Event::PutBack(_) => None,
        }
    }
}

/// Pick or reject, the culling decision, the core's own.
#[uniffi::remote(Enum)]
pub enum Flag {
    None,
    Pick,
    Reject,
}

/// What a tile says of the files it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Mark {
    Raw,
    Video,
}

/// A photo as the phone lists it, a RAW+JPEG pair as its JPEG, as the desktop's closed stack.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct PhotoRow {
    /// The path relative to the library's root, with `/` between folders, which names the file
    /// and its folder.
    pub rel: String,
    /// The other files of its folder that share its stem, which its rating and its flag reach
    /// and which go to the trash with it.
    pub partners: Vec<String>,
    /// The day it was taken, `YYYY-MM-DD` on the camera's clock, a partner's where the file holds no
    /// time, and `None` where neither does.
    pub day: Option<String>,
    /// 1 to 5, 0 unrated.
    pub stars: u8,
    pub flag: Flag,
    pub mark: Option<Mark>,
    /// Where it was taken, a partner's place where the file holds none.
    pub place: Option<Place>,
    /// The file's mtime, which tells a picture of it kept in memory from one of the file since
    /// changed.
    pub stamp: i64,
}

impl PhotoRow {
    fn of(pair: stack::Stack) -> PhotoRow {
        let mark = match pair.top().kind {
            Kind::Video => Some(Mark::Video),
            _ => (pair.photos.iter())
                .any(|p| p.kind == Kind::Raw)
                .then_some(Mark::Raw),
        };
        let first = pair.photos.iter().filter_map(|p| p.exif.taken).min();
        let taken = pair.top().exif.taken.or(first);
        let gps = pair.photos.iter().find_map(|p| p.exif.gps);
        let mut files = pair.photos.into_iter();
        let top = files.next().expect("a stack has a top");
        PhotoRow {
            day: taken.map(|taken| taken.date().to_string()),
            stars: top.meta.rating.unwrap_or(0),
            flag: top.meta.flag,
            mark,
            place: gps.map(|(lat, lon)| Place { lat, lon }),
            stamp: top.mtime_ns,
            rel: top.rel,
            partners: files.map(|p| p.rel).collect(),
        }
    }
}

/// What Details says of a photo, the camera's own numbers, `None` or empty where it says nothing.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct Details {
    /// When it was taken on the camera's clock, `YYYY-MM-DDTHH:MM:SS`.
    pub taken: Option<String>,
    pub camera: String,
    pub lens: String,
    pub focal_mm: Option<f32>,
    pub aperture: Option<f32>,
    pub exposure_s: Option<f32>,
    pub iso: Option<u32>,
    /// Upright, 0 where the file does not say.
    pub width: u32,
    pub height: u32,
    /// The file's bytes.
    pub size: u64,
    pub place: Option<Place>,
}

/// Where a photo was taken, in degrees, north and east positive.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct Place {
    pub lat: f64,
    pub lon: f64,
}

impl Details {
    fn of(photo: Photo) -> Details {
        let exif = photo.exif;
        let (width, height) = match exif.orientation {
            5..=8 => (exif.height, exif.width),
            _ => (exif.width, exif.height),
        };
        Details {
            taken: exif
                .taken
                .map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string()),
            camera: exif.camera(),
            lens: exif.lens,
            focal_mm: exif.focal_mm,
            aperture: exif.aperture,
            exposure_s: exif.exposure_s,
            iso: exif.iso,
            width,
            height,
            size: photo.size,
            place: exif.gps.map(|(lat, lon)| Place { lat, lon }),
        }
    }
}

/// A tag and how many photos carry it.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct Tag {
    /// Its levels with `/` between them, as `places/beach`.
    pub name: String,
    pub count: u32,
}

/// A picture of the photo at `path`, as of a RAW Android's own decoder reads nothing of, kept
/// under `cache` as the desktop keeps thumbnails, no smaller than `edge` up to 1024 pixels.
#[uniffi::export]
pub fn thumbnail(path: String, cache: String, edge: u32) -> Answer<String> {
    let made = thumb::thumbnail(Path::new(&cache), Path::new(&path), edge)?;
    Ok(made.display().to_string())
}

/// Which bytes of a motion photo are its clip.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct Clip {
    pub start: u64,
    pub length: u64,
}

/// The clip in the photo at `path`, `None` for a still alone or a file that does not read.
#[uniffi::export]
pub fn clip(path: String) -> Option<Clip> {
    let clip = motion::clip(&mut std::fs::File::open(path).ok()?)?;
    Some(Clip {
        start: clip.start,
        length: clip.end - clip.start,
    })
}

/// A library open on the phone, named apart from JNA's `Library`, which the bindings import.
/// Kotlin's `close()`, which UniFFI gives every object, lets go of it, which stops its worker at
/// the next folder it takes up.
#[derive(uniffi::Object)]
pub struct PhotoLibrary {
    inner: library::Library,
    /// `Send` but not `Sync`, and drained by one caller ([`PhotoLibrary::next_events`]).
    events: Mutex<Receiver<library::Event>>,
}

#[uniffi::export]
impl PhotoLibrary {
    /// Open the library at `root`, its index under `cache`, with neither the watcher nor the
    /// analysis pass, since inotify loses events on Android's shared storage and the pass decodes
    /// four whole photos at once. Its worker walks it at once and again at each
    /// [`rescan`](Self::rescan).
    #[uniffi::constructor]
    pub fn open(root: String, cache: String) -> Answer<Self> {
        #[cfg(target_os = "android")]
        log_to_logcat();
        let (inner, events) =
            library::Library::open_unwatched_at(Path::new(&root), Path::new(&cache))?;
        Ok(PhotoLibrary {
            inner,
            events: Mutex::new(events),
        })
    }

    /// The events waiting, after up to `timeout_ms` for the first, and none once that passed.
    /// A worker that ended has no more to say, so the wait is then the whole timeout, which keeps
    /// a caller's loop from spinning.
    pub fn next_events(&self, timeout_ms: u64) -> Vec<Event> {
        let events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let timeout = Duration::from_millis(timeout_ms);
        let first = match events.recv_timeout(timeout) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Vec::new(),
            Err(RecvTimeoutError::Disconnected) => {
                std::thread::sleep(timeout);
                return Vec::new();
            }
        };
        let mut narrowed: Vec<Event> = (std::iter::once(first).chain(events.try_iter()))
            .filter_map(Event::of)
            .collect();
        // A walk's every photo is one `Changed`, and one of a run says it all.
        narrowed.dedup();
        narrowed
    }

    /// The photos `query` finds in the whole library, in the desktop's query language, every one
    /// for `""`, newest first, those with no capture time last. A pair is found whole as soon as one
    /// of its files is. A query that [`ranks`](content::ranks) comes with the closest match first,
    /// whatever the days, and fails as [`VioletearError::ContentOff`] without a model.
    pub fn photos(&self, query: String) -> Answer<Vec<PhotoRow>> {
        let query = Query::parse(&query);
        let mut pairs = self.inner.pairs(&query)?;
        if !query::ranks(&query) {
            pairs.reverse();
        }
        Ok(pairs.into_iter().map(PhotoRow::of).collect())
    }

    /// Have a `shows:` answered with `model` from now on, or with `None` fail again. The vectors are
    /// those a [`ContentPass`](content::ContentPass) made, each found by the first search after it.
    pub fn set_content(&self, model: Option<Arc<ContentModel>>) -> Answer<()> {
        Ok(self.inner.set_content(model.map(|model| model.0.clone()))?)
    }

    /// How far the library's photos have their vectors, from the index alone, about 0.1 s for 50,000
    /// photos on a desktop. It fails as a `shows:` does without a model.
    pub fn content_count(&self) -> Answer<ContentCount> {
        let (photos, waiting) = self.inner.vector_counts()?;
        Ok(ContentCount {
            photos: photos as u32,
            waiting: waiting as u32,
        })
    }

    /// The library's folders by their paths, without its root.
    pub fn folders(&self) -> Answer<Vec<String>> {
        let mut folders = self.inner.folders()?;
        folders.retain(|folder| !folder.is_empty());
        Ok(folders)
    }

    /// The tags the photos carry, by name, a pair counted once as [`photos`](Self::photos) lists it.
    pub fn tags(&self) -> Answer<Vec<Tag>> {
        let mut pairs: BTreeMap<String, HashSet<String>> = BTreeMap::new();
        for photo in self.inner.photos_under("", &Query::default())? {
            for tag in photo.meta.tags {
                let stem = index::stem(&photo.rel).to_string();
                pairs.entry(tag).or_default().insert(stem);
            }
        }
        let count = |(name, pairs): (String, HashSet<String>)| Tag {
            name,
            count: pairs.len() as u32,
        };
        Ok(pairs.into_iter().map(count).collect())
    }

    /// What the index knows of the photo at `rel`.
    pub fn details(&self, rel: String) -> Answer<Details> {
        let photo = self.inner.photo_at(&rel)?;
        Ok(Details::of(
            photo.ok_or(violetear_core::Error::NotFound(rel))?,
        ))
    }

    /// Give each of `rels` `stars`, 0 taking them away, as the desktop's culling keys do.
    pub fn rate(&self, rels: Vec<String>, stars: u8) -> Answer<()> {
        self.edit(rels, |meta| meta.set_rating(stars))
    }

    /// Pick, reject or unflag each of `rels`, as the desktop's culling keys do.
    pub fn flag(&self, rels: Vec<String>, flag: Flag) -> Answer<()> {
        self.edit(rels, |meta| meta.set_flag(flag))
    }

    /// The sidecars of the photo at `rel` that are there, its own and a RAW's Lightroom one.
    pub fn sidecars(&self, rel: String) -> Answer<Vec<String>> {
        let files = trash::files(self.inner.root(), &[rel])?;
        let sidecars = files.iter().skip(1);
        Ok(sidecars.map(|file| file.display().to_string()).collect())
    }

    /// Write a copy of the photo at `rel` without its place to `dest`, its picture untouched,
    /// which a JPEG alone can give.
    pub fn copy_without_place(&self, rel: String, dest: String) -> Answer<()> {
        let copy = share::without_place(&self.inner.root().join(&rel))?;
        std::fs::write(&dest, copy).map_err(|e| VioletearError::Failed {
            reason: format!("{dest}: {e}"),
        })
    }

    /// Walk the whole library again, which reports through the same events and ends in
    /// [`Event::Walked`].
    pub fn rescan(&self) -> Answer<()> {
        Ok(self.inner.rescan()?)
    }
}

impl PhotoLibrary {
    /// Write what `change` makes of each of `rels` into its sidecar, that field alone over what
    /// the sidecar holds by then.
    fn edit(&self, rels: Vec<String>, change: impl Fn(&mut Meta)) -> Answer<()> {
        for rel in rels {
            let Some(photo) = self.inner.photo_at(&rel)? else {
                return Err(violetear_core::Error::NotFound(rel).into());
            };
            let mut after = photo.meta.clone();
            change(&mut after);
            self.inner.edit_meta(&rel, &photo.meta, &after)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn text(path: &Path) -> String {
        path.display().to_string()
    }

    /// How long a test waits at most for what has to come, far longer than a busy machine takes.
    pub(crate) const LONG: Duration = Duration::from_secs(120);

    /// The events up to and with [`Event::Walked`], which has to come within [`LONG`].
    pub(crate) fn walked(library: &PhotoLibrary) -> Vec<Event> {
        let (started, mut seen) = (Instant::now(), Vec::new());
        while !seen.contains(&Event::Walked) {
            assert!(started.elapsed() < LONG, "no walk's end, only {seen:?}");
            seen.extend(library.next_events(1_000));
        }
        seen
    }

    /// The generated library lists newest first, and a photo landing on it shows at a rescan.
    #[test]
    fn a_library_lists_newest_first_and_takes_in_a_photo_at_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        if !violetear_core::testing::generate(&root) {
            return;
        }
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        let photos = library.photos(String::new()).unwrap();
        let days: Vec<_> = photos.iter().map(|photo| photo.day.clone()).collect();
        let mut newest_first = days.clone();
        newest_first.sort_by(|a, b| b.cmp(a));
        assert_eq!(days, newest_first);
        assert!(days[0].is_some());

        std::fs::copy(root.join(&photos[0].rel), root.join("landed.jpg")).unwrap();
        library.rescan().unwrap();
        assert_eq!(walked(&library), [Event::Changed, Event::Walked]);
        let rels: Vec<_> = (library.photos(String::new()).unwrap())
            .into_iter()
            .map(|photo| photo.rel)
            .collect();
        assert!(rels.contains(&"landed.jpg".to_string()), "{rels:?}");
    }

    /// An open says how many photos it left out for their names, and no rescan says it again.
    #[test]
    fn an_open_says_how_many_photos_have_no_utf8_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        violetear_core::testing::unnamed(&root);
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        let unnamed = Event::Unnamed { count: 3 };
        assert_eq!(walked(&library), [unnamed, Event::Walked]);
        library.rescan().unwrap();
        assert_eq!(walked(&library), [Event::Walked]);
    }

    /// A RAW+JPEG pair is one row, whose rating reaches both sidecars as a closed stack's does on
    /// the desktop, and a search finds it by that.
    #[test]
    fn a_pair_is_one_photo_whose_rating_reaches_both_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        if !violetear_core::testing::generate(&root) {
            return;
        }
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        let (jpeg, raw) = (
            "2025/2025-08 Alps/IMG_0106.JPG",
            "2025/2025-08 Alps/IMG_0106.CR3",
        );
        let row = |query: &str| {
            let mut rows = library.photos(query.to_string()).unwrap();
            rows.retain(|row| row.rel == jpeg || row.rel == raw);
            assert!(rows.len() < 2, "{rows:?}");
            rows.pop()
        };
        let pair = row("").unwrap();
        assert_eq!((pair.rel.as_str(), pair.mark), (jpeg, Some(Mark::Raw)));
        assert_eq!(pair.partners, [raw]);
        // The RAW says no time of its own.
        assert_eq!(row("taken:2025-08").unwrap().partners, [raw]);

        let files = vec![jpeg.to_string(), raw.to_string()];
        library.rate(files.clone(), 4).unwrap();
        for file in [jpeg, raw] {
            let meta = violetear_core::sidecar::read(&root.join(file)).unwrap();
            assert_eq!(meta.rating, Some(4), "{file}");
        }
        assert_eq!(
            row("rating:4 folder:\"2025/2025-08 Alps\"").unwrap().stars,
            4
        );
        library.flag(files, Flag::Reject).unwrap();
        let rejected = row("flag:reject").unwrap();
        assert_eq!((rejected.stars, rejected.flag), (0, Flag::Reject));
        assert!(row("rating:4").is_none());
        // Its own sidecar and Lightroom's.
        assert_eq!(library.sidecars(raw.to_string()).unwrap().len(), 2);
        assert!(library.rate(vec!["gone.jpg".to_string()], 1).is_err());
    }

    /// A search that one file of a pair matches lists the pair as the library does, so what is done to
    /// it there reaches both files, with the stars and the flag of the file found, whose own the
    /// desktop shows.
    #[test]
    fn a_search_one_file_of_a_pair_matches_shows_the_pair() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        if !violetear_core::testing::generate(&root) {
            return;
        }
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        let raw = "2025/2025-08 Alps/IMG_0106.CR3".to_string();
        let meta = Meta {
            tags: vec!["one sidecar".to_string()],
            ..Default::default()
        };
        library.inner.set_meta(&raw, &meta).unwrap();
        library.rate(vec![raw.clone()], 5).unwrap();
        library.flag(vec![raw.clone()], Flag::Pick).unwrap();
        let all = library.photos(String::new()).unwrap();
        let (raws, jpegs) = ((5, Flag::Pick), (0, Flag::None));
        for (query, shown) in [
            ("path:0106", jpegs),
            ("kind:raw", raws),
            ("-kind:raw", jpegs),
            ("rating:5 path:0106", raws),
            ("-rating:5", jpegs),
            ("flag:pick", raws),
            ("-flag:pick", jpegs),
            ("tag:\"one sidecar\"", raws),
            ("-tag:\"one sidecar\"", jpegs),
            ("0106.CR3", raws),
        ] {
            let mut found = library.photos(query.to_string()).unwrap();
            let pair = found.iter().find(|row| row.partners.contains(&raw));
            let pair = pair.unwrap_or_else(|| panic!("{query}: {found:?}"));
            assert_eq!((pair.stars, pair.flag), shown, "{query}");
            // The rest of a pair's row is as the library lists it, neither JPEG being rated.
            for row in found.iter_mut().filter(|row| !row.partners.is_empty()) {
                (row.stars, row.flag) = jpegs;
            }
            let listed: Vec<_> = all.iter().filter(|row| found.contains(row)).collect();
            assert_eq!(found.iter().collect::<Vec<_>>(), listed, "{query}");
        }
    }

    /// The map shows a pair where either of its files was taken, whichever of them a search finds.
    #[test]
    fn a_pair_has_the_place_of_either_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        for name in ["a.CR3", "a.JPG", "b.JPG"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        let meta = Meta {
            gps: Some(violetear_core::photo::Gps {
                lat: -16.5,
                lon: 179.5,
                ele: None,
            }),
            ..Default::default()
        };
        library.inner.set_meta("a.CR3", &meta).unwrap();
        let (lat, lon) = (-16.5, 179.5);
        for query in ["path:a", "path:a kind:image", "path:a kind:raw"] {
            let rows = library.photos(query.to_string()).unwrap();
            assert_eq!((rows.len(), rows[0].rel.as_str()), (1, "a.JPG"), "{query}");
            assert_eq!(rows[0].place, Some(Place { lat, lon }), "{query}");
        }
        let rows = library.photos("path:b".to_string()).unwrap();
        assert_eq!(rows[0].place, None);
    }

    /// Browse counts what the grid then shows, so a pair with a tag in both sidecars is one.
    #[test]
    fn a_tag_counts_a_pair_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        for name in ["a.CR3", "a.JPG", "b.JPG"] {
            std::fs::write(root.join(name), b"").unwrap();
        }
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        for (name, tags) in [
            ("a.CR3", &["raw", "trip"][..]),
            ("a.JPG", &["trip"]),
            ("b.JPG", &["trip"]),
        ] {
            let meta = Meta {
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                ..Default::default()
            };
            library.inner.set_meta(name, &meta).unwrap();
        }
        let tags = library.tags().unwrap().into_iter();
        let counts: Vec<_> = tags.map(|tag| (tag.name, tag.count)).collect();
        assert_eq!(counts, [("raw".to_string(), 1), ("trip".to_string(), 2)]);
    }

    /// The grid has one header a day, so a RAW without a time of its own stands under its partner's
    /// day, also where a search finds the RAW alone.
    #[test]
    fn each_day_comes_once_and_the_undated_last() {
        use violetear_core::testing::{cr3, mp4};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        let write = |name: &str, bytes: &[u8]| std::fs::write(root.join(name), bytes).unwrap();
        write("a.CR3", &cr3("2025:08:01 12:00:00"));
        write("b.CR3", b"");
        // 2025-08-03 06:43:56 UTC.
        write("b.MP4", &mp4(3_837_048_236, &[]));
        write("c.CR3", &cr3("2025:08:05 12:00:00"));
        write("d.CR3", b"");
        let library = PhotoLibrary::open(text(&root), text(&dir.path().join("cache"))).unwrap();
        walked(&library);
        let days = |query: &str| -> Vec<Option<String>> {
            let rows = library.photos(query.to_string()).unwrap();
            rows.into_iter().map(|row| row.day).collect()
        };
        let day = |day: u8| Some(format!("2025-08-0{day}"));
        assert_eq!(days(""), [day(5), day(3), day(1), None]);
        assert_eq!(days("kind:raw"), days(""));
    }

    /// A folder that is not there is refused with the core's sentence.
    #[test]
    fn a_folder_that_is_not_there_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let refused = PhotoLibrary::open(text(&missing), text(dir.path())).err();
        let reason = format!("{} does not exist", missing.display());
        assert!(
            matches!(&refused, Some(VioletearError::Failed { reason: r }) if *r == reason),
            "{refused:?}"
        );
    }

    /// A root that is no folder opens, its worker ends saying why, and a drain after that waits
    /// out its timeout.
    #[test]
    fn a_root_that_is_no_folder_ends_the_worker_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo.jpg");
        std::fs::write(&file, "x").unwrap();
        let library = PhotoLibrary::open(text(&file), text(dir.path())).unwrap();
        let events = library.next_events(LONG.as_millis() as u64);
        assert!(
            matches!(&events[..], [Event::WorkerGone { why }] if why.ends_with("does not exist")),
            "{events:?}"
        );
        let started = Instant::now();
        assert!(library.next_events(100).is_empty());
        assert!(started.elapsed() >= Duration::from_millis(100));
        // The worker's thread lets go of its inbox a moment after its events.
        while library.rescan().is_ok() {
            assert!(
                started.elapsed() < LONG,
                "a worker that ended still took a rescan"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
