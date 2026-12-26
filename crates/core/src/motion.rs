//! A motion photo's clip, the few seconds of video a phone puts behind the still in the photo's own
//! file, as Android's Motion Photo format 1.0 and the `MicroVideo` before it say.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use roxmltree::{Document, Node};

const CAMERA: &str = "http://ns.google.com/photos/1.0/camera/";
const ITEM: &str = "http://ns.google.com/photos/1.0/container/item/";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// Which bytes of `photo`, a JPEG or a HEIF, are its clip, a video file of its own, or `None` for a
/// still alone. What the file says of the clip has to lie in it and to start as a video does, since
/// an editor may have kept the words and dropped the clip.
pub fn clip(photo: &mut (impl Read + Seek)) -> Option<Range<u64>> {
    let size = photo.seek(SeekFrom::End(0)).ok()?;
    let clip = match &bytes_at::<4>(photo, 0)?[..2] {
        [0xFF, 0xD8] => size.checked_sub(length(&packet(photo)?)?)?..size,
        _ => boxed(photo)?,
    };
    let video = clip.start > 0 && clip.end <= size;
    (video && &bytes_at::<8>(photo, clip.start)?[4..] == b"ftyp").then_some(clip)
}

pub(crate) fn bytes_at<const N: usize>(file: &mut (impl Read + Seek), at: u64) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// The XMP packet of a JPEG, which stands before its picture.
fn packet(jpeg: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut at = 2;
    loop {
        let [0xFF, marker, high, low] = bytes_at(jpeg, at)? else {
            return None;
        };
        let len = u16::from_be_bytes([high, low]);
        if marker == 0xDA {
            return None;
        }
        if marker == 0xE1 {
            let mut data = vec![0; usize::from(len).checked_sub(2)?];
            jpeg.read_exact(&mut data).ok()?;
            if let Some(xmp) = data.strip_prefix(XMP) {
                return Some(xmp.to_vec());
            }
        }
        at += 2 + u64::from(len);
    }
}

/// How long `xmp` says the clip is, which ends its file in both formats.
fn length(xmp: &[u8]) -> Option<u64> {
    let doc = Document::parse(std::str::from_utf8(xmp).ok()?).ok()?;
    let camera = |name| doc.descendants().find_map(|node| said(node, CAMERA, name));
    let length = if camera("MotionPhoto") == Some("1") {
        let clip =
            (doc.descendants()).find(|&n| said(n, ITEM, "Semantic") == Some("MotionPhoto"))?;
        said(clip, ITEM, "Length")
    } else if camera("MicroVideo") == Some("1") {
        camera("MicroVideoOffset")
    } else {
        None
    };
    length?.parse().ok()
}

/// What `node` says as `name`, a property being an attribute or an element.
fn said<'a>(node: Node<'a, '_>, ns: &str, name: &str) -> Option<&'a str> {
    let element = || node.children().find(|c| c.has_tag_name((ns, name)))?.text();
    (node.attribute((ns, name)).or_else(element)).map(str::trim)
}

/// What the `mpvd` box of a HEIF holds, one of those the file is a row of.
fn boxed(heif: &mut (impl Read + Seek)) -> Option<Range<u64>> {
    let mut at = 0;
    loop {
        let (kind, body) = box_at(heif, at)?;
        if &kind == b"mpvd" {
            return Some(body);
        }
        at = body.end;
    }
}

