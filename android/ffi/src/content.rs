//! Search by content on the phone: the model's files, which the app fetches, the one model a process
//! has, and the pass that makes the photos' vectors in the background.
//!
//! Nothing here opens a connection or begins any work by itself.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use violetear_core::Error;
use violetear_core::content::{MODEL, Model};
use violetear_core::library::{Owed, VectorPass};
use violetear_core::query::{self, Query};
use violetear_tether::lock;

use crate::{Answer, VioletearError};

/// A file of the model.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ModelFile {
    pub name: String,
    /// Its address, `https://`, which redirects to another host.
    pub url: String,
    /// Its bytes, about 380 million over all the files.
    pub size: u64,
    /// Whether it lies in the folder, told by its name and its size.
    pub there: bool,
}

/// The files of the model, and which of them are in the folder `dir`. Content search can go on once
/// all are.
#[uniffi::export]
pub fn model_files(dir: String) -> Vec<ModelFile> {
    let files = MODEL.files.iter().zip(MODEL.there(Path::new(&dir)));
    files
        .map(|((name, size, _), there)| ModelFile {
            name: name.to_string(),
            url: format!("{}{name}", MODEL.from),
            size: *size,
            there,
        })
        .collect()
}

/// Give the file fetched to `fetched` the `name` of the [`ModelFile`] it is, in the folder it lies in,
/// so it is best fetched there, under a name of its own. It is read once for its hash, and one that
/// is another than it should be is refused and removed.
#[uniffi::export]
pub fn keep_model_file(fetched: String, name: String) -> Answer<()> {
    Ok(MODEL.keep(Path::new(&fetched), &name)?)
}

/// Plain words of a search as a search for what photos show, for a button that offers it.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ContentOffer {
    /// The words, as Photos That Show “dog on a beach” names them.
    pub words: String,
    /// The search the button turns the one typed into, which keeps its qualifiers.
    pub query: String,
}

/// What to offer for the search `typed`, `None` where it has no plain words.
#[uniffi::export]
pub fn content_offer(typed: String) -> Option<ContentOffer> {
    let (words, query) = query::by_content(&typed)?;
    Some(ContentOffer { words, query })
}

/// Whether [`PhotoLibrary::photos`](crate::PhotoLibrary::photos) lists what `query` finds with the
/// closest match first, so days say nothing of the order.
#[uniffi::export]
pub fn ranks(query: String) -> bool {
    query::ranks(&Query::parse(&query))
}

/// How far a library's photos have their vectors.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ContentCount {
    /// The photos that get one, a RAW+JPEG pair once and a video never.
    pub photos: u32,
    /// Those of them that still wait for it.
    pub waiting: u32,
}

/// Content search's model, for every library and every [`ContentPass`]. Each part of it loads once it
/// is needed.
#[derive(uniffi::Object)]
pub struct ContentModel(pub(crate) Arc<Model>);

#[uniffi::export]
impl ContentModel {
    /// The model whose files lie in the folder `dir`. While one is held anywhere in the process this
    /// is that one, so nothing is ever loaded twice, and otherwise 91 MB are read for its hash.
    #[uniffi::constructor]
    pub fn open(dir: String) -> Answer<Self> {
        static OPEN: Mutex<BTreeMap<String, Weak<Model>>> = Mutex::new(BTreeMap::new());
        #[cfg(target_os = "android")]
        crate::log_to_logcat();
        let mut open = lock(&OPEN);
        if let Some(model) = open.get(&dir).and_then(Weak::upgrade) {
            return Ok(ContentModel(model));
        }
        let model = Arc::new(Model::open(Path::new(&dir))?);
        open.insert(dir, Arc::downgrade(&model));
        Ok(ContentModel(model))
    }

    /// Load the part that reads a search's words, which took a second and about 400 MB on a desktop,
    /// so the search field asks for it as it opens. A search waits for it, and it goes by itself
    /// once none has needed it for three minutes.
    pub fn load_text(&self) -> Answer<()> {
        Ok(self.0.load_text()?)
    }

