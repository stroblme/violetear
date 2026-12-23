//! The shared library the Android app loads, colibri's core behind UniFFI, as much of it as the
//! phone shows. Every call blocks, so Kotlin makes each off its main thread.
//!
//! A panic in a call does not take the app down unseen. UniFFI catches it at the boundary and
//! Kotlin throws it as an `InternalException` carrying the panic's message, which the app says
//! as it says a [`ColibriError`]. One on the library's worker ends the worker, which says why in
//! [`Event::WorkerGone`].

use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use colibri_core::library;
use colibri_core::query::Query;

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
                unsafe { __android_log_write(WARN, c"colibri".as_ptr(), text.as_ptr()) };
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
pub enum ColibriError {
    #[error("{reason}")]
    Failed { reason: String },
}

impl From<colibri_core::Error> for ColibriError {
    fn from(e: colibri_core::Error) -> Self {
        ColibriError::Failed {
            reason: e.to_string(),
        }
    }
}

type Answer<T> = Result<T, ColibriError>;

/// What the library's worker says, narrowed to what the phone acts on.
#[derive(Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Event {
    /// A walk over the whole library ended, the first or a rescan's.
    Walked,
    /// Photos or folders changed, so the listing is out of date.
    Changed,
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
            // A phone's library has neither the watcher nor the analysis pass, and the walk after
            // a rename put back reports the photos it moved.
            library::Event::Unwatched
            | library::Event::Analysed { .. }
            | library::Event::PutBack(_) => None,
        }
    }
}

/// A photo as the phone lists it.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct PhotoRow {
    /// The path relative to the library's root, with `/` between folders, which names the file
    /// and its folder.
    pub rel: String,
    /// The day it was taken, `YYYY-MM-DD` on the camera's clock, `None` where it holds no time.
    pub day: Option<String>,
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

    /// The photos in `folder` and every folder below it, `""` being the whole library, newest
    /// first, those with no capture time last.
    pub fn photos(&self, folder: String) -> Answer<Vec<PhotoRow>> {
        let photos = self.inner.photos_under(&folder, &Query::default())?;
        let rows = photos.into_iter().rev().map(|photo| PhotoRow {
            day: photo.exif.taken.map(|taken| taken.date().to_string()),
            rel: photo.rel,
        });
        Ok(rows.collect())
    }

    /// Walk the whole library again, which reports through the same events and ends in
    /// [`Event::Walked`].
    pub fn rescan(&self) -> Answer<()> {
        Ok(self.inner.rescan()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn text(path: &Path) -> String {
        path.display().to_string()
    }

    /// The events up to and with [`Event::Walked`], which has to come within ten seconds.
    fn walked(library: &PhotoLibrary) -> Vec<Event> {
        let mut seen = Vec::new();
        while !seen.contains(&Event::Walked) {
            let batch = library.next_events(10_000);
            assert!(!batch.is_empty(), "no walk's end, only {seen:?}");
            seen.extend(batch);
        }
        seen
    }

    /// The generated library lists newest first, and a photo landing on it shows at a rescan.
    #[test]
    fn a_library_lists_newest_first_and_takes_in_a_photo_at_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        if !colibri_core::testing::generate(&root) {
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

    /// A folder that is not there is refused with the core's sentence.
    #[test]
    fn a_folder_that_is_not_there_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let refused = PhotoLibrary::open(text(&missing), text(dir.path())).err();
        let reason = format!("{} does not exist", missing.display());
        assert!(
            matches!(&refused, Some(ColibriError::Failed { reason: r }) if *r == reason),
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
        let events = library.next_events(10_000);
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
                started.elapsed() < Duration::from_secs(10),
                "a worker that ended still took a rescan"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
