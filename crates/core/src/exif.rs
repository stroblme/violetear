//! A photo's embedded EXIF: capture time, camera, lens, exposure, GPS and orientation.
//!
//! `kamadak-exif` reads it from JPEG, TIFF and the TIFF-based raws, PNG, WebP and HEIF, from a
//! JPEG XL once `jxl` found it, and `rawler` from a RAW it cannot read, as a CR3, a RAF, an ORF or
//! an RW2. A video says the same of itself in its boxes (`video`). A file none of them reads, a
//! placeholder among them, has no EXIF, which is no error.

mod dimensions;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use ::exif::{Context, In, Reader, Tag, Value};
use chrono::{FixedOffset, NaiveDateTime};

use crate::photo::{Exif, Kind};
use crate::{Error, Result, jxl, raw, video};

/// How much of a TIFF a save reads first of its fields, since the crate reads a whole TIFF into
/// memory.
const TIFF_HEAD: u64 = 1 << 20;

/// The longest value read of a TIFF, well past a camera's or a lens's name.
const LONGEST: usize = 4 << 10;

/// The EXIF `path` embeds, the default for a file with none, with the size its header declares
/// wherever the EXIF does not say, and a RAW's as it develops.
///
/// Only a file that cannot be opened is an error.
pub fn read(path: &Path) -> Result<Exif> {
    let file = File::open(path).map_err(|e| Error::io(path.display(), e))?;
    let mut file = BufReader::new(file);
    if Kind::of(path) == Some(Kind::Video) {
        return Ok(video::read(&mut file));
    }
    let raw = Kind::of(path) == Some(Kind::Raw);
    let parsed = parse(&mut file);
    let own = parsed.is_ok();
    let mut out = match parsed {
        Ok(exif) => fill(&exif),
        Err(e) if raw => raw::exif(path).unwrap_or_else(|raw| {
            tracing::debug!(
                "{}: no EXIF read: {e}, nor by rawler: {raw}",
                path.display()
            );
            Exif::default()
        }),
        Err(e) => {
            tracing::debug!("{}: no EXIF read: {e}", path.display());
            Exif::default()
        }
    };
    size(&mut out, &mut file);
    // A DNG's header and a CR2's say it themselves, and rawler has said it with the EXIF it read.
    let says = |ext: &OsStr| (["dng", "cr2"].iter()).any(|e| ext.eq_ignore_ascii_case(e));
    if raw
        && own
        && !(out.width > 0 && path.extension().is_some_and(says))
        && let Some(size) = raw::developed_size(path)
    {
        (out.width, out.height) = size;
    }
    Ok(out)
}

/// What `head`, the first bytes of a photo, embeds as [`read`] reads it from the whole file, and
/// whether the head may have ended inside its metadata, so that more of the file may read more,
/// as a library over WebDAV reads a photo from a ranged request.
///
/// A TIFF's directories lie anywhere in it, so its head always counts as cut short, and
/// [`read_tiff`] reads the rest.
pub fn read_head(head: &[u8]) -> (Exif, bool) {
    let tiff = matches!(head.get(..4), Some(b"II*\0" | b"MM\0*"));
    let (mut out, cut) = match parse(&mut Cursor::new(head)) {
        Ok(exif) => (fill(&exif), tiff),
        // The crate says a container ended without EXIF as `NotFound`, and one it does not
        // parse, as a GIF, by that message, while one cut short, as a head is, or broken fails
        // with any other error.
        Err(e) => raw::head(head).unwrap_or_else(|| {
            use ::exif::Error::{InvalidFormat, NotFound};
            // A JPEG XL's may follow its picture.
            let whole = matches!(e, NotFound(_) | InvalidFormat("Unknown image format"))
                && !jxl::boxed(head);
            (Exif::default(), !whole && !shows_none(head))
        }),
    };
    size(&mut out, &mut Cursor::new(head));
    (out, cut)
}

/// The size the HEIF, the AVIF or the JPEG XL in `file` declares, upright as it turns itself,
/// `None` for any other file.
pub(crate) fn turned(file: &mut (impl Read + Seek)) -> Option<(u32, u32)> {
    dimensions::heif(file).or_else(|| jxl::size(file))
}

/// Give `exif` the size the header of `file` declares wherever it says none itself, and a HEIF's,
/// an AVIF's and a JPEG XL's always, which the file turns upright and not its EXIF (ISO/IEC
/// 23008-12 and 18181-2).
fn size(exif: &mut Exif, file: &mut (impl Read + Seek)) {
    if let Some((width, height)) = turned(file) {
        (exif.width, exif.height, exif.orientation) = (width, height, 1);
    } else if exif.width == 0 || exif.height == 0 {
        (exif.width, exif.height) = dimensions::read(file).unwrap_or_default();
    }
}

/// Whether a photo's EXIF holds a thumbnail, as a camera writes one and a save of violetear's
/// drops.
pub(crate) fn thumbnail(file: impl Read + Seek) -> bool {
    let exif = parse(&mut BufReader::new(file));
    exif.is_ok_and(|exif| exif.fields().any(|f| f.ifd_num == In::THUMBNAIL))
}

/// How many metres away raw EXIF, a TIFF structure, says its photo's subject was, `None` where it
/// says nothing or 0, which stands for a distance not known. Infinity is the largest number there
/// is.
pub(crate) fn subject_distance(tiff: Vec<u8>) -> Option<f32> {
    let exif = in_part(reader().read_raw(tiff)).ok()?;
    let metres = *reals(&exif, Tag::SubjectDistance)?.first()? as f32;
    (metres > 0.0).then_some(metres)
}

/// The maker raw EXIF, a TIFF structure, names, empty where it names none.
#[cfg(feature = "hevc")]
pub(crate) fn make(tiff: Vec<u8>) -> String {
    let exif = in_part(reader().read_raw(tiff));
    (exif.ok().and_then(|exif| text(&exif, Tag::Make))).unwrap_or_default()
}

