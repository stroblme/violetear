//! Thumbnails in the freedesktop cache that GNOME Files and Loupe share, kept until their photo
//! changes.
//!
//! A thumbnail is `<root>/<size>/<MD5 of the photo's URI>.png`, and its tEXt chunks name the
//! photo and the mtime it had, as the
//! [thumbnail spec](https://specifications.freedesktop.org/thumbnail-spec/latest/) has it.

use std::fmt::Write as _;
use std::fs::{DirBuilder, File};
use std::io::{BufReader, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use image::metadata::Orientation;
use rayon::prelude::*;

use crate::decode::{self, Source};
use crate::photo::Kind;
use crate::{Error, Result, color, raw};

/// The spec's sizes, each a folder of thumbnails no longer than it either way.
const SIZES: [(&str, u32); 4] = [
    ("normal", 128),
    ("large", 256),
    ("x-large", 512),
    ("xx-large", 1024),
];

/// The thumbnail of `path` in the cache at `root` (`paths::thumbnails_dir()` for the user's),
/// made first unless a valid one is there, by colibri or another app.
///
/// It is the spec's smallest size that holds `edge_px` × `edge_px`, 1024 at most, and a smaller
/// photo is never grown. A RAW's is made from its largest embedded picture, and colibri makes
/// none for a video, so for those one another app made at another size stands in first, the
/// nearest larger first.
pub fn thumbnail(root: &Path, path: &Path, edge_px: u32) -> Result<PathBuf> {
    let Entry {
        path,
        at,
        name,
        keys,
    } = Entry::of(path, edge_px)?;
    let (folder, edge) = SIZES[at];
    let thumb = root.join(folder).join(&name);
    if valid(&thumb, &keys) {
        return Ok(thumb);
    }
    if matches!(Kind::of(&path), Some(Kind::Raw | Kind::Video)) {
        let others = SIZES[at + 1..].iter().chain(SIZES[..at].iter().rev());
        let made =
            (others.map(|(folder, _)| root.join(folder).join(&name))).find(|t| valid(t, &keys));
        if let Some(made) = made {
            return Ok(made);
        }
    }
    save(&thumb, &render(&path, edge, &keys)?)?;
    Ok(thumb)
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
        let at = (SIZES.iter())
            .position(|&(_, edge)| edge_px <= edge)
            .unwrap_or(SIZES.len() - 1);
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
}

/// [`thumbnail`] for each of `paths`, one file per core, handing each result to `done` as it is
/// ready. It returns once all are, so a window calls it off its main thread.
pub fn thumbnails(
    root: &Path,
    paths: &[PathBuf],
    edge_px: u32,
    done: impl Fn(&Path, Result<PathBuf>) + Sync,
) {
    paths
        .par_iter()
        .for_each(|path| done(path, thumbnail(root, path, edge_px)));
}

/// A PNG of `path` in sRGB no longer than `edge` either way, as a thumbnail is made, for a cache of
/// colibri's own that names no photo in its keys, as a library over WebDAV keeps one of a photo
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
fn render(path: &Path, edge: u32, keys: &[(&str, String)]) -> Result<Vec<u8>> {
    if Kind::of(path) == Some(Kind::Video) {
        let why = format!(
            "{}: videos have no thumbnails of colibri's own",
            path.display()
        );
        return Err(Error::Thumb(why));
    }
    let (rgba, _) = pixels(path, edge)?;
    encode(path, &rgba, keys)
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

/// `path` upright in sRGB no longer than `edge` either way, as a thumbnail holds it, shrunk in
/// the file's own colours before they are converted, beside the upright size it has whole.
///
/// A RAW is its largest embedded picture, which is how the loupe shows one too, at the screen's
/// size, until RAW development exists.
pub fn pixels(path: &Path, edge: u32) -> Result<(image::RgbaImage, (u32, u32))> {
    let Source {
        image,
        mut icc,
        orientation,
        ..
    } = match Kind::of(path) {
        Some(Kind::Raw) => raw::preview(path)?,
        _ => decode::read(path)?,
    };
    let whole = (image.width(), image.height());
    let whole = match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (whole.1, whole.0),
        _ => whole,
    };
    let mut image = decode::shrink(image, edge, true)?;
    image.apply_orientation(orientation);
    let mut rgba = image.into_rgba8();
    color::to_srgb8_fast(&mut rgba, &mut icc);
    Ok((rgba, whole))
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

    #[test]
    fn a_png_of_its_own_is_shrunk_to_the_edge_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("a.png");
        image::RgbImage::new(600, 400).save(&photo).unwrap();
        let png = png(&photo, 168).unwrap();
        let size = image::load_from_memory(&png).unwrap();
        assert_eq!((size.width(), size.height()), (168, 112));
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
    fn a_raws_thumbnail_is_its_preview_turned_by_the_raws_orientation() {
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

        let (pixels, whole) = pixels(&raw, 1024).unwrap();
        assert_eq!(whole, (400, 600));
        assert_eq!(pixels, super::pixels(&jpeg, 1024).unwrap().0);
        let thumb = thumbnail(&root, &raw, 168).unwrap();
        assert_eq!(image::image_dimensions(&thumb).unwrap(), (170, 256));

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
    fn a_video_shows_the_thumbnail_another_app_made_at_any_size() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("thumbnails");
        let video = dir.path().join("clip.mp4");
        std::fs::write(&video, b"frames").unwrap();
        assert!(
            thumbnail(&root, &video, 168).is_err(),
            "none of colibri's own"
        );

        let larger = plant(&root, &video, "x-large");
        assert_eq!(thumbnail(&root, &video, 168).unwrap(), larger);
        let asked = plant(&root, &video, "large");
        assert_eq!(
            thumbnail(&root, &video, 168).unwrap(),
            asked,
            "its own size first"
        );
    }
}
