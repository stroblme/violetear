//! What the tests of violetear-api, violetear-dav and violetear-cli share, and the drills a RAW,
//! behind the `test-support` feature their dev-dependencies and the drills' build turn on, so a
//! shipped build leaves it out.

use std::io::Write;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::Event;

/// The generated library in `library`, which has to be inside `/tmp`, a copy of the one `make
/// test` names in `$VIOLETEAR_TEST_LIBRARY`. Without one it says on stderr that the calling test
/// skips and answers `false`, since a plain `cargo test` running the generator in a debug build
/// took 43.5 s for violetear-cli's tests after a core change.
pub fn generate(library: &Path) -> bool {
    let Some(made) = std::env::var_os("VIOLETEAR_TEST_LIBRARY") else {
        // In one write past the harness's capture, which shows a passing test's output nowhere.
        let test = std::thread::current().name().map(str::to_string);
        let said = format!(
            "{} skipped: it needs the generated library, which `make test` gives it\n",
            test.unwrap_or_default()
        );
        let _ = std::io::stderr().write_all(said.as_bytes());
        return false;
    };
    let made = std::process::Command::new("cp")
        .arg("-r")
        .arg(made)
        .arg(library)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    true
}

/// The next event `wanted` takes, within a minute, as a loaded machine may need more than ten seconds.
pub fn wait(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(60);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if wanted(&event) => return event,
            Ok(_) => {}
            Err(e) => panic!("no such event: {e}"),
        }
    }
    panic!("no such event in a minute")
}

/// Lay down files below `library` whose names are no UTF-8, three of them photos a walk leaves out,
/// two in a folder of such a name.
pub fn unnamed(library: &Path) {
    use std::os::unix::ffi::OsStrExt as _;
    let named = |name: &[u8]| library.join(std::ffi::OsStr::from_bytes(name));
    for folder in [&b"Scans"[..], b"Caf\xe9/deep", b".tr\xe9sor"] {
        std::fs::create_dir_all(named(folder)).unwrap();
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
        std::fs::write(named(file), "").unwrap();
    }
}