/// Whether raw EXIF, a TIFF structure, says its photo is in Adobe RGB, which has no `ColorSpace`
/// of its own and goes by the `R03` of DCF's option files in `InteroperabilityIndex`. One beside a
/// `ColorSpace` of sRGB is what a program that converted the photo left behind. Uncalibrated
/// without an index names no space, so it stays sRGB, as in darktable (`dt_exif_get_color_space`).
pub(crate) fn in_adobe_rgb(tiff: Vec<u8>) -> bool {
    in_part(reader().read_raw(tiff)).is_ok_and(|exif| {
        text(&exif, Tag::InteroperabilityIndex).as_deref() == Some("R03")
            && value(&exif, Tag::ColorSpace).and_then(|v| v.get_uint(0)) != Some(1)
    })
}

/// Whether `head` reaches the image data of a JPEG, a PNG or a WebP without an EXIF to read, which
/// stands before it: a JPEG's scan, a PNG's first `IDAT`, and a WebP's first chunk where that is
/// the image itself or its flags name no EXIF.
///
/// The PNG extension of 2017 let `eXIf` follow the image data as well, and one that does is
/// missed here, as the PNG standard has since put it before.
fn shows_none(head: &[u8]) -> bool {
    let u32_at = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    let reaches = || match head {
        [0xFF, 0xD8, ..] => {
            let mut at = 2;
            loop {
                match *head.get(at..at + 4)? {
                    [0xFF, 0xDA, ..] => return Some(true),
                    [0xFF, _, hi, lo] => at += 2 + usize::from(u16::from_be_bytes([hi, lo])),
                    _ => return Some(false),
                }
            }
        }
        [0x89, b'P', b'N', b'G', ..] => {
            let mut at = 8;
            while head.get(at + 4..at + 8)? != b"IDAT" {
                // Its length, its name and its checksum around its data.
                at = at.checked_add(12 + u32_at(at)? as usize)?;
            }
            Some(true)
        }
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            chunk @ ..,
        ] => Some(match chunk.get(..9)? {
            [b'V', b'P', b'8', b'X', _, _, _, _, flags] => flags & 0x08 == 0,
            chunk => matches!(&chunk[..4], b"VP8 " | b"VP8L"),
        }),
        _ => None,
    };
    reaches().unwrap_or(false)
}

/// What the TIFF `file` embeds as [`read`] reads it from the whole file, reading no more of it
/// than its directories and their short values wherever they lie, as over a network. `None` for a
/// file that is no TIFF or whose first directory does not read.
pub fn read_tiff(file: &mut (impl Read + Seek)) -> Option<Exif> {
    let mut out = fill(&parse_tiff(file)?);
    size(&mut out, file);
    Some(out)
}

