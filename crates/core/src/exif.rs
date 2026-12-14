//! A photo's embedded EXIF: capture time, camera, lens, exposure, GPS and orientation.
//!
//! `kamadak-exif` reads it from JPEG, TIFF and the TIFF-based raws, PNG, WebP and HEIF. A file it
//! cannot read, a CR3, a video or a placeholder among them, has no EXIF, which is no error.

mod dimensions;

use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read as _, Seek};
use std::path::Path;

use ::exif::{In, Reader, Tag, Value};
use chrono::{FixedOffset, NaiveDateTime};

use crate::photo::Exif;
use crate::{Error, Result};

/// How much of a TIFF is read first, since a raw keeps its EXIF near the start of tens of
/// megabytes and the crate reads a whole TIFF into memory.
const TIFF_HEAD: u64 = 1 << 20;

/// The EXIF `path` embeds, the default for a file with none, with the size its header declares
/// wherever the EXIF does not say.
///
/// Only a file that cannot be opened is an error.
pub fn read(path: &Path) -> Result<Exif> {
    let file = File::open(path).map_err(|e| Error::io(path.display(), e))?;
    let mut file = BufReader::new(file);
    let mut out = match parse(&mut file) {
        Ok(exif) => fill(&exif),
        Err(e) => {
            tracing::debug!("{}: no EXIF read: {e}", path.display());
            Exif::default()
        }
    };
    if out.width == 0 || out.height == 0 {
        (out.width, out.height) = dimensions::read(&mut file).unwrap_or_default();
    }
    Ok(out)
}

/// What `head`, the first bytes of a photo, embeds as [`read`] reads it from the whole file, and
/// whether the head may have ended inside its metadata, so that more of the file may read more,
/// as a library over WebDAV reads a photo from a ranged request.
///
/// A TIFF's directories lie anywhere in it, and the crate reads what it finds of them without
/// saying it missed some, so a TIFF head shorter than the core's own read of a TIFF counts as cut
/// short.
pub fn read_head(head: &[u8]) -> (Exif, bool) {
    let tiff = matches!(head.get(..4), Some(b"II*\0" | b"MM\0*"));
    let short_tiff = tiff && (head.len() as u64) < TIFF_HEAD;
    let mut head = Cursor::new(head);
    let (mut out, cut) = match parse(&mut head) {
        Ok(exif) => (fill(&exif), short_tiff),
        // The crate says a container ended without EXIF as `NotFound`, and one it does not
        // parse, as a CR3 or a GIF, by that message, while one cut short, as a head is, or broken
        // fails with any other error.
        Err(e) => {
            use ::exif::Error::{InvalidFormat, NotFound};
            let whole = matches!(e, NotFound(_) | InvalidFormat("Unknown image format"));
            (Exif::default(), !whole)
        }
    };
    if out.width == 0 || out.height == 0 {
        (out.width, out.height) = dimensions::read(&mut head).unwrap_or_default();
    }
    (out, cut)
}

/// The EXIF in `file`, from the head of a TIFF where that holds all of it.
fn parse(file: &mut (impl BufRead + Seek)) -> Result<::exif::Exif, ::exif::Error> {
    let mut reader = Reader::new();
    // A damaged entry costs only itself.
    reader.continue_on_error(true);
    if matches!(file.fill_buf()?.get(..4), Some(b"II*\0" | b"MM\0*")) {
        let mut head = Vec::new();
        file.by_ref().take(TIFF_HEAD).read_to_end(&mut head)?;
        if let Ok(exif) = reader.read_raw(head) {
            return Ok(exif);
        }
        file.rewind()?;
    }
    reader.read_from_container(file).or_else(|e| {
        e.distill_partial_result(|errors| tracing::debug!("EXIF read in part: {errors:?}"))
    })
}

/// colibri's fields of `exif`.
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
    let (taken, zone) = match taken(Tag::DateTimeOriginal) {
        Some(t) => (Some(t), zone(Tag::OffsetTimeOriginal)),
        None => (taken(Tag::DateTime), zone(Tag::OffsetTime)),
    };
    Exif {
        taken,
        zone,
        make: text(exif, Tag::Make).unwrap_or_default(),
        model: text(exif, Tag::Model).unwrap_or_default(),
        lens: text(exif, Tag::LensModel).unwrap_or_default(),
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
        width: uint(Tag::PixelXDimension).unwrap_or(0),
        height: uint(Tag::PixelYDimension).unwrap_or(0),
    }
}

/// Raw EXIF, a TIFF structure, without its GPS directory: the first directory's pointer to it
/// taken out and its bytes zeroed, so the place is gone from the bytes too. `None` for EXIF whose
/// directories do not read, which a save then leaves out whole.
pub(crate) fn without_gps(mut tiff: Vec<u8>) -> Option<Vec<u8>> {
    let big = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let u16_at = |t: &[u8], at: usize| -> Option<usize> {
        let b = [*t.get(at)?, *t.get(at + 1)?];
        Some(usize::from(if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }))
    };
    let u32_at = |t: &[u8], at: usize| -> Option<usize> {
        let b: [u8; 4] = t.get(at..at + 4)?.try_into().ok()?;
        Some(
            (if big {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }) as usize,
        )
    };
    let ifd0 = u32_at(&tiff, 4)?;
    let count = u16_at(&tiff, ifd0)?;
    let (entries, end) = (ifd0 + 2, ifd0 + 2 + 12 * count);
    tiff.get(end..end + 4)?;
    let entry = |i: usize| entries + 12 * i;
    let Some(i) = (0..count).find(|&i| u16_at(&tiff, entry(i)) == Some(0x8825)) else {
        return Some(tiff);
    };
    let gps = u32_at(&tiff, entry(i) + 8)?;
    let fields = u16_at(&tiff, gps)?;
    let gps_end = gps + 2 + 12 * fields + 4;
    tiff.get(gps..gps_end)?;
    // A value over four bytes lies apart from its field, at the offset the field holds.
    for at in (0..fields).map(|j| gps + 2 + 12 * j) {
        let bytes = match u16_at(&tiff, at + 2)? {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        } * u32_at(&tiff, at + 4)?;
        if bytes > 4 {
            let value = u32_at(&tiff, at + 8)?;
            tiff.get_mut(value..value + bytes)?.fill(0);
        }
    }
    tiff[gps..gps_end].fill(0);
    // The fields after the pointer and the next directory's offset move up over it.
    tiff.copy_within(entry(i) + 12..end + 4, entry(i));
    tiff[end - 8..end + 4].fill(0);
    let less = (count - 1) as u16;
    let less = if big {
        less.to_be_bytes()
    } else {
        less.to_le_bytes()
    };
    tiff[ifd0..ifd0 + 2].copy_from_slice(&less);
    Some(tiff)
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
                zone: None,
                make: "Canon".into(),
                model: "Canon EOS R6".into(),
                lens: "RF24-105mm F4 L IS USM".into(),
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
        for unread in [
            &b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom"[..],
            b"GIF89a\x10\0\x10\0",
        ] {
            assert!(
                !read_head(unread).1,
                "a format the crate does not parse is never cut short"
            );
        }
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
        assert_eq!(text(&kept, Tag::Copyright).as_deref(), Some("Jane Doe"));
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
