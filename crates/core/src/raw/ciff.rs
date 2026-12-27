//! What a Canon CRW says of its shot, in the records of its CIFF heap, of which rawler reads the
//! camera's name alone. ExifTool's tables `CanonRaw` and `Canon` say what they hold.

use rawler::exif::Exif;
use rawler::formats::tiff::Rational;

/// The capture time, the turn and the exposure of the CRW `file`, none of what it does not say.
pub(super) fn exif(file: &[u8]) -> Exif {
    let heap = long(file, 2).and_then(|start| file.get(start as usize..));
    let heap = heap.unwrap_or_default();
    let short = |kind, i: usize| {
        let bytes = record(heap, kind, 0)?.get(2 * i..)?.first_chunk()?;
        Some(i16::from_le_bytes(*bytes))
    };
    // A camera that does not know writes 0, and one whose lens tells no aperture the least there is.
    let shot = |i| short(0x102A, i).filter(|v| ![0, i16::MIN].contains(v));
    let taken = record(heap, 0x180E, 0).and_then(|time| long(time, 0));
    let taken = taken.and_then(|t| chrono::DateTime::from_timestamp(t.into(), 0).filter(|_| t > 0));
    let turned = record(heap, 0x1810, 0).and_then(|image| long(image, 12));
    let aperture = shot(21).map(|v| 2f32.powf(ev(v) / 2.0));
    let exposure = shot(22).map(|v| 2f32.powf(-ev(v)));
    let sensitivity = shot(2).map(|v| ev(v) + short(0x102A, 1).map_or(0.0, ev));
    let real = |n: f32, d| Rational { n: n as u32, d };
    Exif {
        date_time_original: taken.map(|t| t.format("%Y:%m:%d %H:%M:%S").to_string()),
        orientation: turned.map(|degrees| match degrees {
            90 => 6,
            180 => 3,
            270 => 8,
            _ => 1,
        }),
        // As a camera names them, by two digits and as one over a whole number.
        fnumber: aperture.map(|f| match f < 9.95 {
            true => real((f * 10.0).round(), 10),
            false => real(f.round(), 1),
        }),
        exposure_time: exposure.map(|s| match s < 0.3 {
            true => Rational {
                n: 1,
                d: (1.0 / s).round() as u32,
            },
            false => real((s * 10.0).round(), 10),
        }),
        iso_speed_ratings: sensitivity.map(|v| (100.0 * 2f32.powf(v - 5.0)).round() as u16),
        // Counted in parts of a millimetre, of which another record says how many there are.
        focal_length: short(0x1029, 1).filter(|&v| v > 0).map(|v| {
            let parts = short(0x102D, 25).filter(|&parts| parts > 0);
            real(v.into(), parts.unwrap_or(1) as u32)
        }),
        ..Exif::default()
    }
}

/// The record `kind` in `heap`, or in a heap that is a record of it, as deep as rawler looks.
///
/// A heap ends in where its directory starts, which counts its records and names each in ten
/// bytes, its kind, its length and where it lies, or its eight bytes themselves.
fn record(heap: &[u8], kind: u16, depth: u8) -> Option<&[u8]> {
    let directory = heap.get(long(heap, heap.len().checked_sub(4)?)? as usize..)?;
    let (&count, entries) = directory.split_first_chunk()?;
    let count = u16::from_le_bytes(count).into();
    entries
        .as_chunks::<10>()
        .0
        .iter()
        .take(count)
        .find_map(|entry| {
            let own = u16::from_le_bytes([entry[0], entry[1]]);
            let data = match own & 0xC000 {
                0 => heap
                    .get(long(entry, 6)? as usize..)?
                    .get(..long(entry, 2)? as usize)?,
                _ => &entry[2..],
            };
            match own & 0x3800 {
                0x2800 | 0x3000 if depth < 10 => record(data, kind, depth + 1),
                _ => (own & 0x3FFF == kind).then_some(data),
            }
        })
}

fn long(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// Canon's count of 1/32 EV, whose thirds are 12 and 20 of them.
fn ev(v: i16) -> f32 {
    let (whole, part) = (v.abs() & !31, v.abs() & 31);
    let part = match part {
        12 => 32.0 / 3.0,
        20 => 64.0 / 3.0,
        part => f32::from(part),
    };
    f32::from(v.signum()) * (f32::from(whole) + part) / 32.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A heap of `records`, each a kind and its bytes, those of eight within its directory.
    fn heap(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let (mut heap, mut directory) = (Vec::new(), (records.len() as u16).to_le_bytes().to_vec());
        for (kind, data) in records {
            if data.len() == 8 {
                directory.extend([&(kind | 0x4000).to_le_bytes()[..], data].concat());
            } else {
                let [len, at] = [data.len(), heap.len()].map(|v| (v as u32).to_le_bytes());
                directory.extend([&kind.to_le_bytes()[..], &len, &at].concat());
                heap.extend(data);
            }
        }
        let at = (heap.len() as u32).to_le_bytes();
        [heap, directory, at.to_vec()].concat()
    }

    /// A 300D's records, whose values exiv2 reads as F14, 1/81 s, ISO 100, 70 mm and turned by 270°.
    #[test]
    fn a_crws_records_say_when_and_how_it_was_shot() {
        let shorts = |values: &[i16]| values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut shot = [0i16; 33];
        (shot[2], shot[21], shot[22]) = (160, 244, 204);
        let mut settings = [0i16; 46];
        settings[25] = 1;
        let image = [3072, 2048, 0x3F80_0000, 270, 12, 36, 1u32];
        let camera = heap(&[
            (0x102A, shorts(&shot)),
            (0x102D, shorts(&settings)),
            (0x1029, shorts(&[0, 70, 914, 610])),
        ]);
        let shown = heap(&[
            (0x1810, image.iter().flat_map(|v| v.to_le_bytes()).collect()),
            (
                0x180E,
                [1_083_408_238u32, 0, 0].map(u32::to_le_bytes).concat(),
            ),
        ]);
        let file = heap(&[(0x300A, heap(&[(0x300B, camera), (0x2807, shown)]))]);
        let file = [&b"II\x1a\0\0\0HEAPCCDR"[..], &[0; 12], &file].concat();
        let exif = exif(&file);
        assert_eq!(
            exif.date_time_original.as_deref(),
            Some("2004:05:01 10:43:58")
        );
        assert_eq!(
            (exif.orientation, exif.iso_speed_ratings),
            (Some(8), Some(100))
        );
        let real = |r: Option<Rational>| r.map(|r| (r.n, r.d));
        assert_eq!(real(exif.fnumber), Some((14, 1)));
        assert_eq!(real(exif.exposure_time), Some((1, 81)));
        assert_eq!(real(exif.focal_length), Some((70, 1)));
        assert_eq!(super::exif(&file[..20]), Exif::default(), "cut short");
    }
}