/// The directories [`fill`] reads of the TIFF `file`, its first, the Exif's and the GPS's, as a
/// small TIFF of their own. A value longer than [`LONGEST`], as a maker note or the offsets of the
/// image's strips, stays behind, and so does one that does not read.
fn directories(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut read = |at: usize, len: usize| {
        let mut bytes = vec![0; len];
        file.seek(SeekFrom::Start(at as u64)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    let mut tiff = Tiff::new(read(0, 8)?)?;
    let first = tiff.take_in(4, &mut read)?;
    for at in first.step_by(12) {
        if matches!(tiff.u16_at(at), Some(0x8769 | 0x8825))
            && tiff.take_in(at + 8, &mut read).is_none()
        {
            tiff.bytes[at..at + 12].fill(0);
        }
    }
    Some(tiff.bytes)
}

/// The EXIF in `file`, a TIFF's from its [`directories`] alone.
fn parse(file: &mut (impl BufRead + Seek)) -> Result<::exif::Exif, ::exif::Error> {
    if let Some(exif) = parse_tiff(file) {
        return Ok(exif);
    }
    if let Some(tiff) = jxl::exif(file) {
        return in_part(reader().read_raw(tiff));
    }
    file.rewind()?;
    in_part(reader().read_from_container(file))
}

/// The EXIF in the [`directories`] of the TIFF `file`, `None` where they do not read.
fn parse_tiff(file: &mut (impl Read + Seek)) -> Option<::exif::Exif> {
    in_part(reader().read_raw(directories(file)?)).ok()
}

/// A reader of EXIF whose damaged entry costs only itself.
fn reader() -> Reader {
    let mut reader = Reader::new();
    reader.continue_on_error(true);
    reader
}

/// What was `read` of EXIF with damaged entries.
fn in_part(read: Result<::exif::Exif, ::exif::Error>) -> Result<::exif::Exif, ::exif::Error> {
    read.or_else(|e| {
        e.distill_partial_result(|errors| tracing::debug!("EXIF read in part: {errors:?}"))
    })
}

/// violetear's fields of `exif`.
fn fill(exif: &::exif::Exif) -> Exif {
    let real = |tag| reals(exif, tag)?.first().map(|&v| v as f32);
    let uint = |tag| value(exif, tag)?.get_uint(0);
    let taken = |tag| NaiveDateTime::parse_from_str(&text(exif, tag)?, "%Y:%m:%d %H:%M:%S").ok();
    // Each time's zone, as `+02:00`, from EXIF 2.31 on.
    let zone = |tag| text(exif, tag)?.parse::<FixedOffset>().ok();
    // Degrees, minutes and seconds, the sign in the reference letter.
    let degrees = |tag, reference, negative: &str| {
        let dms = reals(exif, tag)?;
        let sum: f64 = dms
            .iter()
            .zip([1.0, 60.0, 3600.0])
            .map(|(v, per)| v / per)
            .sum();
        Some(match text(exif, reference) {
            Some(r) if r == negative => -sum,
            _ => sum,
        })
    };
    // A DNG's picture is cropped as its own directory says.
    let dng = value(exif, Tag(Context::Tiff, 0xC612)).is_some();
    let side = |tag| uint(tag).filter(|_| !dng).unwrap_or(0);
    let (taken, zone) = match taken(Tag::DateTimeOriginal) {
        Some(t) => (Some(t), zone(Tag::OffsetTimeOriginal)),
        None => (taken(Tag::DateTime), zone(Tag::OffsetTime)),
    };
    Exif {
        taken,
        fraction: text(exif, Tag::SubSecTimeOriginal).and_then(|digits| fraction(&digits)),
        zone,
        make: text(exif, Tag::Make).unwrap_or_default(),
        model: text(exif, Tag::Model).unwrap_or_default(),
        lens: text(exif, Tag::LensModel).unwrap_or_default(),
        copyright: text(exif, Tag::Copyright).unwrap_or_default(),
        focal_mm: real(Tag::FocalLength),
        aperture: real(Tag::FNumber),
        exposure_s: real(Tag::ExposureTime),
        iso: uint(Tag::PhotographicSensitivity),
        gps: degrees(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S").zip(degrees(
            Tag::GPSLongitude,
            Tag::GPSLongitudeRef,
            "W",
        )),
        orientation: uint(Tag::Orientation)
            .and_then(|o| u8::try_from(o).ok())
            .filter(|o| (1..=8).contains(o))
            .unwrap_or(1),
        width: side(Tag::PixelXDimension),
        height: side(Tag::PixelYDimension),
    }
}

/// The fraction of a second that a camera wrote as `digits`, `None` for only zeros too, which one
/// writes that does not know it.
pub(crate) fn fraction(digits: &str) -> Option<String> {
    let digits = digits.trim();
    (!digits.trim_matches('0').is_empty()).then(|| digits.to_string())
}

/// Raw EXIF, a TIFF structure, without its GPS directory: the first directory's pointer to it
/// taken out and its bytes zeroed, so the place is gone from the bytes too. `None` for EXIF whose
/// directories do not read, which a save then leaves out whole.
pub(crate) fn without_gps(tiff: Vec<u8>) -> Option<Vec<u8>> {
    let mut tiff = Tiff::new(tiff)?;
    let ifd0 = tiff.u32_at(4)?;
    tiff.entries(ifd0)?;
    let Some(entry) = tiff.find(ifd0, 0x8825) else {
        return Some(tiff.bytes);
    };
    let gps = tiff.u32_at(entry + 8)?;
    tiff.clear(gps)?;
    tiff.remove(ifd0, entry)?;
    Some(tiff.bytes)
}

/// Raw EXIF without its maker note, the Exif directory's field taken out and its bytes zeroed,
/// since some cameras keep a place in it, as some Panasonic ones keep their city and landmark,
/// which cannot be taken out alone. `None` for EXIF whose directories do not read, which a save
/// then leaves out whole.
pub(crate) fn without_maker_note(tiff: Vec<u8>) -> Option<Vec<u8>> {
    let mut tiff = Tiff::new(tiff)?;
    let ifd0 = tiff.u32_at(4)?;
    tiff.entries(ifd0)?;
    let Some(pointer) = tiff.find(ifd0, 0x8769) else {
        return Some(tiff.bytes);
    };
    let exif = tiff.u32_at(pointer + 8)?;
    tiff.entries(exif)?;
    if let Some(entry) = tiff.find(exif, 0x927C) {
        tiff.remove(exif, entry)?;
    }
    Some(tiff.bytes)
}

/// Raw EXIF that says what a save of `width` × `height` pixels in the EXIF's `color_space` holds:
/// its `ImageWidth`, `ImageLength`, `PixelXDimension`, `PixelYDimension` and `ColorSpace` set where
/// it has them, an index of Adobe RGB beside a `ColorSpace` of sRGB now that of sRGB, and its IFD1
/// thumbnail, which shows the photo before its edits, crop and watermark, gone with its bytes.
/// `None` for EXIF whose directories do not read, which a save then leaves out whole.
pub(crate) fn fitted(tiff: Vec<u8>, width: u32, height: u32, color_space: u32) -> Option<Vec<u8>> {
    let mut tiff = Tiff::new(tiff)?;
    let ifd0 = tiff.u32_at(4)?;
    let next = tiff.entries(ifd0)?.end;
    let ifd1 = tiff.u32_at(next)?;
    if ifd1 != 0 {
        tiff.set::<4>(next, 0)?;
        // Its bytes go too wherever they read, a JPEG's thumbnail lying where IFD1's
        // JPEGInterchangeFormat says, as long as its Length, and usually last.
        let thumbnail = |tiff: &mut Tiff| {
            if let (Some(at), Some(len)) = (tiff.find(ifd1, 0x0201), tiff.find(ifd1, 0x0202)) {
                let (at, len) = (tiff.u32_at(at + 8)?, tiff.u32_at(len + 8)?);
                tiff.bytes.get_mut(at..at + len)?.fill(0);
                if at + len == tiff.bytes.len() {
                    tiff.bytes.truncate(at);
                }
            }
            tiff.clear(ifd1)
        };
        let _ = thumbnail(&mut tiff);
    }
    let exif = match tiff.find(ifd0, 0x8769) {
        Some(at) => Some(tiff.u32_at(at + 8)?),
        None => None,
    };
    let sizes = [(ifd0, 0x0100, width), (ifd0, 0x0101, height)];
    let sizes = sizes.into_iter().chain(exif.into_iter().flat_map(|exif| {
        [
            (exif, 0xA002, width),
            (exif, 0xA003, height),
            (exif, 0xA001, color_space),
        ]
    }));
    for (ifd, tag, value) in sizes {
        if let Some(at) = tiff.find(ifd, tag) {
            // A LONG, as the size may outgrow a SHORT, but for ColorSpace, a SHORT.
            let short = tag == 0xA001;
            tiff.set::<2>(at + 2, if short { 3 } else { 4 })?;
            tiff.set::<4>(at + 4, 1)?;
            tiff.set::<4>(at + 8, 0)?;
            match short {
                true => tiff.set::<2>(at + 8, value)?,
                false => tiff.set::<4>(at + 8, value)?,
            }
        }
    }
    // DCF's index of the space too, at the head of the directory the Exif's names.
    if color_space == 1
        && let Some(exif) = exif
        && let Some(index) = (tiff.find(exif, 0xA005))
            .and_then(|at| tiff.u32_at(at + 8))
            .and_then(|interop| tiff.find(interop, 1))
        && let Some(index) = tiff.bytes.get_mut(index + 8..index + 12)
        && index == b"R03\0"
    {
        index.copy_from_slice(b"R98\0");
    }
    Some(tiff.bytes)
}

/// The fields of raw EXIF `tiff` that a TIFF's own directories carry, each with the pointer tag
/// of the directory it goes into, the Exif's or the GPS's, or 0 for the image's own, and with its
/// type and its value in this machine's byte order, as the `tiff` crate writes them.
///
/// The image's own directory takes only what describes the photo, its camera, time, resolution
/// and copyright among it, since the rest describes pixels a TIFF lays out its own way. The maker
/// note stays behind, as the offsets it holds would no longer find what they point at.
pub(crate) fn tiff_fields(tiff: &[u8]) -> Vec<(u16, u16, u16, Vec<u8>)> {
    let mut reader = Reader::new();
    reader.continue_on_error(true);
    let exif = reader
        .read_raw(tiff.to_vec())
        .or_else(|e| e.distill_partial_result(|_| ()));
    let Ok(exif) = exif else {
        return Vec::new();
    };
    (exif.fields())
        .filter_map(|f| {
            let pointer = directory(f)?;
            let (ty, bytes) = native(&f.value).filter(|(_, bytes)| !bytes.is_empty())?;
            Some((pointer, f.tag.number(), ty, bytes))
        })
        .collect()
}

/// Raw EXIF of what a TIFF at `path` holds of [`tiff_fields`]' fields, as a JPEG holds it, since
/// `image` hands out none of a TIFF's, without its Orientation, as the pixels are turned upright,
/// beside the IPTC-IIM datasets of its tag 33723 as the file holds them, which Photoshop writes
/// as LONGs padded with zeros. Each is `None` where it holds none.
pub(crate) fn of_tiff(path: &Path) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let read = |most: u64| {
        let mut bytes = Vec::new();
        (File::open(path).ok()?.take(most).read_to_end(&mut bytes)).ok()?;
        Some(reader().read_raw(bytes))
    };
    let whole = || in_part(read(u64::MAX)?).ok();
    let Some(exif) = read(TIFF_HEAD).and_then(Result::ok).or_else(whole) else {
        return (None, None);
    };
    let iptc = (exif.fields())
        .find(|f| f.ifd_num == In::PRIMARY && f.tag.number() == 33723)
        .and_then(|f| match &f.value {
            Value::Byte(bytes) | Value::Undefined(bytes, _) => Some(bytes.clone()),
            Value::Long(longs) => Some(match exif.little_endian() {
                true => longs.iter().flat_map(|l| l.to_le_bytes()).collect(),
                false => longs.iter().flat_map(|l| l.to_be_bytes()).collect(),
            }),
            _ => None,
        });
    let fields: Vec<_> = (exif.fields())
        .filter(|f| directory(f).is_some() && f.tag != Tag::Orientation)
        .filter(|f| !matches!(f.value, Value::Unknown(..)))
        .collect();
    if fields.is_empty() {
        return (None, iptc);
    }
    let mut writer = ::exif::experimental::Writer::new();
    fields.into_iter().for_each(|f| writer.push_field(f));
    let mut out = Cursor::new(Vec::new());
    let exif = writer.write(&mut out, false).ok().map(|_| out.into_inner());
    (exif, iptc)
}

