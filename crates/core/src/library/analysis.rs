//! The analysis pass of a library's worker.
//!
//! Once a walk is done the worker measures each rendered photo it has not measured at its mtime
//! (`quality`), a small batch at a time between the watcher's news, and with content search on
//! makes the vector of each photo the store knows none of (`content`), and between those batches
//! the vectors of the words it suggests tags by.

use std::panic::{UnwindSafe, catch_unwind};
use std::path::Path;

use rusqlite::Transaction;

use super::{Content, Event, Model, Worker, attach};
use crate::fs::Etag;
use crate::index::{self, Lacking, Vector};
use crate::quality::{self, Measures};
use crate::{Result, similar};

/// Photos the analysis pass looks at between two looks at the worker's inbox, so a stop or the
/// watcher's news waits for a few decodes at most.
const ANALYSE_BATCH: usize = 16;

/// The analysis pass's threads, each holding a whole decoded photo, about 72 MB for a 24 MP
/// JPEG, so four keep its memory bounded and leave the other cores to the window.
pub(super) const ANALYSE_THREADS: usize = 4;

/// Words the pass makes the vectors of after each batch of photos, about a second's work on a busy
/// machine, so neither waits long for the other.
#[cfg(feature = "content")]
const WORD_BATCH: usize = 8;

impl Worker<'_> {
    /// Take up content search with `content` or let go of it, but in a library without a pass, whose
    /// worker makes no vectors.
    pub(super) fn set_content(&mut self, content: Option<Content>) -> Result<()> {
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

    /// Look at a batch of the photos the analysis pass has yet to ([`measure`](Self::measure)).
    /// Whether more may wait. A pass that stops with photos its last batch said were left, as they
    /// went from the library or the batch failed, says it ended with a batch of none all the same,
    /// so the window lets go of its bar.
    pub(super) fn analyse(&mut self) -> Result<bool> {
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
            if photo.measures {
                index::put_measures(&tx, photo.id, photo.mtime_ns, look.measures.as_ref())?;
            }
            let Some(hash) = hash.as_ref().filter(|_| look.unchanged) else {
                continue;
            };
            match look.vector.transpose() {
                Ok(made) => put(&tx, photo, hash, made)?,
                Err(e) => broken = Some(e),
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
    pub(super) fn make_words(&mut self) -> Result<bool> {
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

/// Keep the `hash` of `photo`'s file, and with it the vector `made` where the store had none, `None`
/// in it for a photo that does not decode.
pub(super) fn put(
    tx: &Transaction,
    photo: &Lacking,
    hash: &blake3::Hash,
    made: Option<Option<Vector>>,
) -> Result<()> {
    match made {
        None => index::put_hash(tx, photo.id, photo.mtime_ns, hash),
        Some(vector) => index::put_vector(tx, photo.id, photo.mtime_ns, hash, vector.as_ref()),
    }
}

/// What the analysis pass saw in a photo.
pub(super) struct Look {
    /// `None` for one that does not decode, or that was not to be measured.
    measures: Option<Measures>,
    /// `None` where none was to be made, and in it none for a photo that does not decode, while an
    /// error is the model's own.
    pub vector: Option<Result<Option<Vector>>>,
    /// Whether the file, of a photo that lacks a vector, is still the one its row was written from,
    /// so what was read of it before, its hash, belongs to what was decoded.
    unchanged: bool,
}

/// Decode `photo` once for the measures it lacks and, with a `model`, for its vector.
pub(super) fn look(root: &Path, photo: &Lacking, model: Option<&Model>) -> Look {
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
        unchanged: photo.vector && unchanged(root, photo),
    }
}

/// Whether the file of `photo` is still the one its row was written from.
pub(super) fn unchanged(root: &Path, photo: &Lacking) -> bool {
    Etag::of(&root.join(&photo.rel)).is_ok_and(|etag| etag.mtime_ns == photo.mtime_ns)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Index;
    use crate::library::Library;
    use crate::quality::Thresholds;
    use crate::query::Query;
    use crate::watch::Watcher;
    use std::fs;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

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
            tells: false,
            analysers: Some(rayon::ThreadPoolBuilder::new().build().unwrap()),
            stop,
            measuring: false,
            lacking: None,
            #[cfg(feature = "content")]
            words: false,
            model: None,
            pass: None,
            links: Default::default(),
            known: Default::default(),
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

    #[test]
    fn a_decoder_that_panics_reads_as_a_photo_that_does_not_decode() {
        assert_eq!(caught::<()>("a.jpg", || panic!("a decoder's bug")), None);
    }

    #[cfg(feature = "content")]
    mod content {
        use super::*;
        use crate::photo::Meta;
        use crate::walk::tests::library;
        use crate::{Error, testing};
        use std::sync::Arc;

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