    /// Let go of that part now, as the app leaves the front. The next search loads it again,
    /// unless its words are among the last asked for.
    pub fn unload_text(&self) {
        self.0.unload_text();
    }
}

/// A pass over a library that makes the vectors its photos lack, for a job in the background. It
/// needs no [`PhotoLibrary`](crate::PhotoLibrary), and one open beside it goes on as it is.
///
/// Four threads share a pass, each with one photo in hand. Each asks for the [`next`](Self::next),
/// decodes it and hands its pixels to [`look`](Self::look), or says that it is
/// [`undecoded`](Self::undecoded), until there is no next one. The work is done on the calling
/// thread or one it starts, which takes over its priority. An error of any call ends the pass, so
/// the other threads hear that there is no next one.
///
/// It keeps the model's image part loaded until it is closed, once every thread is through.
#[derive(uniffi::Object)]
pub struct ContentPass {
    pass: VectorPass,
    /// The photos in hand, by their paths.
    owed: Mutex<HashMap<String, Owed>>,
}

#[uniffi::export]
impl ContentPass {
    /// A pass over the library at `root` with its index under `cache`, both as
    /// [`PhotoLibrary::open`](crate::PhotoLibrary::open) takes them. Nothing is read yet.
    #[uniffi::constructor]
    pub fn new(root: String, cache: String, model: Arc<ContentModel>) -> Self {
        ContentPass {
            pass: VectorPass::new(Path::new(&root), Path::new(&cache), model.0.clone()),
            owed: Mutex::default(),
        }
    }

    /// The path of the next photo to decode, the newest first, and `None` once there is none or the
    /// pass was [stopped](Self::stop).
    ///
    /// The first call walks the library, for which the others wait. Each reads the photo's file for
    /// its hash, so one that was only renamed is done with here, and so is a RAW or a TIFF, which the
    /// core decodes itself.
    pub fn next(&self) -> Answer<Option<String>> {
        let Some(owed) = self.pass.next()? else {
            return Ok(None);
        };
        let path = owed.path.display().to_string();
        lock(&self.owed).insert(path.clone(), owed);
        Ok(Some(path))
    }

    /// Make the vector of the photo at `path`, which [`next`](Self::next) gave, and keep it at once.
    /// A photo that changed meanwhile is left for the next pass.
    ///
    /// Its pixels are `width` × `height` in the buffer at the address `pixels`, the photo upright and
    /// whole, about 512 long as the desktop's, in sRGB and as `ARGB_8888` lies in memory, not
    /// multiplied by their alpha. The buffer is the caller's, `room` bytes long, which has to be what
    /// they take, and it is only read, until this answers.
    pub fn look(
        &self,
        path: String,
        width: u32,
        height: u32,
        pixels: u64,
        room: u64,
    ) -> Answer<()> {
        let owed = self.owed(path)?;
        if u64::from(width) * u64::from(height) * 4 != room {
            let reason = format!("{width} × {height} pixels do not take {room} bytes");
            return Err(VioletearError::Failed { reason });
        }
        // SAFETY: the caller lends `room` bytes at `pixels` for the length of this call and writes
        // none of them meanwhile.
        let rgba = unsafe { std::slice::from_raw_parts(pixels as *const u8, room as usize) };
        Ok(self.pass.look(owed, (width, height), rgba.to_vec())?)
    }

    /// Look at the photo at `path`, which [`next`](Self::next) gave, with the core's own decoder, as
    /// at a JPEG XL, and where that fails too have it never tried again until its file changes. It is
    /// for one whose data the caller's decoder refuses, and not for one that did not fit the memory,
    /// which is given back by saying nothing and waits for the next pass.
    pub fn undecoded(&self, path: String) -> Answer<()> {
        Ok(self.pass.undecoded(self.owed(path)?)?)
    }