/// The pointer tag of the directory of a TIFF's own that `field` goes into, the Exif's or the
/// GPS's, or 0 for the image's own, which takes only what describes the photo. `None` for a field
/// a TIFF leaves behind, the thumbnail's, those that describe pixels and the maker note.
fn directory(field: &::exif::Field) -> Option<u16> {
    const IMAGE: [u16; 11] = [
        0x010E, 0x010F, 0x0110, 0x0112, 0x011A, 0x011B, 0x0128, 0x0131, 0x0132, 0x013B, 0x8298,
    ];
    if field.ifd_num != In::PRIMARY {
        return None;
    }
    match field.tag.context() {
        Context::Tiff if IMAGE.contains(&field.tag.number()) => Some(0),
        Context::Exif if field.tag != Tag::MakerNote => Some(0x8769),
        Context::Gps => Some(0x8825),
        _ => None,
    }
}

/// `value`'s TIFF type and its bytes in this machine's byte order.
fn native(value: &Value) -> Option<(u16, Vec<u8>)> {
    fn ne<T: Copy, const N: usize>(values: &[T], bytes: fn(T) -> [u8; N]) -> Vec<u8> {
        values.iter().copied().flat_map(bytes).collect()
    }
    Some(match value {
        Value::Byte(v) => (1, v.clone()),
        Value::Ascii(v) => (2, v.iter().flat_map(|s| [&s[..], b"\0"].concat()).collect()),
        Value::Short(v) => (3, ne(v, u16::to_ne_bytes)),
        Value::Long(v) => (4, ne(v, u32::to_ne_bytes)),
        Value::Rational(v) => {
            let parts: Vec<u32> = v.iter().flat_map(|r| [r.num, r.denom]).collect();
            (5, ne(&parts, u32::to_ne_bytes))
        }
        Value::SByte(v) => (6, ne(v, i8::to_ne_bytes)),
        Value::Undefined(v, _) => (7, v.clone()),
        Value::SShort(v) => (8, ne(v, i16::to_ne_bytes)),
        Value::SLong(v) => (9, ne(v, i32::to_ne_bytes)),
        Value::SRational(v) => {
            let parts: Vec<i32> = v.iter().flat_map(|r| [r.num, r.denom]).collect();
            (10, ne(&parts, i32::to_ne_bytes))
        }
        Value::Float(v) => (11, ne(v, f32::to_ne_bytes)),
        Value::Double(v) => (12, ne(v, f64::to_ne_bytes)),
        Value::Unknown(..) => return None,
    })
}

