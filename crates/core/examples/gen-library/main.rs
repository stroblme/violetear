//! `gen-library`: a small photo library for tests, benches and drills.
//!
//! ```text
//! cargo run -p violetear-core --example gen-library -- [/tmp/<name> | testlibrary]
//! ```
//!
//! Invoked by `make library`. It writes 60 JPEGs over five nested folders, with EXIF from three
//! cameras over two years (GPS on some, two turned by Orientation 6, one at a camera's full size
//! for the editing drills), a few PNG, TIFF and WebP
//! scans, zero-byte RAW and video placeholders, and XMP sidecars in darktable's and digiKam's
//! forms. The same build always writes the same library.
//!
//! It wipes and rewrites its destination, so it refuses any but a folder inside `/tmp` or the
//! repository's own `testlibrary/`, and wipes only an empty folder or a library it wrote.

mod sidecar;

use anyhow::{Context, Result, bail};
use image::{Rgb, RgbImage};
use little_exif::exif_tag::ExifTag;
use little_exif::metadata::Metadata;
use little_exif::rational::uR64;
use std::fs;
use std::path::{Path, PathBuf};

/// A camera's make, model and lens, as its EXIF names them.
type Camera = (&'static str, &'static str, &'static str);

const CANON: Camera = ("Canon", "Canon EOS R6", "RF24-105mm F4 L IS USM");
const FUJI: Camera = ("FUJIFILM", "X-T4", "XF16-55mmF2.8 R LM WR");
const PIXEL: Camera = ("Google", "Pixel 8", "Pixel 8 back camera 6.9mm f/1.68");

/// One folder of photos: where, by what, how many, from when and roughly where on the map.
struct Shoot {
    folder: &'static str,
    cameras: &'static [Camera],
    count: usize,
    /// The first capture, `YYYY:MM:DD HH:MM:SS` as EXIF spells it.
    start: &'static str,
    gps: Option<(f64, f64)>,
}

const SHOOTS: [Shoot; 5] = [
    Shoot {
        folder: "2025/2025-03 Lisbon",
        cameras: &[PIXEL, FUJI],
        count: 14,
        start: "2025:03:12 09:40:00",
        gps: Some((38.7223, -9.1393)),
    },
    Shoot {
        folder: "2025/2025-08 Alps",
        cameras: &[CANON],
        count: 10,
        start: "2025:08:03 06:15:00",
        gps: Some((46.5583, 7.9958)),
    },
    Shoot {
        folder: "2025/2025-08 Alps/Panoramas",
        cameras: &[CANON],
        count: 8,
        start: "2025:08:04 19:30:00",
        gps: Some((46.5370, 7.9620)),
    },
    Shoot {
        folder: "2026/2026-01 Family",
        cameras: &[PIXEL, CANON],
        count: 14,
        start: "2026:01:01 15:00:00",
        gps: None,
    },
    Shoot {
        folder: "2026/2026-05 Coast",
        cameras: &[FUJI],
        count: 14,
        start: "2026:05:21 07:05:00",
        gps: Some((43.3623, -8.4115)),
    },
];

/// Photos turned by Orientation 6, as a camera held upright writes them: `(shoot, index)`.
const TURNED: [(usize, usize); 2] = [(1, 3), (3, 5)];
/// The photo written at a camera's size, `DSCF0401.JPG`, so the editing drills render a preview
/// that fills the screen.
const LARGE: (usize, usize) = (4, 0);
/// Zero-byte placeholders: two RAWs beside their JPEGs, as a RAW+JPEG camera writes them, and
/// two videos.
const PLACEHOLDERS: [&str; 4] = [
    "2025/2025-08 Alps/IMG_0102.CR3",
    "2025/2025-08 Alps/IMG_0106.CR3",
    "2026/2026-01 Family/PXL_20260101_150300000.mp4",
    "2026/2026-01 Family/PXL_20260101_154500000.mp4",
];
/// What marks a folder as this generator's, which it may wipe and write again.
const MARKER: &str = ".gen-library";
const WIDTH: u32 = 600;
const HEIGHT: u32 = 400;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().unwrap_or_else(|| "testlibrary".to_string()));
    if args.next().is_some() {
        bail!("usage: gen-library [/tmp/<name> | testlibrary]");
    }
    let out = allowed(&out)?;
    clear(&out)?;
    let mut rng = Rng(42);
    let mut photos = 0;
    for (s, shoot) in SHOOTS.iter().enumerate() {
        let dir = out.join(shoot.folder);
        fs::create_dir_all(&dir)?;
        let mut taken = chrono::NaiveDateTime::parse_from_str(shoot.start, "%Y:%m:%d %H:%M:%S")?;
        for i in 0..shoot.count {
            let camera = shoot.cameras[i % shoot.cameras.len()];
            // Bursts of a few seconds now and then, otherwise minutes apart.
            taken += chrono::Duration::seconds(match rng.below(4) {
                0 => 1 + rng.below(3) as i64,
                _ => 60 + rng.below(1800) as i64,
            });
            let path = dir.join(name(camera, &taken, 100 * s + i + 1));
            let size = match (s, i) == LARGE {
                true => (3000, 2000),
                false => (WIDTH, HEIGHT),
            };
            picture(&mut rng, size).save(&path)?;
            let gps = shoot
                .gps
                .filter(|_| i % 3 != 2)
                .map(|(lat, lon)| (lat + rng.unit() * 0.02, lon + rng.unit() * 0.02));
            let turned = TURNED.contains(&(s, i));
            exif(&path, camera, &taken, gps, turned, &mut rng)?;
            photos += 1;
        }
    }
    let scans = out.join("Scans");
    fs::create_dir_all(&scans)?;
    for name in [
        "postcard-1.png",
        "postcard-2.png",
        "negative-1.tif",
        "shared.webp",
    ] {
        picture(&mut rng, (WIDTH, HEIGHT)).save(scans.join(name))?;
    }
    for rel in PLACEHOLDERS {
        fs::write(out.join(rel), b"")?;
    }
    fs::write(out.join(MARKER), b"")?;
    let sidecars = sidecar::sidecars();
    for (rel, xmp) in &sidecars {
        let photo = out.join(rel);
        if !photo.exists() {
            bail!("a sidecar names {rel}, which the library does not hold");
        }
        fs::write(violetear_core::sidecar::path_for(&photo), xmp)?;
    }
    let (rel, xmp) = sidecar::LIGHTROOM;
    fs::write(out.join(rel), xmp)?;
    println!(
        "gen-library: {photos} JPEGs, 4 scans, {} placeholders and {} sidecars in {}",
        PLACEHOLDERS.len(),
        sidecars.len() + 1,
        out.display()
    );
    Ok(())
}