/// The kind of the ISO box at `at` and where its body lies, which may be past the end of `file`.
/// `None` where no box starts or it says it is shorter than its own head.
pub(crate) fn box_at(file: &mut (impl Read + Seek), at: u64) -> Option<([u8; 4], Range<u64>)> {
    let [a, b, c, d, kind @ ..] = bytes_at::<8>(file, at)?;
    let (head, len) = match u32::from_be_bytes([a, b, c, d]) {
        1 => (16, u64::from_be_bytes(bytes_at(file, at + 8)?)),
        len => (8, u64::from(len)),
    };
    let end = at.checked_add(len).filter(|_| len >= head)?;
    Some((kind, at + head..end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const CLIP: &[u8] = b"\0\0\0\x0cftypisom and its frames";

    /// A JPEG whose XMP says `says`, with `behind` after its picture.
    fn jpeg(says: &str, behind: &[u8]) -> Vec<u8> {
        let xmp = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:Camera="{CAMERA}" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="{ITEM}" {says}</rdf:Description></rdf:RDF></x:xmpmeta>"#
        );
        let segment = |data: &[u8]| {
            let len = (data.len() as u16 + 2).to_be_bytes();
            [&[0xFF, 0xE1], &len[..], data].concat()
        };
        [
            &[0xFF, 0xD8],
            &segment(b"Exif\0\0II*\0")[..],
            &segment(&[XMP, xmp.as_bytes()].concat()),
            &[0xFF, 0xDA, 0, 2, 1, 2, 3, 0xFF, 0xD9],
            behind,
        ]
        .concat()
    }

    /// Format 1.0 as phones write it, a gain map before the clip.
    fn motion(on: u8, length: impl std::fmt::Display) -> String {
        format!(
            r#"Camera:MotionPhoto="{on}" Camera:MotionPhotoVersion="1"><Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary" Item:Length="0" Item:Padding="0"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="image/jpeg" Item:Semantic="GainMap" Item:Length="4"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="{length}"/></rdf:li></rdf:Seq></Container:Directory>"#
        )
    }

    fn found(photo: &[u8]) -> Option<&[u8]> {
        let clip = clip(&mut Cursor::new(photo))?;
        Some(&photo[clip.start as usize..clip.end as usize])
    }

    #[test]
    fn a_clip_is_found_behind_the_still_in_every_format() {
        let behind = [b"gain", CLIP].concat();
        let len = CLIP.len();
        assert_eq!(found(&jpeg(&motion(1, len), &behind)), Some(CLIP));
        let elements = format!(
            "><Camera:MicroVideo>1</Camera:MicroVideo><Camera:MicroVideoOffset>{len}</Camera:MicroVideoOffset>"
        );
        assert_eq!(found(&jpeg(&elements, CLIP)), Some(CLIP));

        let boxed = |kind: &[u8], data: &[u8]| {
            [&(data.len() as u32 + 8).to_be_bytes(), kind, data].concat()
        };
        let large = [
            &1u32.to_be_bytes()[..],
            b"mdat",
            &20u64.to_be_bytes(),
            b"heif",
        ]
        .concat();
        let heif = [boxed(b"ftyp", b"heic"), large, boxed(b"mpvd", CLIP)].concat();
        assert_eq!(found(&heif), Some(CLIP));
    }

    #[test]
    fn what_a_file_says_of_a_clip_it_does_not_hold_is_no_clip() {
        let len = CLIP.len();
        for (photo, why) in [
            (jpeg(&motion(0, len), CLIP), "it says it is no motion photo"),
            (jpeg(&motion(1, len), b""), "an editor dropped the clip"),
            (jpeg(&motion(1, len - 1), CLIP), "no video starts there"),
            (jpeg(&motion(1, 0), CLIP), "empty"),
            (jpeg(&motion(1, u64::MAX), CLIP), "longer than the file"),
            (jpeg(&motion(1, "-9"), CLIP), "no length"),
            (jpeg(">", CLIP), "nothing says so"),
            (
                b"\0\0\0\x08ftyp\0\0\0\xffmpvd".to_vec(),
                "a box past the end",
            ),
            (
                b"\0\0\0\x01ftyp\xff\xff\xff\xff\xff\xff\xff\xff".to_vec(),
                "a box of any size",
            ),
            (b"\0\0\0\0ftyp".to_vec(), "a box of no size"),
            (CLIP.to_vec(), "a video alone"),
            (vec![0xFF, 0xD8, 0xFF, 0xE1, 0, 0], "a segment of no size"),
            (Vec::new(), "nothing"),
        ] {
            assert_eq!(clip(&mut Cursor::new(photo)), None, "{why}");
        }
    }
}