/// Raw EXIF, a TIFF structure, read and changed in place in its own byte order, so whatever lies
/// between its directories, a maker note and the offsets it holds among it, stays where it was.
struct Tiff {
    bytes: Vec<u8>,
    big: bool,
}

impl Tiff {
    fn new(bytes: Vec<u8>) -> Option<Tiff> {
        let big = match bytes.get(..4)? {
            b"MM\0*" => true,
            b"II*\0" => false,
            _ => return None,
        };
        Some(Tiff { bytes, big })
    }

    fn u16_at(&self, at: usize) -> Option<usize> {
        let b = [*self.bytes.get(at)?, *self.bytes.get(at + 1)?];
        Some(usize::from(match self.big {
            true => u16::from_be_bytes(b),
            false => u16::from_le_bytes(b),
        }))
    }

    fn u32_at(&self, at: usize) -> Option<usize> {
        let b: [u8; 4] = self.bytes.get(at..at + 4)?.try_into().ok()?;
        Some(match self.big {
            true => u32::from_be_bytes(b),
            false => u32::from_le_bytes(b),
        } as usize)
    }

    /// Write `value` at `at` as `N` bytes, 2 or 4.
    fn set<const N: usize>(&mut self, at: usize, value: u32) -> Option<()> {
        let (be, le) = (value.to_be_bytes(), value.to_le_bytes());
        let b = if self.big { &be[4 - N..] } else { &le[..N] };
        self.bytes.get_mut(at..at + N)?.copy_from_slice(b);
        Some(())
    }

    /// The bytes of the 12-byte entries of the directory at `ifd`, `None` unless they and the
    /// next directory's offset after them lie in the bytes.
    fn entries(&self, ifd: usize) -> Option<Range<usize>> {
        let start = ifd + 2;
        let end = start + 12 * self.u16_at(ifd)?;
        self.bytes.get(end..end + 4)?;
        Some(start..end)
    }

    /// The entry of `tag` in the directory at `ifd`.
    fn find(&self, ifd: usize, tag: usize) -> Option<usize> {
        (self.entries(ifd)?.step_by(12)).find(|&at| self.u16_at(at) == Some(tag))
    }

    /// Append the directory that the offset at `pointer` names in the file `read` reads, and its
    /// values that lie apart from it, and point there. Answers where its entries now are. One left
    /// behind is zeroed, an entry of no tag and no type, which the crate passes over.
    fn take_in(
        &mut self,
        pointer: usize,
        read: &mut impl FnMut(usize, usize) -> Option<Vec<u8>>,
    ) -> Option<Range<usize>> {
        let (from, ifd) = (self.u32_at(pointer)?, self.bytes.len());
        self.bytes.extend(read(from, 2)?);
        let entries = read(from.checked_add(2)?, 12 * self.u16_at(ifd)?)?;
        self.bytes.extend(entries);
        // No directory follows it.
        self.bytes.extend([0; 4]);
        let entries = self.entries(ifd)?;
        let mut apart = Vec::new();
        for at in entries.clone().step_by(12) {
            // The directory of the interoperability tags, which nothing here reads.
            let unread = self.u16_at(at)? == 0xA005;
            match self.value_len(at) {
                Some(5..=LONGEST) if !unread => apart.push((self.u32_at(at + 8)?, at)),
                Some(0..=4) if !unread => {}
                _ => self.bytes[at..at + 12].fill(0),
            }
        }
        // In the file's order, so values that lie together cost one read over a network.
        apart.sort_unstable();
        for (from, at) in apart {
            match read(from, self.value_len(at)?) {
                Some(value) => {
                    self.set::<4>(at + 8, self.bytes.len() as u32)?;
                    self.bytes.extend(value);
                }
                None => self.bytes[at..at + 12].fill(0),
            }
        }
        self.set::<4>(pointer, ifd as u32)?;
        Some(entries)
    }

    /// Zero the directory at `ifd` and every value it holds apart from it.
    fn clear(&mut self, ifd: usize) -> Option<()> {
        let entries = self.entries(ifd)?;
        let end = entries.end + 4;
        for at in entries.step_by(12) {
            self.clear_value(at)?;
        }
        self.bytes[ifd..end].fill(0);
        Some(())
    }