/// Lay the stand-in for content search's model down in `dir`, about 2 KB that
/// `build-aux/content-standin.py` makes. A photo's vector follows its mean colour and lies close to
/// that of "red", "green" or "blue", and at a right angle to any other word's.
pub fn content_model(dir: &Path) {
    for (name, bytes) in [
        (
            "image.onnx",
            &include_bytes!("../tests/fixtures/content/image.onnx")[..],
        ),
        (
            "text.onnx",
            include_bytes!("../tests/fixtures/content/text.onnx"),
        ),
        (
            "tokenizer.json",
            include_bytes!("../tests/fixtures/content/tokenizer.json"),
        ),
    ] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

/// `pixels` as a camera's JPEG, whose EXIF says an a7C II took it at 06:43:56 on 2025-08-03 in the
/// `fraction` of that second, with a thumbnail as a camera writes one.
pub fn camera_jpeg(pixels: &image::RgbImage, fraction: &str) -> Vec<u8> {
    use ::exif::{Field, In, Tag, Value, experimental::Writer};
    let encode = |pixels: &image::RgbImage, exif: Option<Vec<u8>>| {
        let mut out = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        if let Some(exif) = exif {
            image::ImageEncoder::set_exif_metadata(&mut encoder, exif).unwrap();
        }
        pixels.write_with_encoder(encoder).unwrap();
        out
    };
    let thumbnail = encode(&image::imageops::thumbnail(pixels, 160, 120), None);
    let fields = [
        (Tag::Model, "ILCE-7CM2"),
        (Tag::DateTimeOriginal, "2025:08:03 06:43:56"),
        (Tag::SubSecTimeOriginal, fraction),
    ]
    .map(|(tag, text)| Field {
        tag,
        ifd_num: In::PRIMARY,
        value: Value::Ascii(vec![text.into()]),
    });
    let mut writer = Writer::new();
    fields.iter().for_each(|field| writer.push_field(field));
    writer.set_jpeg(&thumbnail, In::THUMBNAIL);
    let mut tiff = std::io::Cursor::new(Vec::new());
    writer.write(&mut tiff, false).unwrap();
    encode(pixels, Some(tiff.into_inner()))
}

/// Display P3 as moxcms encodes it, a colour space of a photo's own that a save keeps.
pub fn display_p3() -> Vec<u8> {
    moxcms::ColorProfile::new_display_p3().encode().unwrap()
}

/// `pixels` as a JPEG tagged with `icc` where one is given.
pub fn jpeg_in(pixels: &image::RgbImage, icc: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    if let Some(icc) = icc {
        image::ImageEncoder::set_icc_profile(&mut encoder, icc.to_vec()).unwrap();
    }
    pixels.write_with_encoder(encoder).unwrap();
    out
}

/// `jpeg` with `pictures` after its end, each with its MP type, as a camera files its previews
/// beside a photo (CIPA DC-007): an index in an APP2 behind the EXIF, which says where each lies
/// from its own TIFF header on.
pub fn mpf(jpeg: &[u8], pictures: &[(u32, &[u8])]) -> Vec<u8> {
    let segment = |at: usize| usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]])) + 2;
    let mut at = 2;
    while matches!(jpeg[at + 1], 0xE0 | 0xE1) {
        at += segment(at);
    }
    let count = pictures.len() as u32 + 1;
    let head = 50 + 16 * count;
    let whole = jpeg.len() as u32 + 8 + head;
    let field = |tag: u16, kind: u16, n: u32, value: [u8; 4]| {
        [
            &tag.to_be_bytes()[..],
            &kind.to_be_bytes(),
            &n.to_be_bytes(),
            &value,
        ]
        .concat()
    };
    let mut index = [&b"MM\0*\0\0\0\x08\0\x03"[..]].concat();
    index.extend(field(0xB000, 7, 4, *b"0100"));
    index.extend(field(0xB001, 4, 1, count.to_be_bytes()));
    index.extend(field(0xB002, 7, 16 * count, 50u32.to_be_bytes()));
    index.extend([0; 4]);
    // The photo itself, flagged as the one that stands for them all.
    let mut entry = |kind: u32, len: u32, offset: u32| {
        index.extend([kind, len, offset, 0].map(u32::to_be_bytes).concat());
    };
    entry(0x2003_0000, whole, 0);
    let mut offset = whole - (at as u32 + 8);
    for (kind, picture) in pictures {
        entry(*kind, picture.len() as u32, offset);
        offset += picture.len() as u32;
    }
    let len = (index.len() as u16 + 6).to_be_bytes();
    let mut out = [
        &jpeg[..at],
        &[0xFF, 0xE2],
        &len,
        b"MPF\0",
        &index,
        &jpeg[at..],
    ]
    .concat();
    for (_, picture) in pictures {
        out.extend_from_slice(picture);
    }
    out
}

/// A minimal DNG of `preview`, a baseline JPEG, which it holds as its preview the way Adobe's
/// converter writes one, in a sub-directory beside its raw, with `orientation` and the generator's
/// Canon EOS R6 at `taken` (`YYYY:MM:DD HH:MM:SS`) as its EXIF. A real RAW is tens of megabytes,
/// too large to commit or generate.
///
/// The raw is the preview's own colours as an RGGB sensor of the preview's size would record them,
/// 14 bits over a black level of 512, under a light whose white balance [`DNG_NEUTRAL`] gives and
/// through sRGB's primaries as its colour matrix, so it develops into the preview's colours.
pub fn dng(preview: &[u8], orientation: u16, taken: &str) -> Vec<u8> {
    dng_of(Sensor::Rggb, preview, orientation, taken)
}

