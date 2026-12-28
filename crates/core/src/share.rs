//! A photo's copy to share without its place, its picture byte for byte the original's.

use std::borrow::Cow;
use std::path::Path;

use crate::export::{self, Metadata};
use crate::{Error, Result, decode, exif, sidecar};

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// The bytes of the JPEG at `photo` without the place, its picture untouched where an export
/// encodes it again. What an export with [`Metadata::NoGps`] takes out of its EXIF, XMP and IPTC
/// goes, and so does every part that may hold a place violetear cannot take out alone, a maker
/// note, a segment only its maker reads, a comment and whatever follows the picture, as a preview
/// with EXIF of its own or a motion photo's video. Another format is refused.
pub fn without_place(photo: &Path) -> Result<Vec<u8>> {
    let (jpeg, _) = crate::fs::read(photo)?;
    stripped(photo, &jpeg).ok_or_else(|| {
        let why = "the place can be taken out of a JPEG alone";
        Error::Encode(format!("{}: {why}", photo.display()))
    })
}

/// `jpeg` as [`without_place`] leaves it, `None` where it does not read as one.
fn stripped(photo: &Path, jpeg: &[u8]) -> Option<Vec<u8>> {
    let mut rest = jpeg.strip_prefix(&[0xFF, 0xD8])?;
    let mut out = Vec::with_capacity(jpeg.len());
    out.extend([0xFF, 0xD8]);
    loop {
        let &[0xFF, marker, ref after @ ..] = rest else {
            return None;
        };
        match marker {
            // Any number of these may stand before a marker.
            0xFF => {
                rest = &rest[1..];
                continue;
            }
            // The picture's end.
            0xD9 => {
                out.extend([0xFF, 0xD9]);
                return Some(out);
            }
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes(*after.first_chunk()?));
        let (segment, after) = after.split_at_checked(len)?;
        rest = after;
        if let Some(data) = kept(photo, marker, segment.get(2..)?) {
            out.extend([0xFF, marker]);
            out.extend(u16::try_from(data.len() + 2).ok()?.to_be_bytes());
            out.extend_from_slice(&data);
        }
        // The scan's data follows its header, in which 0xFF is only ever stuffed with a zero or
        // starts a restart marker. A file cut short ends inside it.
        if marker == 0xDA {
            let end = (rest.windows(2))
                .position(|w| w[0] == 0xFF && !matches!(w[1], 0 | 0xD0..=0xD7))
                .unwrap_or(rest.len());
            out.extend_from_slice(&rest[..end]);
            rest = &rest[end..];
            if rest.is_empty() {
                return Some(out);
            }
        }
    }
}

/// What the copy holds of the segment `marker` starts, `None` for none of it. Metadata that does
/// not read is left out whole, as an export leaves it out.
fn kept<'d>(photo: &Path, marker: u8, data: &'d [u8]) -> Option<Cow<'d, [u8]>> {
    match marker {
        0xE1 => {
            let (head, stripped) = match (data.strip_prefix(EXIF), data.strip_prefix(XMP)) {
                (Some(tiff), _) => (
                    EXIF,
                    exif::without_gps(tiff.to_vec()).and_then(exif::without_maker_note)?,
                ),
                (_, Some(xmp)) => (XMP, sidecar::without_gps(photo, xmp).ok()?),
                _ => return None,
            };
            Some([head, &stripped].concat().into())
        }
        0xE2 => data.starts_with(b"ICC_PROFILE\0").then(|| data.into()),
        0xED => {
            let iim = decode::iptc(data.strip_prefix(b"Photoshop 3.0\0")?)?;
            Some(export::photoshop(&export::carried_iptc(&iim, Metadata::NoGps)?).into())
        }
        // JFIF's and Adobe's, which say how the picture's colours are coded.
        0xE0 | 0xEE => Some(data.into()),
        // A maker's own, and a comment, which is free text.
        0xE3..=0xEF | 0xFE => None,
        _ => Some(data.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo with its place in its EXIF, its XMP, its IPTC, a maker's own segment, a comment and a
    /// preview after its end, as cameras and phones write them, whose XMP says that a motion
    /// photo's clip follows.
    #[test]
    fn a_copy_without_its_place_holds_none_anywhere_and_keeps_the_picture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let jpeg = std::fs::read(&fixture).unwrap();
        let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:Camera="http://ns.google.com/photos/1.0/camera/" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmp:Rating="4" exif:GPSLatitude="46,34.45N" exif:GPSLongitude="8,0.79E" Camera:MotionPhoto="1" Camera:MotionPhotoVersion="1"><Container:Directory><rdf:Seq/></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let iim = [
            &b"\x1C\x02\x00\x00\x02\x00\x04\x1C\x02\x19\x00\x04Alps"[..],
            b"\x1C\x02\x5A\x00\x0BGrindelwald",
        ]
        .concat();
        let segment = |marker: u8, data: &[u8]| {
            let len = (data.len() as u16 + 2).to_be_bytes();
            [&[0xFF, marker], &len[..], data].concat()
        };
        let source = [
            &jpeg[..2],
            &segment(0xE1, &[XMP, xmp.as_bytes()].concat()),
            &segment(0xED, &export::photoshop(&iim)),
            &segment(0xE5, b"Maker GPS 46.5"),
            &segment(0xFE, b"GPS 46.5 in a comment"),
            &jpeg[2..],
            &jpeg,
        ]
        .concat();
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("placed.jpg");
        std::fs::write(&photo, &source).unwrap();
        assert!(exif::read(&photo).unwrap().gps.is_some());

        let copy = dir.path().join("copy.jpg");
        std::fs::write(&copy, without_place(&photo).unwrap()).unwrap();
        let before = decode::read(&photo).unwrap();
        let after = decode::read(&copy).unwrap();
        assert_eq!(after.image, before.image, "the same pixels");
        assert_eq!(after.orientation, before.orientation);
        let read = exif::read(&copy).unwrap();
        assert_eq!(read.gps, None);
        assert_eq!(read.taken, exif::read(&photo).unwrap().taken);
        let xmp = String::from_utf8(after.xmp.unwrap()).unwrap();
        assert!(
            xmp.contains(r#"xmp:Rating="4""#) && !xmp.contains("GPS"),
            "{xmp}"
        );
        for gone in ["Camera:Motion", "Directory"] {
            assert!(!xmp.contains(gone), "a clip the copy does not hold: {xmp}");
        }
        let iptc = String::from_utf8_lossy(&after.iptc.unwrap()).into_owned();
        assert!(
            iptc.contains("Alps") && !iptc.contains("Grindelwald"),
            "{iptc:?}"
        );
        let bytes = std::fs::read(&copy).unwrap();
        // The scan's own data may spell anything, so only what stands before it is looked through.
        let scan = bytes.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        assert!(!bytes[..scan].windows(3).any(|w| w == b"GPS"));
        assert_eq!(
            bytes
                .windows(3)
                .filter(|w| w == &[0xFF, 0xD8, 0xFF])
                .count(),
            1
        );
        assert_eq!(
            std::fs::read(&photo).unwrap(),
            source,
            "the original as it was"
        );

        let png = dir.path().join("a.png");
        image::RgbImage::new(4, 4).save(&png).unwrap();
        assert!(matches!(without_place(&png), Err(Error::Encode(_))));
    }
}