    /// How many bytes the value of the entry at `at` takes, `None` for one of no known type.
    fn value_len(&self, at: usize) -> Option<usize> {
        let unit = match self.u16_at(at + 2)? {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        self.u32_at(at + 4)?.checked_mul(unit)
    }

    /// Zero the value of the entry at `at` where it lies apart from the entry, as a value over
    /// four bytes does, at the offset the entry holds.
    fn clear_value(&mut self, at: usize) -> Option<()> {
        let bytes = self.value_len(at)?;
        if bytes > 4 {
            let value = self.u32_at(at + 8)?;
            self.bytes.get_mut(value..value + bytes)?.fill(0);
        }
        Some(())
    }

    /// Take the entry at `at` out of the directory at `ifd` with its value, the entries after it
    /// and the next directory's offset moving up over it.
    fn remove(&mut self, ifd: usize, at: usize) -> Option<()> {
        let end = self.entries(ifd)?.end;
        self.clear_value(at)?;
        self.bytes.copy_within(at + 12..end + 4, at);
        self.bytes[end - 8..end + 4].fill(0);
        self.set::<2>(ifd, self.u16_at(ifd)? as u32 - 1)
    }
}

/// Raw EXIF holding only the copyright `tiff` names, `None` where it names none.
pub(crate) fn copyright_only(tiff: &[u8]) -> Option<Vec<u8>> {
    let exif = Reader::new().read_raw(tiff.to_vec()).ok()?;
    let field = exif.get_field(Tag::Copyright, In::PRIMARY)?;
    let mut writer = ::exif::experimental::Writer::new();
    writer.push_field(field);
    let mut out = std::io::Cursor::new(Vec::new());
    writer.write(&mut out, false).ok()?;
    Some(out.into_inner())
}

/// Where the previews lie that `index` names, a JPEG's index of the pictures filed after it (CIPA
/// DC-007), each as its place from the index's own start and its length, the largest first. A
/// picture of another kind, as a panorama's, a depth map or a gain map, is left out.
pub(crate) fn previews(index: Vec<u8>) -> Vec<(u64, u64)> {
    let Ok(index) = in_part(reader().read_raw(index)) else {
        return Vec::new();
    };
    let Some(Value::Undefined(entries, _)) = value(&index, Tag(Context::Tiff, 0xB002)) else {
        return Vec::new();
    };
    let number = |bytes: &[u8; 4]| match index.little_endian() {
        true => u32::from_le_bytes(*bytes),
        false => u32::from_be_bytes(*bytes),
    };
    let mut previews: Vec<(u64, u64)> = (entries.as_chunks::<16>().0.iter())
        .map(|entry| entry.as_chunks::<4>().0)
        // A JPEG of the class of large thumbnails, whatever screen it is made for.
        .filter(|entry| number(&entry[0]) & 0x07FF_0000 == 0x0001_0000)
        .map(|entry| (number(&entry[2]).into(), number(&entry[1]).into()))
        .collect();
    previews.sort_by_key(|&(_, len)| std::cmp::Reverse(len));
    previews
}

/// The value of `tag` in the main image's directories.
fn value(exif: &::exif::Exif, tag: Tag) -> Option<&Value> {
    exif.get_field(tag, In::PRIMARY).map(|f| &f.value)
}

/// The first string of `tag`, trimmed, or `None` for a blank one.
fn text(exif: &::exif::Exif, tag: Tag) -> Option<String> {
    let Value::Ascii(strings) = value(exif, tag)? else {
        return None;
    };
    let text = String::from_utf8_lossy(strings.first()?).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The rationals of `tag`, or `None` where one has a zero denominator.
fn reals(exif: &::exif::Exif, tag: Tag) -> Option<Vec<f64>> {
    let Value::Rational(values) = value(exif, tag)? else {
        return None;
    };
    values
        .iter()
        .map(|r| Some(r.to_f64()).filter(|v| v.is_finite()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_jpeg_reads_back_what_the_generator_wrote() {
        // gen-library's IMG_0104.JPG, the Alps photo turned by Orientation 6, as exiftool reads it.
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let exif = read(&photo).unwrap();
        let (lat, lon) = exif.gps.unwrap();
        assert!((lat - 46.574_247_222).abs() < 1e-6 && (lon - 8.013_191_667).abs() < 1e-6);
        assert_eq!(
            exif,
            Exif {
                taken: NaiveDateTime::parse_from_str("2025-08-03 06:43:56", "%Y-%m-%d %H:%M:%S")
                    .ok(),
                fraction: None,
                zone: None,
                make: "Canon".into(),
                model: "Canon EOS R6".into(),
                lens: "RF24-105mm F4 L IS USM".into(),
                copyright: String::new(),
                focal_mm: Some(7.0),
                aperture: Some(4.0),
                exposure_s: Some(0.001),
                iso: Some(100),
                gps: exif.gps,
                orientation: 6,
                // From the JPEG's frame header, as the generator writes no PixelXDimension.
                width: 600,
                height: 400,
            }
        );
    }

    #[test]
    fn a_subject_distance_of_zero_is_one_not_known() {
        let stated = |num, denom| {
            let field = ::exif::Field {
                tag: Tag::SubjectDistance,
                ifd_num: In::PRIMARY,
                value: Value::Rational(vec![::exif::Rational { num, denom }]),
            };
            let mut writer = ::exif::experimental::Writer::new();
            writer.push_field(&field);
            let mut tiff = std::io::Cursor::new(Vec::new());
            writer.write(&mut tiff, true).unwrap();
            subject_distance(tiff.into_inner())
        };
        assert_eq!(stated(3, 10), Some(0.3));
        assert_eq!(stated(u32::MAX, 1), Some(u32::MAX as f32), "infinity");
        assert_eq!((stated(0, 1), stated(0, 0)), (None, None));
    }

    /// The fixture's EXIF lies in its first kilobyte and its frame header after it.
    #[test]
    fn a_head_reads_as_the_file_does_and_says_when_it_was_cut_short() {
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let bytes = std::fs::read(&photo).unwrap();
        let whole = read(&photo).unwrap();
        assert_eq!(read_head(&bytes), (whole.clone(), false));
        assert_eq!(read_head(&bytes[..4096]), (whole, false));
        let (cut, short) = read_head(&bytes[..64]);
        assert!(short && cut.make.is_empty());
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x0b\xb8\0\0\x07\xd0";
        let (scan, short) = read_head(png);
        assert!(short && (scan.width, scan.height) == (3000, 2000));
        assert!(
            read_head(b"II*\0\x08\0\0\0").1,
            "a TIFF's directories may lie further on"
        );
        assert!(
            !read_head(b"GIF89a\x10\0\x10\0").1,
            "a format the crate does not parse is never cut short"
        );
    }

    /// The head of a photo without EXIF says so once it reaches the image data, which no more of
    /// the file is then read for, while one that ends before it does not.
    #[test]
    fn a_head_that_reaches_the_image_data_without_exif_was_not_cut_short() {
        let jpeg = b"\xFF\xD8\xFF\xDB\0\x04\0\0\xFF\xC0\0\x0b\x08\x07\xd0\x0b\xb8\x01\0\0\0\xFF\xDA\0\x02\x11";
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x0b\xb8\0\0\x07\xd0\x08\x02\0\0\0crc."[..],
            b"\0\0\0\x03tEXta\0bcrc.\0\x01\0\0IDAT\0",
        ]
        .concat();
        let size = |head: &[u8]| {
            let (exif, short) = read_head(head);
            (exif.width, exif.height, short)
        };
        assert_eq!(size(jpeg), (3000, 2000, false));
        assert_eq!(size(&jpeg[..jpeg.len() - 6]), (3000, 2000, true));
        assert_eq!(size(&png), (3000, 2000, false));
        assert_eq!(size(&png[..png.len() - 6]), (3000, 2000, true));
        let webp = |chunk: &[u8]| {
            read_head(&[b"RIFF\0\0\x10\0WEBP", chunk, b"\x0a\0\0\0\0\0\0\0"].concat()).1
        };
        assert!(!webp(b"VP8 ") && !webp(b"VP8L"));
        assert!(!webp(b"VP8X\x0a\0\0\0\x10"), "its flags name no EXIF");
        assert!(webp(b"VP8X\x0a\0\0\0\x08"), "the EXIF follows the image");
    }

    /// A TIFF with its directories behind its image, as libtiff writes one, reads from a few short
    /// reads, over WebDAV as on the disk, and a maker note among them is not read.
    #[test]
    fn a_tiffs_directories_are_read_wherever_they_lie() {
        /// A file that counts what is read of it.
        struct Counted(Cursor<Vec<u8>>, usize);
        impl Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                self.1 += n;
                Ok(n)
            }
        }
        impl Seek for Counted {
            fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
                self.0.seek(to)
            }
        }
        let jpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let mut jpeg = BufReader::new(File::open(jpeg).unwrap());
        let mut fields = parse(&mut jpeg)
            .unwrap()
            .fields()
            .cloned()
            .collect::<Vec<_>>();
        fields.push(::exif::Field {
            tag: Tag::MakerNote,
            ifd_num: In::PRIMARY,
            value: Value::Undefined(vec![7; 100_000], 0),
        });
        for little in [true, false] {
            let mut writer = ::exif::experimental::Writer::new();
            fields.iter().for_each(|f| writer.push_field(f));
            let mut tiff = Cursor::new(Vec::new());
            writer.write(&mut tiff, little).unwrap();
            let tiff = tiff.into_inner();
            // Moved behind two megabytes of image, every offset with it.
            let mut far = Tiff::new([&tiff[..8], &vec![9; 2 << 20], &tiff[8..]].concat()).unwrap();
            let moved = |far: &mut Tiff, at: usize| {
                let to = far.u32_at(at).unwrap() + (2 << 20);
                far.set::<4>(at, to as u32).unwrap();
                to
            };
            let mut directories = vec![moved(&mut far, 4)];
            while let Some(ifd) = directories.pop() {
                for at in far.entries(ifd).unwrap().step_by(12) {
                    if matches!(far.u16_at(at), Some(0x8769 | 0x8825 | 0xA005)) {
                        directories.push(moved(&mut far, at + 8));
                    } else if far.value_len(at).unwrap() > 4 {
                        moved(&mut far, at + 8);
                    }
                }
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("scan.tif");
            std::fs::write(&path, &far.bytes).unwrap();
            let whole = read(&path).unwrap();
            assert_eq!(whole.model, "Canon EOS R6");
            assert!(whole.gps.is_some() && whole.taken.is_some());
            let mut counted = Counted(Cursor::new(far.bytes), 0);
            assert_eq!(read_tiff(&mut counted), Some(whole));
            assert!(counted.1 < 2000, "{} bytes read", counted.1);
            // As a photo on the disk is, 8 KiB at a time.
            let mut file = BufReader::new(Counted(counted.0, 0));
            file.rewind().unwrap();
            assert_eq!(fill(&parse(&mut file).unwrap()).model, "Canon EOS R6");
            let counted = file.into_inner().1;
            assert!(counted < 200_000, "{counted} bytes read");
        }
        assert_eq!(read_tiff(&mut Cursor::new(b"II*\0\xff\xff\xff\xff")), None);
        assert_eq!(
            read_tiff(&mut Cursor::new(b"\xFF\xD8\xFF\xDA\0\0\0\0")),
            None
        );
    }

    /// The camera's name comes as the file has it, from the head as from the file.
    #[test]
    fn a_cr3s_head_reads_as_the_file_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("IMG_1.CR3");
        let bytes = crate::testing::cr3("2025:08:03 06:43:56");
        std::fs::write(&path, &bytes).unwrap();
        let whole = read(&path).unwrap();
        assert_eq!(whole.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        assert_eq!(
            (whole.model.as_str(), whole.orientation),
            ("Canon EOS R6", 6)
        );
        assert_eq!((whole.width, whole.height), (5472, 3648));
        assert_eq!(whole.gps, Some((46.5, 8.25)));
        assert_eq!(whole.fraction.as_deref(), Some("25"));
        assert!(bytes.len() > 64 << 10);
        assert_eq!(read_head(&bytes[..64 << 10]), (whole, false));
        for cut in [16, 40, 300] {
            assert_eq!(read_head(&bytes[..cut]), (Exif::default(), true), "{cut}");
        }
    }

    /// A maker note that ends past the head costs none of what stands before it.
    #[test]
    fn an_orfs_head_reads_as_the_file_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("P1010001.ORF");
        let bytes = crate::testing::orf("2025:08:03 06:43:56");
        std::fs::write(&path, &bytes).unwrap();
        let whole = read(&path).unwrap();
        assert_eq!(whole.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        assert_eq!((whole.model.as_str(), whole.orientation), ("E-M1", 6));
        assert_eq!(whole.make, "OLYMPUS IMAGING CORP.");
        assert_eq!((whole.width, whole.height), (4608, 3456), "as developed");
        assert!(bytes.len() > 64 << 10);
        assert_eq!(read_head(&bytes[..64 << 10]), (whole, false));
        let unknown = [b"FUJIFILMCCD-RAW ", &[0; 100][..]].concat();
        assert_eq!(read_head(&unknown), (Exif::default(), false));
    }

    /// A HEIF and an AVIF say the size they are shown at, their own crop and turn done, from the head
    /// as from the file. libheif 1.21 and glycin's loader show an AVIF with each of these crops so.
    #[test]
    fn a_heifs_size_is_its_primary_pictures_cropped_and_turned_as_it_says() {
        let dir = tempfile::tempdir().unwrap();
        let turn = |quarters: u8| crate::raw::boxed(b"irot", &[&[quarters]]);
        // The two sides and where the crop lies, each a fraction.
        let crop = |sides: [u32; 4]| {
            let numbers = [&sides[..], &[0, 1, 0, 1]].concat();
            let numbers = numbers.into_iter().flat_map(u32::to_be_bytes);
            crate::raw::boxed(b"clap", &[&numbers.collect::<Vec<u8>>()])
        };
        let upright = turn(0);
        for (name, brand, shown, size) in [
            ("IMG_1.HEIC", b"heic", [&upright, &upright], (4032, 3024)),
            ("IMG_2.HEIC", b"heic", [&upright, &turn(3)], (3024, 4032)),
            ("IMG_3.avif", b"avif", [&turn(2), &upright], (4032, 3024)),
            (
                "IMG_4.avif",
                b"avif",
                [&crop([600, 1, 400, 1]), &turn(1)],
                (400, 600),
            ),
            (
                "IMG_5.HEIC",
                b"heic",
                [&turn(1), &crop([400, 1, 600, 1])],
                (400, 600),
            ),
            (
                "IMG_6.HEIC",
                b"heic",
                [&crop([1201, 2, 1801, 3]), &upright],
                (601, 600),
            ),
        ] {
            let path = dir.path().join(name);
            let bytes = crate::testing::heif(brand, shown.map(Vec::as_slice));
            std::fs::write(&path, &bytes).unwrap();
            let whole = read(&path).unwrap();
            let shown = (whole.width, whole.height);
            assert_eq!((shown, whole.orientation), (size, 1), "{name}");
            assert_eq!(read_head(&bytes[..64 << 10]).0, whole, "{name}");
            assert_eq!(read_head(&bytes[..150]).0, Exif::default(), "{name}");
            // A Sony names the turn before the size.
            let mut last = bytes;
            let at = last.windows(4).position(|of| of == [3, 4, 0x83, 0x82]);
            last[at.unwrap() + 1..][..3].rotate_left(1);
            assert_eq!(read_head(&last).0, whole, "{name}");
        }
    }

    /// A video says when it was filmed and where, and lies upright, whatever its extension's case.
    #[test]
    fn a_videos_time_and_place_come_from_its_movie_box() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("PXL_1.MP4");
        let place = crate::raw::boxed(b"\xa9xyz", &[b"\0\x12\x15\xc7+46.5742+008.0131/"]);
        let place = crate::raw::boxed(b"udta", &[&place]);
        // 2025-08-03 06:43:56 UTC.
        std::fs::write(&path, crate::testing::mp4(3_837_048_236, &[place])).unwrap();
        let read = read(&path).unwrap();
        let (taken, zone) = (read.taken.unwrap(), read.zone.unwrap());
        let utc = taken.and_local_timezone(zone).unwrap().to_utc();
        assert_eq!(utc.to_string(), "2025-08-03 06:43:56 UTC");
        assert_eq!(read.gps, Some((46.5742, 8.0131)));
        let size = (read.width, read.height, read.orientation);
        assert_eq!(size, (1080, 1920, 1));
    }

