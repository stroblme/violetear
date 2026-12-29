//! Content search's model, SigLIP 2 B/32 run by RTen, which turns a photo and the words for what it
//! shows into vectors that lie close to each other.
//!
//! The model is a folder of three files. `image.onnx` takes a photo as 256 × 256 pixels and
//! `text.onnx` the tokens `tokenizer.json` cuts words into, and both answer with 768 values.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbaImage;
use rten::{ModelOptions, RunOptions, ThreadPool, Value};
use tokenizers::Tokenizer;

use crate::index::Vector;
use crate::{Error, Result, paths, similar};

const IMAGE: &str = "image.onnx";
const TEXT: &str = "text.onnx";
const TOKENIZER: &str = "tokenizer.json";

/// The edge of the square a photo is squashed to.
const EDGE: usize = 256;

/// How many tokens the text part takes, and the one that ends them.
const TOKENS: usize = 64;
const END: i32 = 1;

/// How long the text part, about 400 MB, is kept after a search that needed it.
const IDLE: Duration = Duration::from_secs(3 * 60);

/// How many words asked for are kept with their vectors.
const KEPT: usize = 16;

/// The model's files and the address they lie under.
#[derive(Clone, Copy)]
pub struct Release {
    pub from: &'static str,
    /// Each file's name, its size in bytes and its blake3 hash.
    pub files: [(&'static str, u64, &'static str); 3],
}

/// SigLIP 2 B/32 as `build-aux/content-model.py` makes it, on a release of its own.
pub const MODEL: Release = Release {
    from: "https://github.com/stroblme/violetear/releases/download/content-model-1/",
    files: [
        (
            IMAGE,
            91_424_672,
            "83ffa1711679e6f67c3d24eba85e9ab554e05b308f5461fc9548e92a2c83d464",
        ),
        (
            TEXT,
            253_950_803,
            "61d9daa983baf6c0f92401687f4dc8dad084a27a30c5f13f82b0c7178f43e7dc",
        ),
        (
            TOKENIZER,
            34_368_699,
            "b45dd8b732be10c307831f48efe3c0b64f1b7f5bb723d66e50aa9107f820d23e",
        ),
    ],
};

impl Release {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|(_, size, _)| size).sum()
    }

    /// Which of its files are in the folder `dir`, told by their sizes, as each took its name only
    /// once its hash fitted.
    pub fn there(&self, dir: &Path) -> [bool; 3] {
        (self.files)
            .map(|(name, size, _)| std::fs::metadata(dir.join(name)).is_ok_and(|m| m.len() == size))
    }

    /// Give the file fetched to `fetched` its `name` among these, in the folder it lies in, once its
    /// size and its hash fit. One that is another than it should be is removed.
    pub fn keep(&self, fetched: &Path, name: &str) -> Result<()> {
        let failed = |e| Error::io(fetched.display(), e);
        let mut files = self.files.into_iter();
        let (name, size, hash) =
            (files.find(|file| file.0 == name)).ok_or_else(|| Error::NotFound(name.to_string()))?;
        let fits = std::fs::metadata(fetched).map_err(failed)?.len() == size
            && similar::content(fetched)?.to_hex().as_str() == hash;
        if !fits {
            let _ = std::fs::remove_file(fetched);
            let why = "the file that came is not the one expected";
            return Err(Error::Io(why.to_string()));
        }
        // Whole on the disk before it has the name, by which and its size it is told from now on.
        (std::fs::File::open(fetched).and_then(|file| file.sync_all())).map_err(failed)?;
        std::fs::rename(fetched, fetched.with_file_name(name)).map_err(failed)
    }
}

/// Where the model's files lie once the window has downloaded them.
pub fn dir() -> PathBuf {
    paths::cache_dir().join("content/model")
}

/// Whether all of them are there.
pub fn there() -> bool {
    let mut files = [IMAGE, TEXT, TOKENIZER].iter();
    files.all(|name| dir().join(name).is_file())
}

/// The model in a folder, shared by every thread that needs it. Each part loads at its first use,
/// as the analysis pass needs only the one for photos and a search only the one for words.
pub struct Model {
    dir: PathBuf,
    id: String,
    image: Mutex<ImagePart>,
    words: Arc<Mutex<Words>>,
}