/// What the raw of a [`dng_of`] holds of a pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sensor {
    /// One of the three colours, by an RGGB mosaic.
    Rggb,
    /// All three, as a phone's ProRAW and Lightroom's denoised DNGs do, green and blue over a
    /// black level of their own and green by its square root, with the opcode that squares it, as
    /// a lossy DNG holds its colours on a curve.
    Linear,
    /// Its luminance, by a sensor without a mosaic, whose file names no colours.
    Mono,
}

/// [`dng`]'s DNG with the raw of `sensor`.
pub fn dng_of(sensor: Sensor, preview: &[u8], orientation: u16, taken: &str) -> Vec<u8> {
    dng_showing(sensor, preview, preview, orientation, taken)
}

/// [`dng_of`]'s DNG with the raw of the JPEG `photo` and another, `preview`, as its picture.
pub fn dng_showing(
    sensor: Sensor,
    photo: &[u8],
    preview: &[u8],
    orientation: u16,
    taken: &str,
) -> Vec<u8> {
    let read = |jpeg| image::load_from_memory(jpeg).expect("a JPEG").into_rgb8();
    let (rgb, own) = (read(photo), read(preview).dimensions());
    let (width, height) = rgb.dimensions();
    let mut out = b"II*\0\0\0\0\0".to_vec();
    let raw = out.len() as u32;
    let encode = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let black: &[u16] = match sensor {
        Sensor::Linear => &[512, 600, 700],
        _ => &[512],
    };
    for (x, y, px) in rgb.enumerate_pixels() {
        let light = px.0.map(encode);
        let seen = [0, 1, 2].map(|c| light[c] * DNG_NEUTRAL[c]);
        let samples = match sensor {
            // Red on even rows and columns, blue on odd ones, green between.
            Sensor::Rggb => &seen[(y as usize & 1) + (x as usize & 1)..][..1],
            Sensor::Linear => &[seen[0], seen[1].sqrt(), seen[2]],
            Sensor::Mono => &[0.2126 * light[0] + 0.7152 * light[1] + 0.0722 * light[2]][..],
        };
        for (seen, &black) in samples.iter().zip(black) {
            let level = f32::from(black) + seen * f32::from(DNG_WHITE - black);
            out.extend((level.round() as u16).to_le_bytes());
        }
    }
    let bytes = out.len() as u32 - raw;
    let jpeg = out.len() as u32;
    out.extend_from_slice(preview);
    let exif = ifd(
        &mut out,
        vec![
            rational(0x829A, 1, 250),
            rational(0x829D, 40, 10),
            short(0x8827, &[400]),
            ascii(0x9003, taken),
            rational(0x920A, 105, 1),
            ascii(0xA434, "RF24-105mm F4 L IS USM"),
        ],
    );
    let shown = ifd(
        &mut out,
        vec![
            long(0x00FE, 1),
            long(0x0100, own.0),
            long(0x0101, own.1),
            short(0x0102, &[8, 8, 8]),
            // JPEG in YCbCr.
            short(0x0103, &[7]),
            short(0x0106, &[6]),
            long(0x0111, jpeg),
            short(0x0115, &[3]),
            long(0x0116, own.1),
            long(0x0117, preview.len() as u32),
        ],
    );
    // XYZ to linear sRGB under D65, IEC 61966-2-1's, as the camera's colour matrix.
    let xyz_to_srgb = [32406, -15372, -4986, -9689, 18758, 415, 557, -2040, 10570];
    let planes = black.len();
    // A colour filter array, or every colour of a pixel, linear.
    let photometric = if sensor == Sensor::Rggb { 32803 } else { 34892 };
    let mut tags = vec![
        long(0x00FE, 0),
        long(0x0100, width),
        long(0x0101, height),
        short(0x0102, &[16, 16, 16][..planes]),
        short(0x0103, &[1]),
        short(0x0106, &[photometric]),
        ascii(0x010F, "Canon"),
        ascii(0x0110, "Canon EOS R6"),
        long(0x0111, raw),
        short(0x0112, &[orientation]),
        short(0x0115, &[planes as u16]),
        long(0x0116, height),
        long(0x0117, bytes),
        long(0x014A, shown),
        long(0x8769, exif),
        short(0x828D, &[2, 2]),
        (0x828E, 1, 4, vec![0, 1, 1, 2]),
        // DNGVersion 1.4.
        (0xC612, 1, 4, vec![1, 4, 0, 0]),
        short(0xC61A, black),
        short(0xC61D, &[DNG_WHITE; 3][..planes]),
        srationals(0xC621, &xyz_to_srgb, 10000),
        rationals(
            0xC628,
            &DNG_NEUTRAL.map(|v| (v * 10000.0).round() as u32),
            10000,
        ),
        // D65, which the colour matrix is for.
        short(0xC65A, &[21]),
    ];
    if sensor == Sensor::Linear {
        // One MapPolynomial, its header, the area and the plane it maps and x² from x⁰ up.
        let area = [0, 0, height, width, 1, 1, 1, 1, 2];
        let words = [1, 8, 0x0103_0000, 0, 60].into_iter().chain(area);
        let mut list: Vec<u8> = words.flat_map(u32::to_be_bytes).collect();
        list.extend([0.0f64, 0.0, 1.0].iter().flat_map(|k| k.to_be_bytes()));
        tags.push((0xC741, 7, list.len() as u32, list));
    }
    if sensor == Sensor::Mono {
        tags.retain(|(tag, ..)| ![0xC621, 0xC628, 0xC65A].contains(tag));
    }
    let main = ifd(&mut out, tags);
    out[4..8].copy_from_slice(&main.to_le_bytes());
    out
}