    #[test]
    fn copyright_only_keeps_the_copyright_alone() {
        let field = |tag, text: &str| ::exif::Field {
            tag,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![text.as_bytes().to_vec()]),
        };
        let (make, copyright) = (field(Tag::Make, "Canon"), field(Tag::Copyright, "Jane Doe"));
        let mut writer = ::exif::experimental::Writer::new();
        writer.push_field(&make);
        writer.push_field(&copyright);
        let mut tiff = std::io::Cursor::new(Vec::new());
        writer.write(&mut tiff, true).unwrap();
        let kept = copyright_only(&tiff.into_inner()).unwrap();
        let kept = Reader::new().read_raw(kept).unwrap();
        assert_eq!(fill(&kept).copyright, "Jane Doe");
        assert_eq!(kept.fields().count(), 1);
    }

    #[test]
    fn a_file_without_exif_has_the_default_and_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let png = [
            &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..],
            &3000u32.to_be_bytes(),
            &2000u32.to_be_bytes(),
        ]
        .concat();
        let cr3 = b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom";
        for (name, bytes, size) in [
            ("scan.png", &png[..], (3000, 2000)),
            ("IMG_1.CR3", &cr3[..], (0, 0)),
            ("placeholder.CR3", &[][..], (0, 0)),
            ("clip.mp4", &b"\0\0\0\x20ftypisom"[..], (0, 0)),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let expected = Exif {
                width: size.0,
                height: size.1,
                ..Exif::default()
            };
            assert_eq!(read(&path).unwrap(), expected, "{name}");
        }
        assert!(matches!(
            read(&dir.path().join("gone.jpg")),
            Err(Error::NotFound(_))
        ));
    }
}