/// The image part while it is loaded, and how many passes over photos are under way.
#[derive(Default)]
struct ImagePart {
    model: Option<Arc<rten::Model>>,
    passes: usize,
}

/// A pass over a library's photos, which keeps the image part from photo to photo. The last to end
/// of the libraries' that share a model lets go of it.
pub struct Pass(Arc<Model>);

impl Drop for Pass {
    fn drop(&mut self) {
        let mut image = lock(&self.0.image);
        image.passes -= 1;
        if image.passes == 0 {
            image.model = None;
            drop(image);
            trim();
        }
    }
}

/// The text part while it is loaded, and the words last asked for with their vectors, which stay
/// when it goes, so a search that is only listed again does not load it again.
#[derive(Default)]
struct Words {
    /// With when it was last needed.
    part: Option<(Arc<TextPart>, Instant)>,
    kept: Vec<(String, Vector)>,
}

struct TextPart {
    tokenizer: Tokenizer,
    model: rten::Model,
}

impl Model {
    /// The model in `dir`, whose image part is read once for its hash.
    pub fn open(dir: &Path) -> Result<Model> {
        let hash = similar::content(&dir.join(IMAGE))?.to_hex();
        Ok(Model {
            dir: dir.to_path_buf(),
            id: hash[..16].to_string(),
            image: Mutex::default(),
            words: Arc::default(),
        })
    }

    /// The first 16 hex digits of the image part's blake3 hash, since the photos' vectors depend
    /// on that file alone.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What `photo` shows. The work takes one thread, so a pass takes a photo on each of its own.
    pub fn image(&self, photo: &RgbaImage) -> Result<Vector> {
        let path = self.dir.join(IMAGE);
        apart(&path, 1, |options| {
            let mut image = lock(&self.image);
            let model = match &image.model {
                Some(model) => model.clone(),
                None => image.model.insert(Arc::new(load(&path)?)).clone(),
            };
            drop(image);
            run(&model, pixels(photo)?, options)
        })
    }

    /// Begin a pass over photos, which ends as it is dropped.
    pub fn pass(self: &Arc<Self>) -> Pass {
        lock(&self.image).passes += 1;
        Pass(self.clone())
    }

    /// What `words` say, whatever their case, which takes seconds while the text part loads.
    pub fn text(&self, words: &str) -> Result<Vector> {
        let words = words.to_lowercase();
        // Held throughout, so of two that ask for the same words the second finds them kept.
        let mut held = lock(&self.words);
        if let Some((_, vector)) = held.kept.iter().find(|(asked, _)| *asked == words) {
            return Ok(*vector);
        }
        let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get().min(4));
        let part = self.text_part(&mut held)?;
        let vector = self.say(&part, &words, threads)?;
        held.kept.truncate(KEPT - 1);
        held.kept.insert(0, (words, vector));
        Ok(vector)
    }

    /// What `word` says, one of the hundreds the analysis pass makes for the suggested tags. The work
    /// takes one thread, as a photo does, and a search asked meanwhile neither waits for it nor loses
    /// its own words that are kept.
    pub fn word(&self, word: &str) -> Result<Vector> {
        let part = self.text_part(&mut lock(&self.words))?;
        self.say(&part, &word.to_lowercase(), 1)
    }

    /// Load the text part ahead of a search, as while its words are typed, and keep it as after one.
    pub fn load_text(&self) -> Result<()> {
        self.text_part(&mut lock(&self.words)).map(drop)
    }

    /// Let go of the text part before it was idle for long enough. The words kept stay.
    pub fn unload_text(&self) {
        let part = lock(&self.words).part.take();
        if part.is_some() {
            drop(part);
            trim();
        }
    }

    /// The text part, loaded where it is not and kept for another [`IDLE`].
    fn text_part(&self, words: &mut Words) -> Result<Arc<TextPart>> {
        let part = match &words.part {
            Some((part, _)) => part.clone(),
            None => {
                let (json, path) = (self.dir.join(TOKENIZER), self.dir.join(TEXT));
                let tokenizer = apart(&json, 1, |_| tokenizers::from_json_file(&json))?;
                let model = apart(&path, 1, |_| load(&path))?;
                let words = Arc::downgrade(&self.words);
                std::thread::spawn(move || let_go(&words, IDLE));
                Arc::new(TextPart { tokenizer, model })
            }
        };
        words.part = Some((part.clone(), Instant::now()));
        Ok(part)
    }

    /// What `words` say to `part`, worked out on `threads` threads.
    fn say(&self, part: &TextPart, words: &str, threads: usize) -> Result<Vector> {
        apart(&self.dir.join(TEXT), threads, |options| {
            run(&part.model, tokens(&part.tokenizer, words)?, options)
        })
    }
}