/// [`dng`]'s DNG without its preview, whose directory goes by a tag that names none, as rawler
/// reads no preview of an ORF.
pub fn bare_dng(preview: &[u8], orientation: u16, taken: &str) -> Vec<u8> {
    let mut dng = dng(preview, orientation, taken);
    let sub = [0x4A, 0x01, 4, 0, 1, 0, 0, 0];
    let at = dng.windows(sub.len()).rposition(|w| w == sub);
    dng[at.expect("the preview's directory")] += 1;
    dng
}

/// The white balance [`dng`]'s light asks for, the share of red, green and blue each photosite
/// records of a grey, as its DNG's `AsShotNeutral`.
pub const DNG_NEUTRAL: [f32; 3] = [0.5, 1.0, 0.7];

/// The white level of [`dng`]'s raw, 14 bits.
const DNG_WHITE: u16 = 16383;

/// A CR3 of a Canon EOS R6 taken 25 hundredths of a second past `taken` (`YYYY:MM:DD HH:MM:SS`)
/// with no picture in it, whose movie box is longer than the first read of a photo over WebDAV, as an EOS R8's is for its
/// thumbnail, and whose place is of two numbers each way, as Canon writes one.
pub fn cr3(taken: &str) -> Vec<u8> {
    let boxed = crate::raw::boxed;
    let tiff = |kind, fields| {
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        ifd(&mut out, fields);
        boxed(kind, &[&out])
    };
    // The maker note's camera settings, whose fourth says it is a RAW of full quality.
    let mut settings = [0; 23];
    settings[3] = 4;
    let canon = [
        &b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48"[..],
        &boxed(b"CNCV", &[&[b' '; 30]]),
        &boxed(b"CCTP", &[&[0; 12]]),
        &boxed(b"CTBO", &[]),
        &tiff(
            b"CMT1",
            vec![
                short(0x0100, &[5472]),
                short(0x0101, &[3648]),
                ascii(0x010F, "Canon"),
                ascii(0x0110, "Canon EOS R6"),
                short(0x0112, &[6]),
            ],
        ),
        &tiff(
            b"CMT2",
            vec![
                rational(0x829A, 1, 250),
                rational(0x829D, 40, 10),
                short(0x8827, &[400]),
                ascii(0x9003, taken),
                rational(0x920A, 105, 1),
                ascii(0x9291, "25"),
                ascii(0xA434, "RF24-105mm F4 L IS USM"),
            ],
        ),
        &tiff(b"CMT3", vec![short(0x0001, &settings)]),
        &tiff(
            b"CMT4",
            vec![
                ascii(0x0001, "N"),
                rationals(0x0002, &[46, 30], 1),
                ascii(0x0003, "E"),
                rationals(0x0004, &[8, 15], 1),
            ],
        ),
        &boxed(b"THMB", &[&[0; 80 << 10]]),
    ];
    let movie = [&boxed(b"uuid", &canon)[..], &boxed(b"mvhd", &[&[0; 20]])];
    [
        boxed(b"ftyp", &[b"crx \0\0\0\x01crx isom"]),
        boxed(b"moov", &movie),
        boxed(b"mdat", &[]),
    ]
    .concat()
}

