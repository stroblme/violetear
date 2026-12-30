//! Thumbnails in the freedesktop cache that GNOME Files and Loupe share, kept until their photo
//! changes.
//!
//! A thumbnail is `<root>/<size>/<MD5 of the photo's URI>.png`, and its tEXt chunks name the
//! photo and the mtime it had, as the
//! [thumbnail spec](https://specifications.freedesktop.org/thumbnail-spec/latest/) has it. A
//! photo no thumbnail could be made of is noted the same way in `<root>/fail/violetear-<version>/`,
//! so it is not tried again until it changes.

use std::fmt::Write as _;
use std::fs::{DirBuilder, File};
use std::io::{BufReader, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use rayon::prelude::*;

use crate::decode::{self, Decoded, Rgba32F, Source};
use crate::develop::{self, Params, Pipeline};
use crate::export::available_memory;
use crate::photo::Kind;
use crate::{Error, Result, color, heif, raw};

/// The spec's sizes, each a folder of thumbnails no longer than it either way.
const SIZES: [(&str, u32); 4] = [
    ("normal", 128),
    ("large", 256),
    ("x-large", 512),
    ("xx-large", 1024),
];

/// Which of the spec's [`SIZES`] a thumbnail asked for at `edge_px` is made at: the smallest that
/// holds it, the largest at most.
fn at(edge_px: u32) -> usize {
    (SIZES.iter())
        .position(|&(_, edge)| edge_px <= edge)
        .unwrap_or(SIZES.len() - 1)
}

/// The edge of the spec's size a thumbnail asked for at `edge_px` is made at, so a view that grows
/// past it knows a larger one is there to ask for.
pub fn size_for(edge_px: u32) -> u32 {
    SIZES[at(edge_px)].1
}

/// The thumbnail of `path` in the cache at `root` (`paths::thumbnails_dir()` for the user's),
/// made first unless a valid one is there, by violetear or another app.
///
/// It is the spec's smallest size that holds `edge_px` × `edge_px`, 1024 at most, and a smaller
/// photo is never grown. A RAW's is made of its largest embedded picture ([`pixels`]), or of its
/// development where it holds none or too small a one, and violetear makes none for a video, so for
/// those one another app made at a larger size stands in, and for a video or for a RAW that holds
/// no larger picture a smaller one too. A photo that does not decode is noted as failed, and a
/// note that still stands for it fails at once.
pub fn thumbnail(root: &Path, path: &Path, edge_px: u32) -> Result<PathBuf> {
    let entry = Entry::of(path, edge_px)?;
    let kind = Kind::of(&entry.path);
    let smaller = match entry.cached(root, matches!(kind, Some(Kind::Raw | Kind::Video))) {
        Some((held, holds)) if holds || kind == Some(Kind::Video) => return Ok(held),
        smaller => smaller.and_then(|(held, _)| std::fs::read(held).ok()),
    };
    let failed = root.join(FAILED).join(&entry.name);
    if smaller.is_none() && valid(&failed, &entry.keys) {
        let why = format!("{}: no thumbnail could be made of it", entry.path.display());
        return Err(Error::Thumb(why));
    }
    let (folder, edge) = SIZES[entry.at];
    let png = match (render(&entry.path, edge, &entry.keys), smaller) {
        (Ok(png), None) => png,
        (Ok(png), Some(smaller)) if longest(&png) > longest(&smaller) => png,
        // Kept at the size asked for too, so the RAW is not read again for it.
        (_, Some(smaller)) => smaller,
        // A video is for GTK's media to try, and a file that did not open may open later.
        (Err(e), None) => {
            if matches!(e, Error::Decode(_) | Error::Thumb(_)) && kind != Some(Kind::Video) {
                note(&failed, &entry.keys);
            }
            return Err(e);
        }
    };
    let thumb = root.join(folder).join(&entry.name);
    save(&thumb, &png)?;
    Ok(thumb)
}

/// The thumbnail the cache at `root` holds of the RAW at `path` at a smaller size than `edge_px`
/// asks for, which stands in while the one asked for is made.
fn smaller(root: &Path, path: &Path, edge_px: u32) -> Option<PathBuf> {
    let raw = Kind::of(path) == Some(Kind::Raw);
    let (held, holds) = held(root, path, edge_px).filter(|_| raw)?;
    (!holds).then_some(held)
}

/// The thumbnail the cache at `root` holds of `path` as it is now, of the size asked for at
/// `edge_px` or else the nearest, the larger ones first, and whether it is no smaller than that.
/// None is made.
pub fn held(root: &Path, path: &Path, edge_px: u32) -> Option<(PathBuf, bool)> {
    Entry::of(path, edge_px).ok()?.cached(root, true)
}

/// The longest side of `png`, which its header opens with.
fn longest(png: &[u8]) -> u32 {
    let side =
        |at| (png.get(at..at + 4)).and_then(|side| Some(u32::from_be_bytes(side.try_into().ok()?)));
    side(16).max(side(20)).unwrap_or(0)
}

/// Note in the cache at `root` that no thumbnail of `path` could be made outside the core, as of
/// a video GTK's media shows no frame of, so it is not tried again until it changes.
pub fn fail(root: &Path, path: &Path) {
    if let Ok(Entry { name, keys, .. }) = Entry::of(path, 0) {
        note(&root.join(FAILED).join(name), &keys);
    }
}

/// Whether the cache at `root` notes that no thumbnail of `path` as it is now could be made.
pub fn failed(root: &Path, path: &Path) -> bool {
    Entry::of(path, 0).is_ok_and(|e| valid(&root.join(FAILED).join(e.name), &e.keys))
}

/// Where violetear notes its failures under the cache's root, as the spec has each app note its
/// own. Raise the last number where a decoder comes to read files it could not, which are tried
/// again then.
const FAILED: &str = concat!("fail/violetear-", env!("CARGO_PKG_VERSION"), "-3");

/// Note at `failed` that the photo `keys` name has no thumbnail, in an empty PNG holding them as
/// the spec's failures do. A note that cannot be written only means the photo is tried again.
fn note(failed: &Path, keys: &[(&str, String)]) {
    let png = encode(failed, &image::RgbaImage::new(1, 1), keys);
    if let Err(e) = png.and_then(|png| save(failed, &png)) {
        tracing::debug!("noting a failed thumbnail: {e}");
    }
}

/// Whether the picture of `rgba` shows nothing, as a video's frame does before it fades in: each
/// colour's variance over its pixels is no more than GNOME's video thumbnailer calls boring.
pub fn plain(rgba: &[u8]) -> bool {
    const BORING: f64 = 256.0;
    let pixels = rgba.len() as f64 / 4.0;
    (0..3).all(|c| {
        let values = || (rgba.iter().skip(c).step_by(4)).map(|&v| f64::from(v));
        let mean = values().sum::<f64>() / pixels;
        values().map(|v| (v - mean).powi(2)).sum::<f64>() / pixels <= BORING
    })
}

/// Write `rgba`, `width` × `height` sRGB pixels with straight alpha that something outside the
/// core made of `path`, as GTK's media makes a video's frame, as its thumbnail at the spec's
/// smallest size that holds `edge_px`, shrunk to fit it.
pub fn store(
    root: &Path,
    path: &Path,
    edge_px: u32,
    (width, height): (u32, u32),
    rgba: Vec<u8>,
) -> Result<PathBuf> {
    let Entry {
        path,
        at,
        name,
        keys,
    } = Entry::of(path, edge_px)?;
    let (folder, edge) = SIZES[at];
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(|| {
        let why = format!("{width} × {height} pixels do not fit their bytes");
        Error::Thumb(format!("{}: {why}", path.display()))
    })?;
    let image = decode::shrink(image::DynamicImage::ImageRgba8(image), edge, true)?;
    let thumb = root.join(folder).join(name);
    save(&thumb, &encode(&path, &image.into_rgba8(), &keys)?)?;
    Ok(thumb)
}

/// A photo's thumbnail in the cache: the photo's absolute path, the spec's size it is asked at, of
/// [`SIZES`], its file's name in each size's folder and the keys that say which photo, as it is
/// now, it shows.
struct Entry {
    path: PathBuf,
    at: usize,
    name: String,
    keys: [(&'static str, String); 3],
}

impl Entry {
    fn of(path: &Path, edge_px: u32) -> Result<Entry> {
        let path = std::path::absolute(path).map_err(|e| Error::io(path.display(), e))?;
        let meta = std::fs::metadata(&path).map_err(|e| Error::io(path.display(), e))?;
        let at = at(edge_px);
        let uri = uri(&path);
        let name = format!("{:x}.png", md5::compute(&uri));
        let keys = [
            ("Thumb::URI", uri),
            ("Thumb::MTime", meta.mtime().to_string()),
            // Optional in the spec, and GNOME writes none.
            ("Thumb::Size", meta.len().to_string()),
        ];
        Ok(Entry {
            path,
            at,
            name,
            keys,
        })
    }

    /// The thumbnail the cache at `root` holds of it, and whether that is no smaller than the one
    /// asked for. One of another size will do only where `any` says, the nearest larger first.
    fn cached(&self, root: &Path, any: bool) -> Option<(PathBuf, bool)> {
        (self.at..SIZES.len())
            .chain((0..self.at).rev())
            .take(if any { SIZES.len() } else { 1 })
            .map(|at| (root.join(SIZES[at].0).join(&self.name), at >= self.at))
            .find(|(thumb, _)| valid(thumb, &self.keys))
    }
}

/// [`thumbnail`] for each of `paths`, one file per core where memory allows, handing each result to
/// `done` as it is ready. It returns once all are, so a window calls it off its main thread.
pub fn thumbnails(
    root: &Path,
    paths: &[PathBuf],
    edge_px: u32,
    done: impl Fn(&Path, Result<PathBuf>) + Sync,
) {
    thumbnails_while(root, paths, edge_px, |_| true, done);
}

/// [`thumbnails`] on threads of their own, one a core, apart from the global pool the editing
/// engine renders on, so a render never waits behind a batch. Each photo `wanted` no longer wants
/// as its turn comes is left out and told [`Error::Cancelled`], so a grid that moves on drops
/// the photos it no longer shows. A RAW the cache holds at a smaller size is told that one first, as
/// its turn comes. Where memory is short fewer photos than cores are made at once ([`at_once`]).
pub fn thumbnails_while(
    root: &Path,
    paths: &[PathBuf],
    edge_px: u32,
    wanted: impl Fn(&Path) -> bool + Sync,
    done: impl Fn(&Path, Result<PathBuf>) + Sync,
) {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let most = at_once(available_memory(), cores);
    capped(paths, most, |path| match wanted(path) {
        true => {
            if let Some(held) = smaller(root, path, edge_px) {
                done(path, Ok(held));
            }
            done(path, thumbnail(root, path, edge_px));
        }
        false => done(path, Err(Error::Cancelled)),
    });
}

/// Run `make` for each of `paths` on the thumbnails' own threads, at most `most` at once.
fn capped(paths: &[PathBuf], most: usize, make: impl Fn(&Path) + Sync) {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    // Not fewer threads, since a thread waiting for its photo's resize takes up another photo
    // meanwhile and would hold both whole.
    // ponytail: each part waits for its slowest photo; threads that take the next one would not.
    let batch = || {
        (paths.chunks(most)).for_each(|part| part.par_iter().for_each(|path| make(path)));
    };
    let pool = POOL.get_or_init(|| {
        let threads =
            rayon::ThreadPoolBuilder::new().thread_name(|i| format!("violetear-thumb-{i}"));
        // Without them the batch takes the global pool, as it did before it had its own.
        threads
            .build()
            .inspect_err(|e| tracing::warn!("the thumbnail threads: {e}"))
            .ok()
    });
    match pool {
        Some(pool) => pool.install(batch),
        None => batch(),
    }
}

/// What a photo decoded whole takes, a 33 MP JPEG's.
const WHOLE: u64 = 100 << 20;

/// How many photos a batch of thumbnails decodes at once, each held whole until it is shrunk: as
/// many as a quarter of the `available` bytes holds, and no cap once that is one for each core.
fn at_once(available: Option<u64>, cores: usize) -> usize {
    let most = available.and_then(|bytes| usize::try_from(bytes / 4 / WHOLE).ok());
    most.filter(|&n| n < cores).map_or(usize::MAX, |n| n.max(1))
}

/// A PNG of `path` in sRGB no longer than `edge` either way, as a thumbnail is made, for a cache of
/// violetear's own that names no photo in its keys, as a library over WebDAV keeps one of a photo
/// its server makes no preview of.
pub fn png(path: &Path, edge: u32) -> Result<Vec<u8>> {
    render(path, edge, &[])
}

/// `path`'s `file://` URI, escaped as GLib's `g_filename_to_uri` does, so that its MD5 names the
/// thumbnail GNOME's apps look for.
fn uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"!$&'()*+,-./:=@_~".contains(&b) {
            uri.push(char::from(b));
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri
}

/// Whether `thumb` says what `keys` do, `Thumb::Size` only where it has one. Read up to its pixels.
fn valid(thumb: &Path, keys: &[(&str, String)]) -> bool {
    let Ok(file) = File::open(thumb) else {
        return false;
    };
    let Ok(reader) = png::Decoder::new(BufReader::new(file)).read_info() else {
        return false;
    };
    let text = &reader.info().uncompressed_latin1_text;
    keys.iter().all(
        |(key, value)| match text.iter().find(|t| t.keyword == *key) {
            Some(t) => t.text == *value,
            None => *key == "Thumb::Size",
        },
    )
}

/// A PNG of `path` in sRGB no longer than `edge` either way, holding `keys` as tEXt chunks.
///
/// A JPEG's is made of the preview its camera filed after it where that is no smaller than `edge`,
/// in the shape the photo itself would have. Only here and not in [`pixels`], as the analysis pass
/// measures by those how sharp a photo is.
fn render(path: &Path, edge: u32, keys: &[(&str, String)]) -> Result<Vec<u8>> {
    if Kind::of(path) == Some(Kind::Video) {
        let why = format!(
            "{}: videos have no thumbnails of violetear's own",
            path.display()
        );
        return Err(Error::Thumb(why));
    }
    let picture = match decode::filed(path, edge) {
        Some((preview, size)) => of(preview, Some(size), edge)?,
        None => pixels(path, edge)?,
    };
    encode(path, &picture.rgba, keys)
}

/// A PNG of `path`'s `rgba`, holding `keys` as tEXt chunks.
fn encode(path: &Path, rgba: &image::RgbaImage, keys: &[(&str, String)]) -> Result<Vec<u8>> {
    let failed = |e: png::EncodingError| Error::Thumb(format!("{}: {e}", path.display()));
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, rgba.width(), rgba.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    for (key, value) in keys {
        encoder
            .add_text_chunk(key.to_string(), value.clone())
            .map_err(failed)?;
    }
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(rgba).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(png)
}

/// A photo upright in sRGB, as a thumbnail or a view shows it.
pub struct Picture {
    pub rgba: image::RgbaImage,
    /// The photo's upright size whole, which a shrunk picture is smaller than.
    pub whole: (u32, u32),
    /// What `rgba` was rendered from in linear light, where it is a RAW's development.
    pub developed: Option<Decoded>,
}

/// `path` upright in sRGB no longer than `edge` either way, as a thumbnail holds it, shrunk in
/// the file's own colours before they are converted.
///
/// A HEIF is the largest preview filed in it where that is no smaller than `edge`, which takes a
/// tenth of the time the photo does. A RAW is its largest embedded picture, which stands in for its
/// development in the loupe too. One that holds none rawler reads, as an ORF, or one too small for
/// `edge` is developed at half its size in its place, or whole for an `edge` of `u32::MAX`, and
/// rendered as the loupe renders an untouched RAW.
pub fn pixels(path: &Path, edge: u32) -> Result<Picture> {
    if Kind::of(path) != Some(Kind::Raw) {
        // On one thread, as a batch has other photos for the others.
        let read = || decode::read_on(path, 1);
        let size = || crate::exif::turned(&mut std::fs::File::open(path).ok()?);
        let source = match heif::preview(path, edge, 1) {
            Some(preview) => preview,
            None => match size() {
                Some((w, h)) => {
                    let peak = (u64::from(w) * u64::from(h)).saturating_mul(PIXEL);
                    in_turn(peak.min(decode::MAX_ALLOC), read)?
                }
                None => read()?,
            },
        };
        return of(source, None, edge);
    }
    let shown = match raw::preview(path) {
        Ok(Some(source)) => of(source, None, edge)?,
        // Damaged or of no kind rawler reads, which its development says best.
        Ok(None) | Err(Error::Decode(_)) => return developed(path, edge),
        Err(e) => return Err(e),
    };
    // Too small is a picture that would be filed at a smaller size than a thumbnail for `edge`, as
    // each edge that asks for that one is larger than it, or that fits the smallest, as the
    // 128 × 96 CHDK draws without a white balance. A larger one spares the development.
    let longest = |(width, height): (u32, u32)| width.max(height);
    let small = at(longest(shown.whole)) < at(edge).max(1);
    let own = small.then(|| developed(path, edge).ok()).flatten();
    // Unless that fails or comes out smaller still.
    let made = |picture: &Picture| longest(picture.rgba.dimensions());
    Ok(own.filter(|own| made(own) >= made(&shown)).unwrap_or(shown))
}

/// The preview a camera filed after the JPEG at `path`, upright in sRGB at its own size, which
/// shows the photo while it decodes, `None` for a photo without one.
pub fn embedded(path: &Path) -> Option<image::RgbaImage> {
    Some(of(decode::preview(path)?, None, u32::MAX).ok()?.rgba)
}

/// `source` as [`pixels`] answers it, a preview in the shape of its photo, whose upright size is
/// `photo`, as a camera rounds the shorter side.
fn of(source: Source, photo: Option<(u32, u32)>, edge: u32) -> Result<Picture> {
    let Source {
        image,
        mut icc,
        orientation,
        ..
    } = source;
    let own = decode::upright((image.width(), image.height()), orientation);
    let whole = photo.unwrap_or(own);
    let (width, height) = decode::upright(decode::fit(whole.0, whole.1, edge), orientation);
    let mut image = decode::resize(image, width, height, true)?;
    image.apply_orientation(orientation);
    Ok(Picture {
        rgba: color::to_srgb8_of(image, &mut icc),
        whole,
        developed: None,
    })
}

/// The RAW at `path` developed for [`pixels`], whole without its linear light, which would hold
/// it twice.
fn developed(path: &Path, edge: u32) -> Result<Picture> {
    let baseline = Params::baseline(Kind::Raw);
    let picture = |pixels: &Rgba32F, whole, developed| Picture {
        rgba: image::RgbaImage::from_raw(pixels.width, pixels.height, color::to_srgb8(pixels))
            .expect("four bytes a pixel"),
        whole,
        developed,
    };
    if edge == u32::MAX {
        let whole = develop::render(path, &baseline)?;
        return Ok(picture(&whole.pixels, whole.size, None));
    }
    let bytes = std::fs::metadata(path)
        .map_err(|e| Error::io(path.display(), e))?
        .len();
    let half = in_turn(bytes * PEAK, || decode::decode_scaled(path, edge))?;
    let mut pipeline = Pipeline::new(half.pixels.clone()).with_raw(true);
    let rendered = pipeline.render(&baseline);
    Ok(picture(rendered, half.size, Some(half)))
}

/// The memory a development takes at its peak for each byte of its RAW, the most measured of any
/// but the smallest.
const PEAK: u64 = 18;

/// The memory a HEIF, an AVIF or a JPEG XL takes at its peak for each of its pixels, the most
/// measured of the three, where [`WHOLE`] has a JPEG's three bytes.
const PIXEL: u64 = 13;

/// Run `develop`, which takes `bytes` of memory, once those running leave it room in a quarter
/// of the memory available, or alone where none leaves that much, so a grid of RAWs that hold no
/// picture or of large JPEG XLs never holds more of them at once than the machine takes.
///
/// It runs on a thread of its own, as a thumbnail thread waiting for its rows would take up
/// another photo meanwhile (`capped`), whose wait here would then keep the first from ending.
fn in_turn<T: Send>(bytes: u64, develop: impl FnOnce() -> T + Send) -> T {
    static TAKEN: Mutex<u64> = Mutex::new(0);
    static FREED: Condvar = Condvar::new();
    let taken = || -> MutexGuard<u64> { TAKEN.lock().unwrap_or_else(PoisonError::into_inner) };
    let full = |taken: &mut u64| {
        let room = available_memory().map_or(u64::MAX, |free| (free + *taken) / 4);
        *taken > 0 && *taken + bytes > room
    };
    let waited = FREED.wait_while(taken(), full);
    *waited.unwrap_or_else(PoisonError::into_inner) += bytes;
    let done = std::thread::scope(|scope| scope.spawn(develop).join());
    *taken() -= bytes;
    FREED.notify_all();
    done.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Write `png` to `thumb` through a temp file renamed over it, so no reader sees half of one.
/// The spec asks for folders only the user can enter and files only the user can read.
fn save(thumb: &Path, png: &[u8]) -> Result<()> {
    let failed = |e: std::io::Error| Error::Thumb(format!("{}: {e}", thumb.display()));
    let dir = thumb
        .parent()
        .expect("a thumbnail lies in its size's folder");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failed)?;
    // A temp file is 0600, and no fsync: a cache lost in a crash is made again.
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    tmp.write_all(png).map_err(failed)?;
    tmp.persist(thumb).map_err(|e| failed(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Etag;
    use std::time::{Duration, SystemTime};

    #[test]
    fn the_uri_is_escaped_as_glib_escapes_it() {
        // What `GLib.filename_to_uri` returns for the same path.
        assert_eq!(
            uri(Path::new("/tmp/a b!$&'()*+,;=:@~[]#%?<>{}|^`\"é")),
            "file:///tmp/a%20b!$&'()*+,%3B=:@~%5B%5D%23%25%3F%3C%3E%7B%7D%7C%5E%60%22%C3%A9"
        );
    }

    #[test]
    fn a_size_holds_every_edge_up_to_it() {
        let sizes: Vec<u32> = [96, 128, 168, 296, 384, 768, 2048].map(size_for).into();
        assert_eq!(sizes, [128, 128, 256, 512, 512, 1024, 1024]);
    }

    #[test]
    fn a_batch_decodes_no_more_photos_at_once_than_the_memory_holds() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        assert_eq!(at_once(Some(16 << 30), 8), usize::MAX, "none on a desktop");
        assert_eq!(at_once(Some(1 << 30), 8), 2);
        assert_eq!(at_once(Some(100 << 20), 8), 1);
        assert_eq!(at_once(None, 8), usize::MAX);

        // Work on the pool inside each photo, as its resize is, lets a waiting thread take up more.
        let (now, most, made) = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        capped(&vec![PathBuf::new(); 32], 3, |_| {
            most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
            (0..64)
                .into_par_iter()
                .for_each(|_| std::thread::sleep(Duration::from_micros(50)));
            now.fetch_sub(1, SeqCst);
            made.fetch_add(1, SeqCst);
        });
        assert_eq!(made.into_inner(), 32);
        assert!(most.into_inner() <= 3);
    }

    /// Each takes more than the machine has, so they run one after the other, also where a thread
    /// of the pool would take up another meanwhile.
    #[test]
    fn developments_the_memory_does_not_hold_together_take_turns() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let (now, most, made) = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        capped(&vec![PathBuf::new(); 64], usize::MAX, |_| {
            in_turn(1 << 50, || {
                most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                (0..64)
                    .into_par_iter()
                    .for_each(|_| std::thread::sleep(Duration::from_micros(50)));
                now.fetch_sub(1, SeqCst);
            });
            made.fetch_add(1, SeqCst);
        });
        assert_eq!((most.into_inner(), made.into_inner()), (1, 64));
    }

    #[test]
    fn a_thumbnail_is_reused_until_its_photo_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let photo = dir.path().join("a photo.jpg");
        image::RgbImage::from_pixel(600, 400, image::Rgb([200, 100, 50]))
            .save(&photo)
            .unwrap();

        let thumb = thumbnail(&root, &photo, 200).unwrap();
        assert_eq!(thumb.parent(), Some(root.join("large").as_path()));
        assert_eq!(image::image_dimensions(&thumb).unwrap(), (256, 170));
        let made = Etag::of(&thumb).unwrap();
        assert_eq!(thumbnail(&root, &photo, 200).unwrap(), thumb);
        assert_eq!(Etag::of(&thumb).unwrap(), made, "reused");

        let later = SystemTime::now() + Duration::from_secs(10);
        let file = File::options().write(true).open(&photo).unwrap();
        file.set_modified(later).unwrap();
        assert_eq!(thumbnail(&root, &photo, 200).unwrap(), thumb);
        assert_ne!(Etag::of(&thumb).unwrap(), made, "made again");
    }

    /// A turned photo in Display P3 with a preview of a camera's shape after it, which names neither.
    #[test]
    fn a_jpegs_thumbnail_is_made_of_the_preview_filed_after_it_and_looks_as_the_photos_own() {
        let dir = tempfile::tempdir().unwrap();
        let p3 = crate::testing::display_p3();
        // Exif of one entry, Orientation 6.
        let turned = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let photo = image::RgbImage::from_fn(1200, 800, |x, y| {
            image::Rgb([100 + (x / 15) as u8, 100 + (y / 10) as u8, 100])
        });
        let jpeg = |picture: &image::RgbImage, whole: bool| {
            let mut out = Vec::new();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
            if whole {
                image::ImageEncoder::set_icc_profile(&mut encoder, p3.clone()).unwrap();
                image::ImageEncoder::set_exif_metadata(&mut encoder, turned.to_vec()).unwrap();
            }
            picture.write_with_encoder(encoder).unwrap();
            out
        };
        let whole = jpeg(&photo, true);
        let path = dir.path().join("photo.jpg");
        let mut count = 0;
        // The thumbnail made of `file` for `edge`, in a cache of its own.
        let mut made = |file: &[u8], edge| {
            std::fs::write(&path, file).unwrap();
            count += 1;
            let thumb = thumbnail(&dir.path().join(count.to_string()), &path, edge).unwrap();
            assert!(valid(&thumb, &Entry::of(&path, edge).unwrap().keys));
            image::open(thumb).unwrap().into_rgba8()
        };
        let filed = |picture: &image::RgbImage| {
            crate::testing::mpf(&whole, &[(0x0001_0002, &jpeg(picture, false))])
        };
        let small = |w, h| image::imageops::resize(&photo, w, h, image::imageops::Triangle);
        let same = small(612, 410);
        for edge in [128, 256, 512] {
            let (own, preview) = (made(&whole, edge), made(&filed(&same), edge));
            assert_eq!(preview.dimensions(), own.dimensions());
            assert_eq!(own.height(), edge, "upright");
            let off = own.iter().zip(preview.iter()).map(|(a, b)| a.abs_diff(*b));
            assert!(off.max() < Some(8), "{edge}");
        }

        // It is made of the preview, but not where that is smaller or of another shape.
        let blue = |w, h| image::RgbImage::from_pixel(w, h, image::Rgb([0, 0, 250]));
        let is_blue = |shown: image::RgbaImage| shown.get_pixel(60, 60).0[2] > 200;
        assert!(is_blue(made(&filed(&blue(612, 410)), 512)));
        assert!(!is_blue(made(&filed(&blue(612, 410)), 1024)));
        assert!(!is_blue(made(&filed(&blue(600, 450)), 512)));
        // The analysis pass goes by the photo alone.
        std::fs::write(&path, filed(&blue(612, 410))).unwrap();
        assert!(!is_blue(pixels(&path, 512).unwrap().rgba));
    }

    #[test]
    fn a_png_of_its_own_is_shrunk_to_the_edge_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.png");
        image::RgbImage::new(600, 400).save(&photo).unwrap();
        let png = png(&photo, 168).unwrap();
        let size = image::load_from_memory(&png).unwrap();
        assert_eq!((size.width(), size.height()), (168, 112));
    }

    /// Display P3's green, which the 8-bit tables clip to sRGB's, and a blend with it keep the hue
    /// they have in the loupe, while a photo tagged sRGB keeps its bytes.
    #[test]
    fn a_thumbnail_of_a_wide_gamut_photo_shows_what_the_loupe_does() {
        let dir = tempfile::tempdir().unwrap();
        let photo = image::RgbImage::from_fn(96, 64, |x, y| {
            image::Rgb([(x * 2) as u8, 255 - y as u8, (x + y) as u8 / 2])
        });
        let shown = |profile: moxcms::ColorProfile| {
            let path = dir.path().join("photo.png");
            let mut out = Vec::new();
            let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
            image::ImageEncoder::set_icc_profile(&mut encoder, profile.encode().unwrap()).unwrap();
            photo.write_with_encoder(encoder).unwrap();
            std::fs::write(&path, out).unwrap();
            let loupe = decode::decode_scaled(&path, 48).unwrap();
            let thumb = pixels(&path, 48).unwrap().rgba;
            (thumb.into_raw(), color::to_srgb8(&loupe.pixels))
        };
        for profile in [
            moxcms::ColorProfile::new_display_p3(),
            moxcms::ColorProfile::new_adobe_rgb(),
        ] {
            let (thumb, loupe) = shown(profile);
            assert!(thumb == loupe);
        }
        let (thumb, _) = shown(moxcms::ColorProfile::new_srgb());
        let own = decode::shrink(photo.clone().into(), 48, true).unwrap();
        assert!(thumb == own.into_rgba8().into_raw());
    }

    /// A video's thumbnail as GNOME's thumbnailers write one into `size`, with no `Thumb::Size`.
    fn plant(root: &Path, video: &Path, size: &str) -> PathBuf {
        let mtime = std::fs::metadata(video).unwrap().mtime().to_string();
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .add_text_chunk("Thumb::URI".to_string(), uri(video))
            .unwrap();
        encoder
            .add_text_chunk("Thumb::MTime".to_string(), mtime)
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0; 4]).unwrap();
        writer.finish().unwrap();
        let thumb = (root.join(size)).join(format!("{:x}.png", md5::compute(uri(video))));
        save(&thumb, &png).unwrap();
        thumb
    }

    /// The fixture JPEG is turned by its own EXIF, which a preview's decode leaves aside, and the
    /// DNG turns its preview the same way by its own orientation.
    #[test]
    fn a_raws_thumbnail_is_its_preview_or_its_development_turned_by_the_raws_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let jpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let raw = dir.path().join("IMG_0104.DNG");
        let preview = std::fs::read(&jpeg).unwrap();
        std::fs::write(
            &raw,
            crate::testing::dng(&preview, 6, "2025:08:03 06:43:56"),
        )
        .unwrap();

        let shown = pixels(&raw, 1024).unwrap();
        assert_eq!((shown.whole, shown.developed.is_none()), ((400, 600), true));
        assert_eq!(shown.rgba, pixels(&jpeg, 1024).unwrap().rgba);
        let thumb = thumbnail(&root, &raw, 168).unwrap();
        assert_eq!(image::image_dimensions(&thumb).unwrap(), (170, 256));

        // One that holds no preview is developed in its place, at half its size.
        let bare = dir.path().join("IMG_0105.DNG");
        let dng = crate::testing::bare_dng(&preview, 6, "2025:08:03 06:43:56");
        std::fs::write(&bare, dng).unwrap();
        let shown = pixels(&bare, 1024).unwrap();
        assert_eq!(
            (shown.whole, shown.rgba.dimensions()),
            ((400, 600), (200, 300))
        );
        assert_eq!(
            (shown.developed).map(|d| (d.pixels.width, d.pixels.height)),
            Some((200, 300))
        );
        assert_eq!(
            pixels(&bare, u32::MAX).unwrap().rgba.dimensions(),
            (400, 600)
        );
        let thumb = thumbnail(&root, &bare, 168).unwrap();
        assert_eq!(image::image_dimensions(&thumb).unwrap(), (170, 256));

        // A larger size is made of what the RAW holds, the one the cache holds told meanwhile.
        let told = Mutex::new(Vec::new());
        thumbnails(&root, std::slice::from_ref(&raw), 300, |_, made| {
            let size = image::image_dimensions(made.unwrap()).unwrap();
            told.lock().unwrap().push(size);
        });
        assert_eq!(told.into_inner().unwrap(), [(170, 256), (341, 512)]);
        // Another app's stays where the RAW holds no larger picture.
        let small = dir.path().join("IMG_0106.DNG");
        let mut preview = std::io::Cursor::new(Vec::new());
        (image::RgbImage::new(60, 40).write_to(&mut preview, image::ImageFormat::Jpeg)).unwrap();
        let dng = crate::testing::dng(preview.get_ref(), 1, "2025:08:03 06:43:56");
        std::fs::write(&small, dng).unwrap();
        let keys = Entry::of(&small, 0).unwrap().keys;
        let theirs = encode(&small, &image::RgbaImage::new(128, 85), &keys).unwrap();
        let name = Entry::of(&small, 0).unwrap().name;
        save(&root.join("normal").join(name), &theirs).unwrap();
        let thumb = thumbnail(&root, &small, 300).unwrap();
        assert!(thumb.starts_with(root.join("x-large")));
        assert_eq!(std::fs::read(thumb).unwrap(), theirs);

        // A picture as small as CHDK's gives way to the development at every size, and one that
        // fits the size below the one asked for at that size alone.
        let whole = std::fs::read(&jpeg).unwrap();
        let held = |(w, h): (u32, u32), name: &str| {
            let grey = image::RgbImage::from_pixel(w, h, image::Rgb([128; 3]));
            let mut small = std::io::Cursor::new(Vec::new());
            grey.write_to(&mut small, image::ImageFormat::Jpeg).unwrap();
            let (sensor, taken) = (crate::testing::Sensor::Rggb, "2025:08:03 06:43:56");
            let dng = crate::testing::dng_showing(sensor, &whole, small.get_ref(), 1, taken);
            let path = dir.path().join(name);
            std::fs::write(&path, dng).unwrap();
            [128, 256, 512].map(|edge| {
                let png = render(&path, edge, &[]).unwrap();
                let rgb = image::load_from_memory(&png).unwrap().into_rgb8();
                let grey = rgb.get_pixel(rgb.width() / 2, rgb.height() / 2);
                (longest(&png), grey.0.iter().all(|v| v.abs_diff(128) < 3))
            })
        };
        let chdk = held((128, 96), "IMG_0107.DNG");
        assert_eq!(chdk, [(128, false), (256, false), (300, false)]);
        let usable = held((160, 120), "IMG_0108.DNG");
        assert_eq!(usable, [(128, true), (160, true), (300, false)]);
        // For every view, not only for a thumbnail.
        let seen = pixels(&dir.path().join("IMG_0107.DNG"), 1616).unwrap();
        assert_eq!((seen.whole, seen.developed.is_some()), ((600, 400), true));

        // One whose DNG says its picture is in Adobe RGB, in the place of its light's tag, shows it
        // as a JPEG of that profile.
        let red = image::RgbImage::from_pixel(600, 400, image::Rgb([200, 40, 40]));
        let mut dng = crate::testing::dng(&crate::testing::jpeg_in(&red, None), 1, "");
        let light = [0x5A, 0xC6, 3, 0, 1, 0, 0, 0, 21];
        let at = dng.windows(light.len()).rposition(|w| w == light).unwrap();
        dng[at..at + light.len()].copy_from_slice(&[0x1A, 0xC7, 3, 0, 1, 0, 0, 0, 3]);
        let (adobe, tagged) = (
            dir.path().join("_IMG0109.DNG"),
            dir.path().join("tagged.jpg"),
        );
        std::fs::write(&adobe, dng).unwrap();
        let profile = color::adobe_rgb_profile();
        std::fs::write(&tagged, crate::testing::jpeg_in(&red, Some(&profile))).unwrap();
        assert_eq!(
            pixels(&adobe, 600).unwrap().rgba,
            pixels(&tagged, 600).unwrap().rgba
        );

        let placeholder = dir.path().join("IMG_0102.CR3");
        std::fs::write(&placeholder, b"").unwrap();
        assert!(thumbnail(&root, &placeholder, 168).is_err());
    }

    #[test]
    fn a_frame_made_outside_the_core_is_the_videos_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"frames").unwrap();
        let stored = store(&root, &video, 168, (512, 288), vec![200; 512 * 288 * 4]).unwrap();
        assert_eq!(image::image_dimensions(&stored).unwrap(), (256, 144));
        assert_eq!(thumbnail(&root, &video, 168).unwrap(), stored);
    }

    #[test]
    fn a_photo_that_does_not_decode_is_tried_again_only_once_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let photo = dir.path().join("broken.jpg");
        std::fs::write(&photo, b"no JPEG").unwrap();
        assert!(matches!(
            thumbnail(&root, &photo, 168),
            Err(Error::Decode(_))
        ));
        assert!(failed(&root, &photo));
        assert!(matches!(
            thumbnail(&root, &photo, 168),
            Err(Error::Thumb(_))
        ));

        image::RgbImage::new(60, 40).save(&photo).unwrap();
        let later = SystemTime::now() + Duration::from_secs(10);
        File::options()
            .write(true)
            .open(&photo)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(!failed(&root, &photo));
        assert!(thumbnail(&root, &photo, 168).is_ok());

        // A video is GTK's to fail, which its frame notes from outside the core.
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"frames").unwrap();
        assert!(thumbnail(&root, &video, 168).is_err());
        assert!(!failed(&root, &video));
        fail(&root, &video);
        assert!(failed(&root, &video));
    }

    #[test]
    fn a_photo_no_longer_wanted_is_left_out_of_its_batch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let photos = ["a.png", "b.png"].map(|name| dir.path().join(name));
        for photo in &photos {
            image::RgbImage::new(60, 40).save(photo).unwrap();
        }
        let made = std::sync::Mutex::new(Vec::new());
        let wanted = |path: &Path| path.ends_with("a.png");
        thumbnails_while(&root, &photos, 168, wanted, |path, thumb| {
            let name = path.file_name().unwrap().to_owned();
            made.lock()
                .unwrap()
                .push((name, thumb.map_err(|e| e == Error::Cancelled)));
        });
        let mut made = made.into_inner().unwrap();
        made.sort();
        assert!(made[0].1.is_ok() && made[1].1 == Err(true), "{made:?}");
    }

    #[test]
    fn a_frame_of_one_colour_is_plain() {
        assert!(plain(&[12, 200, 3, 255].repeat(64)));
        assert!(plain(&[[0, 0, 0, 255], [9, 9, 9, 255]].concat().repeat(32)));
        assert!(!plain(
            &[[0, 0, 0, 255], [0, 90, 0, 255]].concat().repeat(32)
        ));
    }

    #[test]
    fn a_video_shows_the_thumbnail_another_app_made_at_any_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"frames").unwrap();
        assert!(
            thumbnail(&root, &video, 168).is_err(),
            "none of violetear's own"
        );

        let larger = plant(&root, &video, "x-large");
        assert_eq!(thumbnail(&root, &video, 168).unwrap(), larger);
        assert_eq!(held(&root, &video, 168), Some((larger.clone(), true)));
        assert_eq!(held(&root, &video, 1024), Some((larger, false)), "smaller");
        let asked = plant(&root, &video, "large");
        assert_eq!(
            thumbnail(&root, &video, 168).unwrap(),
            asked,
            "its own size first"
        );
    }
}