    /// End the pass, which every thread hears at its [`next`](Self::next), during the walk and while
    /// a file is read too. This answers at once, and the photos in hand can still be looked at.
    pub fn stop(&self) {
        self.pass.stop();
    }
}

impl ContentPass {
    fn owed(&self, path: String) -> Answer<Owed> {
        let owed = lock(&self.owed).remove(&path);
        Ok(owed.ok_or(Error::NotFound(path))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, PhotoLibrary};
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;
    use violetear_core::photo::Meta;
    use violetear_core::testing;

    const RED: [u8; 3] = [230, 20, 20];
    const ROSE: [u8; 3] = [200, 90, 90];
    const GREEN: [u8; 3] = [20, 230, 20];
    const BLUE: [u8; 3] = [20, 20, 230];

    /// A library of no photos yet with its cache and the stand-in model.
    struct Phone {
        root: TempDir,
        cache: TempDir,
        files: TempDir,
        model: Arc<ContentModel>,
    }

    impl Phone {
        fn new() -> Phone {
            let folder = || tempfile::tempdir_in("/tmp").unwrap();
            let files = folder();
            testing::content_model(files.path());
            Phone {
                root: folder(),
                cache: folder(),
                model: Arc::new(ContentModel::open(text(&files)).unwrap()),
                files,
            }
        }

        /// Write a photo of `colour` alone, `age` seconds old.
        fn plain(&self, name: &str, colour: [u8; 3], age: u64) {
            let path = self.root.path().join(name);
            let photo = image::RgbImage::from_pixel(64, 48, image::Rgb(colour));
            photo.save(&path).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            let then = SystemTime::now() - Duration::from_secs(age);
            file.set_modified(then).unwrap();
        }

        /// Write a RAW whose preview is the JPEG `of`.
        fn raw(&self, name: &str, of: &str, taken: &str) {
            let preview = std::fs::read(self.root.path().join(of)).unwrap();
            let raw = testing::dng(&preview, 1, taken);
            std::fs::write(self.root.path().join(name), raw).unwrap();
        }

        fn library(&self) -> PhotoLibrary {
            let library = PhotoLibrary::open(text(&self.root), text(&self.cache)).unwrap();
            while !library.next_events(10_000).contains(&Event::Walked) {}
            library
        }

        fn pass(&self) -> ContentPass {
            ContentPass::new(text(&self.root), text(&self.cache), self.model.clone())
        }
    }

    fn text(folder: &TempDir) -> String {
        folder.path().display().to_string()
    }

    fn name(path: &str) -> String {
        path.rsplit('/').next().unwrap().to_string()
    }

    fn look(pass: &ContentPass, path: String, photo: &image::RgbaImage) -> Answer<()> {
        let (width, height) = photo.dimensions();
        let pixels = photo.as_ptr() as u64;
        pass.look(path, width, height, pixels, photo.len() as u64)
    }

    /// Run `pass` as the phone's job does, and return the names it had to decode, sorted.
    fn run(pass: &ContentPass) -> Vec<String> {
        let decoded = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while let Some(path) = pass.next().unwrap() {
                        lock(&decoded).push(name(&path));
                        match image::open(&path) {
                            Ok(photo) => look(pass, path, &photo.into_rgba8()).unwrap(),
                            Err(_) => pass.undecoded(path).unwrap(),
                        }
                    }
                });
            }
        });
        let mut decoded = decoded.into_inner().unwrap();
        decoded.sort();
        decoded
    }

    fn found(library: &PhotoLibrary, query: &str) -> Vec<String> {
        let rows = library.photos(query.to_string()).unwrap();
        rows.into_iter().map(|row| row.rel).collect()
    }

    fn count(library: &PhotoLibrary) -> (u32, u32) {
        let count = library.content_count().unwrap();
        (count.photos, count.waiting)
    }

    #[test]
    fn a_library_open_beside_the_job_finds_each_photo_it_looked_at() {
        let phone = Phone::new();
        phone.plain("red.png", RED, 50);
        phone.plain("green.png", GREEN, 40);
        phone.plain("pair.jpg", BLUE, 30);
        phone.raw("pair.dng", "pair.jpg", "2026:01:01 00:00:00");
        phone.raw("alone.dng", "pair.jpg", "2026:01:01 00:00:00");
        for (name, bytes) in [("torn.jpg", "no JPEG"), ("clip.mp4", "no video")] {
            std::fs::write(phone.root.path().join(name), bytes).unwrap();
        }
        let library = phone.library();
        for refused in [
            library.photos("shows:red".to_string()).err(),
            library.content_count().err(),
        ] {
            let off = matches!(refused, Some(VioletearError::ContentOff));
            assert!(off, "{refused:?}");
        }
        library.set_content(Some(phone.model.clone())).unwrap();
        assert_eq!(count(&library), (5, 5));

        let decoded = ["green.png", "pair.jpg", "red.png", "torn.jpg"];
        assert_eq!(run(&phone.pass()), decoded);
        assert_eq!(count(&library), (5, 0));
        assert_eq!(found(&library, "shows:red"), ["red.png"]);
        let mut blue = library.photos("shows:blue".to_string()).unwrap();
        blue.sort_by(|a, b| a.rel.cmp(&b.rel));
        assert_eq!([&blue[0].rel, &blue[1].rel], ["alone.dng", "pair.jpg"]);
        assert_eq!(blue[1].partners, ["pair.dng"]);

        // The RAW's tag goes before what is closest, and its pair stands where it does.
        let red = Meta {
            tags: vec!["red".to_string()],
            ..Default::default()
        };
        library.inner.set_meta("pair.dng", &red).unwrap();
        assert_eq!(found(&library, "shows:red"), ["pair.jpg", "red.png"]);
        library
            .inner
            .set_meta("pair.dng", &Meta::default())
            .unwrap();

        // One more photo, and one that only went by another name.
        phone.plain("later.png", [220, 20, 20], 0);
        let at = |name: &str| phone.root.path().join(name);
        std::fs::rename(at("green.png"), at("grass.png")).unwrap();
        assert_eq!(run(&phone.pass()), ["later.png"]);
        assert_eq!(found(&library, "shows:green"), ["grass.png"]);
        assert_eq!(found(&library, "shows:red").len(), 2);
        assert_eq!(run(&phone.pass()), [""; 0]);

        // One the phone's decoder refuses and the core's reads, here a PNG by a JPEG's name.
        phone.plain("odd.png", [210, 20, 20], 0);
        std::fs::rename(at("odd.png"), at("odd.jpg")).unwrap();
        assert_eq!(run(&phone.pass()), ["odd.jpg"]);
        assert_eq!(found(&library, "shows:red").len(), 3);
    }

    #[test]
    fn a_job_that_is_stopped_keeps_what_it_made_and_goes_on_from_there() {
        let phone = Phone::new();
        for age in 0..8 {
            // Each of its own red, as two of one hash are looked at once.
            phone.plain(&format!("{age}.png"), [230 - age as u8, 20, 20], age * 10);
        }
        let library = phone.library();
        library.set_content(Some(phone.model.clone())).unwrap();
        let pass = phone.pass();
        let hand: Vec<_> = (0..3).map(|_| pass.next().unwrap().unwrap()).collect();
        let names: Vec<_> = hand.iter().map(|path| name(path)).collect();
        assert_eq!(names, ["0.png", "1.png", "2.png"], "the newest first");
        pass.stop();
        assert_eq!(pass.next().unwrap(), None);
        // One is looked at after the stop, one changed under the job and one is given back.
        let red = image::RgbaImage::from_pixel(64, 48, image::Rgba([230, 20, 20, 255]));
        phone.plain("1.png", GREEN, 5);
        for path in &hand[..2] {
            look(&pass, path.clone(), &red).unwrap();
        }
        assert_eq!(count(&library), (8, 7));
        let left: Vec<_> = (1..8).map(|n| format!("{n}.png")).collect();
        assert_eq!(run(&phone.pass()), left);
        assert_eq!(found(&library, "shows:green"), ["1.png"]);

        let stopped = phone.pass();
        phone.plain("new.png", RED, 0);
        stopped.stop();
        assert_eq!(stopped.next().unwrap(), None, "nor does it walk");
        assert_eq!(count(&library), (8, 0));
    }

    #[test]
    fn a_model_that_fails_ends_the_job_with_its_reason() {
        let phone = Phone::new();
        phone.plain("a.png", RED, 0);
        phone.plain("b.png", GREEN, 1);
        let library = phone.library();
        library.set_content(Some(phone.model.clone())).unwrap();
        std::fs::remove_file(phone.files.path().join("image.onnx")).unwrap();
        let pass = phone.pass();
        let path = pass.next().unwrap().unwrap();
        let photo = image::open(&path).unwrap().into_rgba8();
        let failed = look(&pass, path.clone(), &photo).unwrap_err().to_string();
        assert!(failed.contains("image.onnx"), "{failed}");
        assert_eq!(pass.next().unwrap(), None);
        assert_eq!(count(&library), (2, 2), "neither is given up");
        assert!(look(&pass, path, &photo).is_err(), "not in hand any more");
    }

    #[test]
    fn a_buffer_of_another_size_is_not_read() {
        let phone = Phone::new();
        phone.plain("a.png", RED, 0);
        let pass = phone.pass();
        let path = pass.next().unwrap().unwrap();
        assert!(pass.look(path, 4, 4, 0, 63).is_err());
    }

    /// The closest match comes first whatever its day, and a listing of all goes by the days.
    #[test]
    fn a_search_by_content_lists_the_closest_first() {
        let phone = Phone::new();
        phone.plain("red.jpg", RED, 0);
        phone.plain("rose.jpg", ROSE, 0);
        phone.raw("old.dng", "red.jpg", "2020:01:01 00:00:00");
        phone.raw("new.dng", "rose.jpg", "2026:01:01 00:00:00");
        for made in ["red.jpg", "rose.jpg"] {
            std::fs::remove_file(phone.root.path().join(made)).unwrap();
        }
        let library = phone.library();
        library.set_content(Some(phone.model.clone())).unwrap();
        assert_eq!(run(&phone.pass()), [""; 0], "the core decodes a RAW");
        assert_eq!(found(&library, "shows:red"), ["old.dng", "new.dng"]);
        assert_eq!(found(&library, ""), ["new.dng", "old.dng"]);
        assert!(ranks("shows:red".to_string()) && !ranks("-shows:red".to_string()));
        let offer = content_offer("rating:3 dog".to_string()).unwrap();
        assert!(offer.words == "dog" && ranks(offer.query));
    }

    #[test]
    fn a_process_has_one_model_and_takes_no_file_but_its_own() {
        let dir = tempfile::tempdir().unwrap();
        testing::content_model(dir.path());
        let open = || ContentModel::open(text(&dir)).unwrap();
        assert!(Arc::ptr_eq(&open().0, &open().0));

        // The stand-in's files have the names alone.
        let files = model_files(text(&dir));
        assert_eq!(files.len(), 3);
        for file in files {
            assert!(file.url.starts_with("https://") && file.url.ends_with(&file.name));
            assert!(!file.there);
            let fetched = dir.path().join("fetched");
            std::fs::write(&fetched, "an error page").unwrap();
            let kept = keep_model_file(fetched.display().to_string(), file.name);
            assert!(kept.is_err() && !fetched.exists());
        }
    }
}