/// An ORF of an Olympus E-M1 taken at `taken` (`YYYY:MM:DD HH:MM:SS`) with no picture in it, whose
/// maker note holds a preview and so is longer than the first read of a photo over WebDAV, and
/// whose photosites start past that read.
pub fn orf(taken: &str) -> Vec<u8> {
    let mut maker = b"OLYMPUS\0II\x03\0".to_vec();
    let preview = vec![0xA5; 80 << 10];
    // Beside the gains of red and blue, without which rawler reads no size.
    let gain = |tag| short(tag, &[256]);
    let preview = (0x0100, 7, preview.len() as u32, preview);
    ifd(&mut maker, vec![preview, gain(0x1017), gain(0x1018)]);
    let camera = |out: &mut Vec<u8>, exif: usize| {
        let fields = vec![
            // Its photosites with the border a development crops.
            long(0x0100, 4640),
            long(0x0101, 3472),
            ascii(0x010F, "OLYMPUS IMAGING CORP."),
            ascii(0x0110, "E-M1"),
            long(0x0111, 70 << 10),
            short(0x0112, &[6]),
            long(0x0117, 8 << 10),
            long(0x8769, exif as u32),
        ];
        ifd(out, fields)
    };
    let mut out = b"IIRO\x08\0\0\0".to_vec();
    camera(&mut out, 0);
    let exif = out.len();
    out.truncate(8);
    camera(&mut out, exif);
    ifd(
        &mut out,
        vec![
            rational(0x829A, 1, 250),
            ascii(0x9003, taken),
            (0x927C, 7, maker.len() as u32, maker),
        ],
    );
    out
}

/// The EXIF, a TIFF structure, of a camera by `make` that took its photo at `taken` (`YYYY:MM:DD
/// HH:MM:SS`) and says to turn it a quarter clockwise.
pub fn camera(make: &str, taken: &str) -> Vec<u8> {
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    let said = |exif| vec![ascii(0x010F, make), short(0x0112, &[6]), long(0x8769, exif)];
    ifd(&mut out, said(0));
    let exif = out.len() as u32;
    out.truncate(8);
    ifd(&mut out, said(exif));
    ifd(&mut out, vec![ascii(0x9003, taken)]);
    out
}

/// `bytes` with the byte `at` behind the start of each `found` in it set to `to`, one at least.
#[cfg(test)]
pub(crate) fn replaced(bytes: &[u8], found: &[u8], at: usize, to: u8) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let starts = (0..bytes.len()).filter(|&start| bytes[start..].starts_with(found));
    assert!(starts.map(|start| out[start + at] = to).count() > 0);
    out
}

/// Have `read` read `whole` cut short at a few places and scribbled over at more, which it has to
/// come back from.
#[cfg(test)]
pub(crate) fn damaged(whole: &[u8], mut read: impl FnMut(&[u8])) {
    (0..16).for_each(|n| read(&whole[..whole.len() * n / 16]));
    let mut next = 1u32;
    for _ in 0..200 {
        let mut bytes = whole.to_vec();
        for _ in 0..4 {
            // A linear congruential generator, so each run scribbles alike.
            next = next.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = (next >> 8) as usize % bytes.len();
            bytes[at] = next as u8;
        }
        read(&bytes);
    }
}