/// `out` resolved, if it is a folder inside `/tmp` or the repository's `testlibrary/`.
fn allowed(out: &Path) -> Result<PathBuf> {
    let name = out
        .file_name()
        .filter(|n| *n != "." && *n != "..")
        .context("the destination must name a folder")?;
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent = parent
        .canonicalize()
        .with_context(|| format!("{} does not exist", parent.display()))?;
    let resolved = parent.join(name);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    // By components, so `/tmp` itself is no folder inside `/tmp`.
    if parent.starts_with("/tmp") || resolved == repo.join("testlibrary") {
        return Ok(resolved);
    }
    bail!(
        "refusing to write {}: only a folder inside /tmp or {}/testlibrary",
        resolved.display(),
        repo.display()
    )
}

/// Wipe `out` for a fresh library, if it is empty or a library this generator wrote, so another
/// folder of the same name in `/tmp` is never lost.
fn clear(out: &Path) -> Result<()> {
    if !out.exists() {
        return Ok(());
    }
    if out.read_dir()?.next().is_some() && !out.join(MARKER).exists() {
        bail!("{} holds files this generator did not write", out.display());
    }
    fs::remove_dir_all(out).with_context(|| format!("wiping {}", out.display()))
}

/// A file name in each camera's own style, a phone's by its capture time.
fn name(camera: Camera, taken: &chrono::NaiveDateTime, number: usize) -> String {
    match camera.0 {
        "Canon" => format!("IMG_{number:04}.JPG"),
        "FUJIFILM" => format!("DSCF{number:04}.JPG"),
        _ => format!("PXL_{}000.jpg", taken.format("%Y%m%d_%H%M%S")),
    }
}