/// Wait until no search has needed the text part for `idle`, looking that often, and let go of it.
fn let_go(words: &Weak<Mutex<Words>>, idle: Duration) {
    loop {
        std::thread::sleep(idle);
        let Some(words) = words.upgrade() else { return };
        let mut words = lock(&words);
        if (words.part.as_ref()).is_none_or(|(_, used)| used.elapsed() >= idle) {
            words.part = None;
            drop(words);
            trim();
            return;
        }
    }
}

/// Hand the memory of a part let go of back to the system, of which glibc would keep some 200 MB of
/// the tokenizer's many small pieces and 100 MB of the image part's for the process, and Android's
/// allocator some 16 MB of the text part's.
fn trim() {
    // SAFETY: it takes no pointer and only hands unused pages back.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
    // SAFETY: as above. The options are those of bionic's `malloc.h`, which the `libc` crate leaves
    // out, and one the system does not know changes nothing and answers 0, as the first does before
    // Android 14.
    #[cfg(target_os = "android")]
    unsafe {
        use std::ffi::c_int;
        unsafe extern "C" {
            fn mallopt(option: c_int, value: c_int) -> c_int;
        }
        const M_PURGE: c_int = -101;
        const M_PURGE_ALL: c_int = -104;
        if mallopt(M_PURGE_ALL, 0) == 0 {
            mallopt(M_PURGE, 0);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What RTen, the tokenizer and the resize fail with, told as an [`Error`] by [`apart`].
type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Do `work` with the model's file at `path` on `threads` threads of its own. The calling thread
/// sleeps meanwhile, where a rayon worker that waited for them itself would begin its pass's next
/// photo, and that one the next. A file broken in a way that makes RTen panic is an error too.
fn apart<T: Send>(
    path: &Path,
    threads: usize,
    work: impl FnOnce(RunOptions) -> Result<T, Failure> + Send,
) -> Result<T> {
    let work = || {
        let pool = Arc::new(ThreadPool::with_num_threads(threads));
        pool.run(|| work(RunOptions::default().with_thread_pool(Some(pool.clone()))))
    };
    std::thread::scope(|scope| scope.spawn(work).join())
        .unwrap_or_else(|_| Err("the file is broken".into()))
        .map_err(|e| Error::Io(format!("{}: {e}", path.display())))
}

fn load(path: &Path) -> Result<rten::Model, Failure> {
    let mut options = ModelOptions::with_all_ops();
    Ok(options.prepack_weights(true).load_file(path)?)
}

/// What `model` answers to `input`, as a [`Vector`].
fn run(model: &rten::Model, input: Value, options: RunOptions) -> Result<Vector, Failure> {
    let takes = *model.input_ids().first().ok_or("it takes no input")?;
    let answer = model.node_id("pooler_output")?;
    let [out] = model.run_n(vec![(takes, input.into())], [answer], Some(options))?;
    let (_, out) = out.into_shape_vec::<f32, 2>()?;
    let largest = out.iter().fold(0.0, |most: f32, v| most.max(v.abs()));
    let bytes: Vec<i8> = (out.iter())
        .map(|v| (v / largest * 127.0).round() as i8)
        .collect();
    let vector = bytes.try_into();
    vector.map_err(|_| format!("it answers with {} values", out.len()).into())
}

/// `photo` as the image part takes it and learned its photos, squashed to a square whatever its
/// shape and without its alpha, its reds, its greens and then its blues from -1 to 1.
fn pixels(photo: &RgbaImage) -> Result<Value, Failure> {
    let (width, height) = photo.dimensions();
    let photo = ImageRef::new(width, height, photo.as_raw(), PixelType::U8x4)?;
    let mut square = Image::new(EDGE as u32, EDGE as u32, PixelType::U8x4);
    let bilinear = ResizeAlg::Convolution(FilterType::Bilinear);
    let options = ResizeOptions::new().resize_alg(bilinear).use_alpha(false);
    Resizer::new().resize(&photo, &mut square, &options)?;
    let plane = |c| square.buffer().iter().skip(c).step_by(4);
    let planes = (0..3).flat_map(plane);
    let planes = planes.map(|&v| f32::from(v) / 127.5 - 1.0).collect();
    Ok(Value::from_shape([1, 3, EDGE, EDGE], planes)?)
}

/// `words` as the text part takes them, whose tokenizer ends them with [`END`] itself.
fn tokens(tokenizer: &Tokenizer, words: &str) -> Result<Value, Failure> {
    let encoded = tokenizer.encode(words, &Default::default()).wait()?;
    let mut ids: Vec<i32> = encoded[0].ids().iter().map(|&id| id as i32).collect();
    if ids.len() > TOKENS {
        ids.truncate(TOKENS - 1);
        ids.push(END);
    }
    ids.resize(TOKENS, 0);
    Ok(Value::from_shape([1, TOKENS], ids)?)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use rayon::prelude::*;

    use super::*;
    use crate::testing;

    fn standin() -> (tempfile::TempDir, Model) {
        let dir = tempfile::tempdir().unwrap();
        testing::content_model(dir.path());
        let model = Model::open(dir.path()).unwrap();
        (dir, model)
    }

    fn photo(rgb: [u8; 3]) -> RgbaImage {
        let [r, g, b] = rgb;
        RgbaImage::from_pixel(60, 40, image::Rgba([r, g, b, 255]))
    }

    fn cosine(a: &Vector, b: &Vector) -> f32 {
        let dot = |a: &Vector, b: &Vector| -> f32 {
            (a.iter().zip(b))
                .map(|(&a, &b)| f32::from(a) * f32::from(b))
                .sum()
        };
        dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
    }

    #[test]
    fn a_photo_lies_close_to_the_word_for_its_colour() {
        let (_dir, model) = standin();
        assert_eq!(model.id().len(), 16);
        let red = model.image(&photo([230, 20, 20])).unwrap();
        let close = |words: &str| cosine(&red, &model.text(words).unwrap());
        assert!(close("Red") > 0.9, "{}", close("Red"));
        assert!(close("green") < -0.4 && close("BLUE") < -0.4);
        assert!(close("beach").abs() < 0.01 && close("").abs() < 0.01);
        assert!(
            close(&"red ".repeat(100)) > 0.9,
            "cut to what the model takes"
        );
        let grey = model.image(&photo([128; 3])).unwrap();
        assert!(cosine(&grey, &model.text("red").unwrap()).abs() < 0.05);
    }

    #[test]
    fn a_pool_has_no_more_photos_at_once_than_threads() {
        let (_dir, model) = standin();
        let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let pool = rayon::ThreadPoolBuilder::new().num_threads(3).build();
        pool.unwrap().install(|| {
            (0..48).into_par_iter().for_each(|_| {
                most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                model.image(&photo([230, 20, 20])).unwrap();
                now.fetch_sub(1, SeqCst);
            });
        });
        assert!(most.into_inner() <= 3);
    }

    #[test]
    fn the_last_pass_to_end_lets_go_of_the_image_part() {
        let (_dir, model) = standin();
        let model = Arc::new(model);
        let loaded = || lock(&model.image).model.is_some();
        let (one, other) = (model.pass(), model.pass());
        model.image(&photo([230, 20, 20])).unwrap();
        drop(one);
        assert!(loaded(), "another library's pass goes on");
        drop(other);
        assert!(!loaded());
    }

    #[test]
    fn an_idle_text_part_goes_and_loads_again() {
        let (_dir, model) = standin();
        let red = model.text("red").unwrap();
        let loaded = || lock(&model.words).part.is_some();
        assert!(loaded());
        let_go(&Arc::downgrade(&model.words), Duration::from_millis(1));
        assert!(!loaded());
        assert_eq!(model.text("red").unwrap(), red);
        assert!(!loaded(), "the words were kept");
        model.text("green").unwrap();
        assert!(loaded());
        model.unload_text();
        assert!(!loaded());
        model.load_text().unwrap();
        assert!(loaded(), "ahead of any words");
    }

    #[test]
    fn a_fetched_file_takes_its_name_only_where_it_is_the_one_expected() {
        let dir = tempfile::tempdir().unwrap();
        let (right, wrong) = (b"the words' part", b"another's words");
        let hash: &str = Box::leak(blake3::hash(right).to_hex().to_string().into_boxed_str());
        let release = Release {
            from: "",
            files: [
                (IMAGE, 1, ""),
                (TEXT, right.len() as u64, hash),
                (TOKENIZER, 1, ""),
            ],
        };
        let fetched = dir.path().join("text.onnx.part");
        for bytes in [&wrong[..], &right[1..]] {
            std::fs::write(&fetched, bytes).unwrap();
            let refused = release.keep(&fetched, TEXT).unwrap_err().to_string();
            assert_eq!(refused, "the file that came is not the one expected");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
        std::fs::write(&fetched, right).unwrap();
        release.keep(&fetched, TEXT).unwrap();
        assert_eq!(std::fs::read(dir.path().join(TEXT)).unwrap(), right);
        assert!(!fetched.exists());
        assert_eq!(release.there(dir.path()), [false, true, false]);
    }

    #[test]
    fn a_broken_file_is_an_error_with_its_name() {
        for name in [IMAGE, TEXT, TOKENIZER] {
            let whole = {
                let (dir, _) = standin();
                std::fs::read(dir.path().join(name)).unwrap()
            };
            let asked = |bytes: Option<&[u8]>| {
                let (dir, _) = standin();
                let path = dir.path().join(name);
                std::fs::remove_file(&path).unwrap();
                if let Some(bytes) = bytes {
                    std::fs::write(&path, bytes).unwrap();
                }
                let model = Model::open(dir.path())?;
                model.image(&photo([0; 3]))?;
                model.text("red")
            };
            let other: &[u8] = match name {
                IMAGE => include_bytes!("../tests/fixtures/content/text.onnx"),
                _ => include_bytes!("../tests/fixtures/content/image.onnx"),
            };
            let half = &whole[..whole.len() / 2];
            for bytes in [None, Some(&[][..]), Some(half), Some(other)] {
                let e = asked(bytes).unwrap_err().to_string();
                assert!(e.contains(name), "{e}");
            }
        }
    }

    /// Against what ONNX Runtime answers on the same files, with Pillow's resize and Hugging
    /// Face's own tokenizer before it.
    #[test]
    #[ignore = "needs the real model's 380 MB, in the folder $VIOLETEAR_CONTENT_MODEL names"]
    fn the_real_model_answers_as_onnx_runtime_does() {
        let dir = std::env::var_os("VIOLETEAR_CONTENT_MODEL").expect("the model's folder");
        let model = Model::open(Path::new(&dir)).unwrap();
        // A red disc on a pale sky, with a grain, as flat colours suffer most from 8-bit weights.
        let photo = RgbaImage::from_fn(640, 360, |x, y| {
            let disc = x.abs_diff(200).pow(2) + y.abs_diff(140).pow(2) < 100 * 100;
            let [r, g, b] = if disc { [190, 10, 10] } else { [90, 140, 190] };
            let grain = ((x * 73 + y * 151 + x * y) % 64) as u8;
            image::Rgba([r + grain, g + grain, b + grain, 255])
        });
        let shown = model.image(&photo).unwrap();
        let long = "a photo of a dog and a cat on a beach at sunset, ".repeat(8);
        let said = ["A red circle", "Ein Hund am Strand", &long].map(|w| model.text(w).unwrap());
        let stored = include_bytes!("../tests/fixtures/content/onnxruntime.i8");
        let (stored, _) = stored.as_chunks::<768>();
        let close = |ours, at: usize| cosine(ours, &stored[at].map(|byte| byte as i8));
        // The processors round and saturate the photo's 8-bit sums each in their own way, while
        // its channels or its sides swapped give 0.92.
        assert!(close(&shown, 0) > 0.96, "{}", close(&shown, 0));
        for (at, said) in said.iter().enumerate() {
            assert!(close(said, at + 1) > 0.99, "{}", close(said, at + 1));
        }
        assert!(cosine(&shown, &said[0]) > cosine(&shown, &said[1]) + 0.1);
    }
}