/// A HEIF, or an AVIF where `brand` says so, without a picture in it, whose primary item is
/// 4032 × 3024 and shown as the two boxes of `shown` say in turn, beside a thumbnail that is not.
pub fn heif(brand: &[u8; 4], shown: [&[u8]; 2]) -> Vec<u8> {
    let boxed = crate::raw::boxed;
    let size = |w: u32, h: u32| boxed(b"ispe", &[&[0; 4], &w.to_be_bytes(), &h.to_be_bytes()]);
    let properties = [&size(320, 240), shown[1], shown[0], &size(4032, 3024)];
    let properties = boxed(b"ipco", &properties);
    // The items by their number, each with how many properties it has and which, a must marked.
    let of = boxed(
        b"ipma",
        &[&[0; 4], &[0, 0, 0, 2, 0, 1, 1, 1, 0, 7, 3, 4, 0x83, 0x82]],
    );
    let meta = [
        &[0; 4][..],
        &boxed(b"hdlr", &[&[0; 8], b"pict", &[0; 13]]),
        &boxed(b"pitm", &[&[0, 0, 0, 0, 0, 7]]),
        &boxed(b"iprp", &[&properties, &of]),
    ];
    [
        boxed(b"ftyp", &[brand, &[0; 4], b"mif1", brand]),
        boxed(b"meta", &meta),
        boxed(b"mdat", &[&[0; 80 << 10]]),
    ]
    .concat()
}

/// A video as a phone writes one, its movie box after a megabyte of media, filmed at `created` as
/// a movie box counts it, in seconds since 1904 in UTC, 1920 × 1080 on its side, with `said` as
/// the boxes that say the rest.
pub fn mp4(created: u32, said: &[Vec<u8>]) -> Vec<u8> {
    let boxed = crate::raw::boxed;
    // A track's box, which ends in its matrix and its size, the first of them a sound's.
    let track = |matrix: [i32; 9], size: [u32; 2]| {
        let matrix = matrix.map(i32::to_be_bytes).concat();
        let size = size.map(|v| (v << 16).to_be_bytes()).concat();
        let head = boxed(b"tkhd", &[&[0; 40], &matrix, &size]);
        boxed(b"trak", &[&head, &boxed(b"mdia", &[&[0; 40]])])
    };
    let one = 1 << 16;
    let tracks = [
        track([one, 0, 0, 0, one, 0, 0, 0, 1 << 30], [0, 0]),
        track(
            [0, one, 0, -one, 0, 0, 1080 << 16, 0, 1 << 30],
            [1920, 1080],
        ),
    ];
    let head = boxed(b"mvhd", &[&[0; 4], &created.to_be_bytes(), &[0; 92]]);
    let movie = [&head[..], &tracks.concat(), &said.concat()];
    [
        boxed(b"ftyp", &[b"isom\0\0\x02\0isommp42"]),
        boxed(b"mdat", &[&vec![0xA5; 1 << 20]]),
        boxed(b"moov", &movie),
    ]
    .concat()
}