/// A gradient in a random direction with a disc and a bar over it, so thumbnails tell apart,
/// drawn alike at any size, since each draw takes the same numbers from `rng`.
fn picture(rng: &mut Rng, (width, height): (u32, u32)) -> RgbImage {
    let [from, to, disc, bar] = [(); 4].map(|_| [rng.byte(), rng.byte(), rng.byte()]);
    let (dx, dy) = (rng.unit() * 2.0 - 1.0, rng.unit() * 2.0 - 1.0);
    let scale = f64::from(width) / f64::from(WIDTH);
    let (cx, cy, r) = (
        rng.unit() * f64::from(width),
        rng.unit() * f64::from(height),
        (30.0 + rng.unit() * 120.0) * scale,
    );
    let (top, bar_height) = (
        (rng.below(HEIGHT as usize - 40) as f64 * scale) as u32,
        ((10 + rng.below(30)) as f64 * scale) as u32,
    );
    RgbImage::from_fn(width, height, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        if (fx - cx).powi(2) + (fy - cy).powi(2) < r * r {
            return Rgb(disc);
        }
        if (top..top + bar_height).contains(&y) {
            return Rgb(bar);
        }
        let t = ((fx / f64::from(width) - 0.5) * dx + (fy / f64::from(height) - 0.5) * dy + 0.5)
            .clamp(0.0, 1.0);
        Rgb([0, 1, 2].map(|c| (f64::from(from[c]) * (1.0 - t) + f64::from(to[c]) * t) as u8))
    })
}

/// Write the EXIF a camera would into the JPEG at `path`.
fn exif(
    path: &Path,
    (make, model, lens): Camera,
    taken: &chrono::NaiveDateTime,
    gps: Option<(f64, f64)>,
    turned: bool,
    rng: &mut Rng,
) -> Result<()> {
    let ratio = |n: u32, d: u32| uR64 {
        nominator: n,
        denominator: d,
    };
    let mut meta = Metadata::new();
    meta.set_tag(ExifTag::Make(make.to_string()));
    meta.set_tag(ExifTag::Model(model.to_string()));
    meta.set_tag(ExifTag::LensModel(lens.to_string()));
    // As a camera told its owner's name writes it.
    if make == FUJI.0 {
        meta.set_tag(ExifTag::Copyright("Jane Doe".to_string()));
    }
    meta.set_tag(ExifTag::DateTimeOriginal(
        taken.format("%Y:%m:%d %H:%M:%S").to_string(),
    ));
    meta.set_tag(ExifTag::Orientation(vec![if turned { 6 } else { 1 }]));
    meta.set_tag(ExifTag::ISO(vec![[100, 200, 400, 800, 3200][rng.below(5)]]));
    meta.set_tag(ExifTag::ExposureTime(vec![ratio(
        1,
        [30, 125, 250, 1000][rng.below(4)],
    )]));
    meta.set_tag(ExifTag::FNumber(vec![ratio(
        [28, 40, 56, 80][rng.below(4)],
        10,
    )]));
    meta.set_tag(ExifTag::FocalLength(vec![ratio(
        [7, 24, 35, 50, 105][rng.below(5)],
        1,
    )]));
    if let Some((lat, lon)) = gps {
        // Degrees, minutes and seconds, each a rational, the sign in the reference letter.
        let dms = |v: f64| {
            let v = v.abs();
            let (d, m) = (v.trunc(), (v.fract() * 60.0).trunc());
            let s = (v * 3600.0 - d * 3600.0 - m * 60.0) * 100.0;
            vec![ratio(d as u32, 1), ratio(m as u32, 1), ratio(s as u32, 100)]
        };
        let refs = (
            if lat < 0.0 { "S" } else { "N" },
            if lon < 0.0 { "W" } else { "E" },
        );
        meta.set_tag(ExifTag::GPSLatitudeRef(refs.0.to_string()));
        meta.set_tag(ExifTag::GPSLatitude(dms(lat)));
        meta.set_tag(ExifTag::GPSLongitudeRef(refs.1.to_string()));
        meta.set_tag(ExifTag::GPSLongitude(dms(lon)));
    }
    meta.write_to_file(path)
        .with_context(|| format!("writing EXIF into {}", path.display()))
}

/// Deterministic splitmix64, as accent's `gen-vault` has it.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_in_tmp_or_the_repos_testlibrary_is_written() {
        assert!(allowed(Path::new("/tmp/violetear-library")).is_ok());
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(allowed(&repo.join("testlibrary")).is_ok());
        for refused in ["/tmp", "/tmp/..", "/tmp/../home", ".", "/", "crates"] {
            assert!(allowed(Path::new(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn only_an_empty_folder_or_a_generated_library_is_wiped() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("photos.jpg");
        fs::write(&theirs, b"").unwrap();
        assert!(clear(dir.path()).is_err());
        assert!(theirs.exists());
        fs::write(dir.path().join(MARKER), b"").unwrap();
        clear(dir.path()).unwrap();
        assert!(!dir.path().exists());
    }
}