/// A Matroska made at `date`, in nanoseconds since 2001 in UTC, as `mkvmerge` lays one out, its
/// segment of no length as a live stream's is, with an index of its elements and some room before
/// its `Info` and a cluster of media behind.
pub fn mkv(date: i64) -> Vec<u8> {
    let element = |name: &[u8], body: &[u8]| {
        // The length in two bytes, 14 bits of it.
        let len = (body.len() as u16 | 0x4000).to_be_bytes();
        [name, &len, body].concat()
    };
    let info = [
        // The scale of its times, a microsecond.
        element(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]),
        element(&[0x44, 0x61], &date.to_be_bytes()),
    ];
    [
        element(&[0x1A, 0x45, 0xDF, 0xA3], &[0x42, 0x82, 0x81, b'w']),
        vec![0x18, 0x53, 0x80, 0x67, 0xFF],
        element(&[0x11, 0x4D, 0x9B, 0x74], &[0; 40]),
        element(&[0xEC], &[0; 4000]),
        element(&[0x15, 0x49, 0xA9, 0x66], &info.concat()),
        element(&[0x1F, 0x43, 0xB6, 0x75], &[0xE7, 0x81, 0]),
    ]
    .concat()
}

/// An AVI whose `IDIT` chunk among its heads holds `date`, a list of media behind them.
pub fn avi(date: &str) -> Vec<u8> {
    let chunk = |name: &[u8], body: &[&[u8]]| {
        let body = body.concat();
        let len = (body.len() as u32).to_le_bytes();
        let padding = vec![0; body.len() % 2];
        [name, &len, &body, &padding].concat()
    };
    let streams = chunk(b"LIST", &[b"strl", &chunk(b"strh", &[&[0; 55]])]);
    let date = chunk(b"IDIT", &[date.as_bytes()]);
    let heads = [b"hdrl", &chunk(b"avih", &[&[0; 56]])[..], &streams, &date];
    let media = chunk(b"LIST", &[b"movi", &[0; 64]]);
    chunk(b"RIFF", &[b"AVI ", &chunk(b"LIST", &heads), &media])
}

/// A TIFF field: its tag, type and count, and its value's bytes, little-endian.
type Field = (u16, u16, u32, Vec<u8>);

fn short(tag: u16, values: &[u16]) -> Field {
    let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    (tag, 3, values.len() as u32, bytes)
}

fn long(tag: u16, value: u32) -> Field {
    (tag, 4, 1, value.to_le_bytes().to_vec())
}

fn rational(tag: u16, n: u32, d: u32) -> Field {
    (tag, 5, 1, [n.to_le_bytes(), d.to_le_bytes()].concat())
}

fn rationals(tag: u16, values: &[u32], d: u32) -> Field {
    let bytes = (values.iter())
        .flat_map(|n| [n.to_le_bytes(), d.to_le_bytes()].concat())
        .collect();
    (tag, 5, values.len() as u32, bytes)
}

fn srationals(tag: u16, values: &[i32], d: i32) -> Field {
    let bytes = (values.iter())
        .flat_map(|n| [n.to_le_bytes(), d.to_le_bytes()].concat())
        .collect();
    (tag, 10, values.len() as u32, bytes)
}

fn ascii(tag: u16, text: &str) -> Field {
    let bytes = [text.as_bytes(), b"\0"].concat();
    (tag, 2, bytes.len() as u32, bytes)
}

/// Append a directory of `fields`, sorted by tag as TIFF wants them, at a word boundary, with each
/// value longer than four bytes after it, answering where it starts.
fn ifd(out: &mut Vec<u8>, mut fields: Vec<Field>) -> u32 {
    out.resize(out.len().next_multiple_of(2), 0);
    fields.sort_by_key(|f| f.0);
    let start = out.len();
    let mut at = start + 2 + 12 * fields.len() + 4;
    let mut values = Vec::new();
    out.extend((fields.len() as u16).to_le_bytes());
    for (tag, ty, count, mut bytes) in fields {
        out.extend(tag.to_le_bytes());
        out.extend(ty.to_le_bytes());
        out.extend(count.to_le_bytes());
        if bytes.len() <= 4 {
            bytes.resize(4, 0);
            out.extend(bytes);
        } else {
            out.extend((at as u32).to_le_bytes());
            bytes.resize(bytes.len().next_multiple_of(2), 0);
            at += bytes.len();
            values.extend(bytes);
        }
    }
    out.extend(0u32.to_le_bytes());
    out.extend(values);
    start as u32
}
