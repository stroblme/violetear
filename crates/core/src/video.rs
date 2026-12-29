//! When a video was filmed, and what its boxes say beside that for free, the camera, the size and
//! the place.
//!
//! MP4, MOV, M4V and 3GP are rows of ISO boxes, each a length, a kind and a body. The movie box
//! often comes last, after gigabytes of media, so a read seeks from box to box and takes in only
//! the few it needs. A box that does not fit the one around it ends the row it stands in, and what
//! was read before it holds.
//!
//! An MKV, a WebM and an AVI say it before their media, and nothing but the time is read of them.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, Offset, TimeDelta, TimeZone, Utc};
use roxmltree::Document;

use crate::motion::{box_at, bytes_at};
use crate::photo::Exif;

/// The seconds from 1904, which a movie box counts from, to 1970.
const SINCE_1904: i64 = 2_082_844_800;

/// The seconds from 1970 to 2001, which Matroska counts from.
const UNTIL_2001: i64 = 978_307_200;

/// The longest box taken in whole, where a camera's XML and a phone's keys hold a few kilobytes.
const LONGEST: u64 = 64 << 10;

/// The most boxes walked in a row, where a camera's file holds a few dozen, since a damaged one
/// may hold as many as an eighth of its bytes.
const MOST: usize = 1024;

/// What the video `file` says of itself, the default for one of no kind read here.
///
/// Its capture time is the local time it states, with its zone as an iPhone and a Sony camera
/// write one or without as an AVI does, else its movie box's creation time or a Matroska's date,
/// which count in UTC, on this machine's clock.
// ponytail: some cameras write their own clock there, which then moves by the zone, and nothing in
// the file tells them apart. digiKam takes it for the camera's clock unless the file names an
// Android version, so a list of makers is the upgrade, to suit both.
pub fn read(file: &mut (impl Read + Seek)) -> Exif {
    read_in(file, &Local)
}

/// [`read`] on a machine in `zone`.
fn read_in(file: &mut (impl Read + Seek), zone: &impl TimeZone) -> Exif {
    let mut out = Exif::default();
    let here = |made: DateTime<Utc>| {
        let made = made.with_timezone(zone);
        made.with_timezone(&made.offset().fix())
    };
    match bytes_at::<4>(file, 0) {
        Some([0x1A, 0x45, 0xDF, 0xA3]) => {
            let taken = matroska(file).map(here);
            out.taken = taken.map(|t| t.naive_local());
            out.zone = taken.map(|t| *t.offset());
            return out;
        }
        Some(riff) if &riff == b"RIFF" => {
            out.taken = avi(file);
            return out;
        }
        _ => {}
    }
    let size = file.seek(SeekFrom::End(0)).unwrap_or(0);
    let top = boxes(file, 0..size);
    let movie = match named(&top, b"moov") {
        Some(movie) => boxes(file, movie),
        None => Vec::new(),
    };
    for (kind, body) in &movie {
        let inner = match kind {
            b"trak" | b"udta" => boxes(file, body.clone()),
            _ => continue,
        };
        if let Some((width, height)) = named(&inner, b"tkhd").and_then(|b| shown(file, b))
            && out.width == 0
        {
            (out.width, out.height, out.orientation) = (width, height, 1);
        }
        // Its text follows its length and its language.
        if let Some(text) = named(&inner, b"\xa9xyz").and_then(|b| whole(file, b)) {
            out.gps = text.get(4..).and_then(place);
        }
    }
    let mut stated = None;
    for (_, body) in top.iter().chain(&movie).filter(|(kind, _)| kind == b"meta") {
        stated = stated.or(tagged(file, body.clone(), &mut out));
    }
    let taken = stated.or_else(|| Some(here(created(file, named(&movie, b"mvhd")?)?)));
    if let Some(taken) = taken {
        (out.taken, out.zone) = (Some(taken.naive_local()), Some(*taken.offset()));
    }
    out
}

/// When a Matroska, a WebM being one, says it was made, its `DateUTC` in nanoseconds since 2001
/// (RFC 9559), 0 being a clock never set. It stands in the segment's `Info`, before the first
/// cluster of media, where the walk ends.
fn matroska(file: &mut (impl Read + Seek)) -> Option<DateTime<Utc>> {
    const SEGMENT: u64 = 0x1853_8067;
    const INFO: u64 = 0x1549_A966;
    const DATE: u64 = 0x4461;
    const CLUSTER: u64 = 0x1F43_B675;
    let (mut at, mut end) = (0, u64::MAX);
    for _ in 0..MOST {
        if at >= end {
            break;
        }
        let (name, body) = element(file, at)?;
        at = match name {
            // A live stream's segment knows no length.
            SEGMENT => body.start,
            INFO => {
                end = body.end;
                body.start
            }
            DATE => {
                let since_2001 = i64::from_be_bytes(*whole(file, body)?.first_chunk()?);
                let seconds = since_2001.div_euclid(1_000_000_000) + UNTIL_2001;
                let made = DateTime::from_timestamp(seconds, 0).filter(likely);
                return made.filter(|_| since_2001 != 0);
            }
            CLUSTER => break,
            _ => body.end,
        };
    }
    None
}

/// The name of the EBML element at `at` and where its body lies, which may be past the end of
/// `file`.
fn element(file: &mut (impl Read + Seek), at: u64) -> Option<(u64, Range<u64>)> {
    file.seek(SeekFrom::Start(at)).ok()?;
    // A number whose first byte's leading zeros count the bytes after it, and its length. A name
    // keeps the bit that ends them.
    let mut number = |name: bool| {
        let mut next = || {
            let mut byte = [0];
            file.read_exact(&mut byte).ok().map(|()| byte[0])
        };
        let first = next()?;
        let more = Some(first.leading_zeros()).filter(|more| *more < 8)?;
        let start = if name { first } else { first & (0x7F >> more) };
        let value = (0..more).try_fold(u64::from(start), |v, _| Some(v << 8 | u64::from(next()?)));
        Some((value?, u64::from(more) + 1))
    };
    let ((name, a), (len, b)) = (number(true)?, number(false)?);
    let start = at + a + b;
    Some((name, start..start.checked_add(len)?))
}

/// The time an AVI's `IDIT` chunk states by the camera's own clock. It stands among the heads of
/// its streams or after them, before the list of its media, where the walk ends as FFmpeg's does.
fn avi(file: &mut (impl Read + Seek)) -> Option<NaiveDateTime> {
    let mut at = 12;
    for _ in 0..MOST {
        let [a, b, c, d, len @ ..] = bytes_at::<8>(file, at)?;
        let body = at + 8..at + 8 + u64::from(u32::from_le_bytes(len));
        at = match &[a, b, c, d] {
            b"IDIT" => return spelled(&String::from_utf8_lossy(&whole(file, body)?)),
            b"LIST" => match &bytes_at::<4>(file, body.start)? {
                b"hdrl" => body.start + 4,
                b"movi" => break,
                _ => body.end.next_multiple_of(2),
            },
            _ => body.end.next_multiple_of(2),
        };
    }
    None
}

/// A time in one of the spellings ExifTool's `RIFF.pm` (`ConvertRIFFDate`) knows of cameras.
fn spelled(text: &str) -> Option<NaiveDateTime> {
    const SPELLINGS: [&str; 6] = [
        // The standard's, as `Mon Mar 10 15:04:43 2003`.
        "%b %d %H:%M:%S %Y",
        // A Konica KD500Z's `2002-12-16  15:35:01`.
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        // A Casio QV-3EX's `2001/ 1/27  1:42PM` and an EX-Z30's `2005/11/28/ 09:19`.
        "%Y/%m/%d %I:%M%p",
        "%Y/%m/%d %H:%M",
        "%Y/%m/%d/ %H:%M",
    ];
    let text = text.split('\0').next()?.trim();
    // The day of the week, which a camera may get wrong and chrono would hold it to.
    let text = match text.split_once(' ') {
        Some((day, date)) if day.chars().all(|c| c.is_ascii_alphabetic()) => date,
        _ => text,
    };
    let time = (SPELLINGS.iter()).find_map(|s| NaiveDateTime::parse_from_str(text, s).ok());
    time.filter(|time| likely(&time.and_utc()))
}

/// The boxes in `within` by their kind and where their bodies lie, up to one that does not fit or
/// the first fragment of a movie in fragments, which hold its media alone, one behind the other.
pub(crate) fn boxes(
    file: &mut (impl Read + Seek),
    within: Range<u64>,
) -> Vec<([u8; 4], Range<u64>)> {
    let mut found = Vec::new();
    let mut at = within.start;
    while at < within.end
        && found.len() < MOST
        && let Some((kind, body)) = box_at(file, at)
        && body.end <= within.end
        && &kind != b"moof"
    {
        at = body.end;
        found.push((kind, body));
    }
    found
}

/// The body of the first of `boxes` of `kind`.
pub(crate) fn named(boxes: &[([u8; 4], Range<u64>)], kind: &[u8; 4]) -> Option<Range<u64>> {
    let (_, body) = boxes.iter().find(|(k, _)| k == kind)?;
    Some(body.clone())
}

/// The bytes of `body`, `None` for one longer than [`LONGEST`].
pub(crate) fn whole(file: &mut (impl Read + Seek), body: Range<u64>) -> Option<Vec<u8>> {
    let len = Some(body.end - body.start).filter(|len| *len <= LONGEST)?;
    let mut bytes = vec![0; len as usize];
    file.seek(SeekFrom::Start(body.start)).ok()?;
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// The size a track's head says its picture is shown at, turned as its matrix turns it, `None`
/// for a track without a picture. The head ends in both, whatever its version.
fn shown(file: &mut (impl Read + Seek), head: Range<u64>) -> Option<(u32, u32)> {
    let head = whole(file, head)?;
    let end = head.last_chunk::<44>()?;
    // Whole pixels, the upper half of a fixed-point number.
    let pixels = |at: usize| u32::from(u16::from_be_bytes([end[at], end[at + 1]]));
    let (width, height) = (pixels(36), pixels(40));
    let turned = end[..4] == [0; 4] && end[16..20] == [0; 4];
    match (width > 0 && height > 0, turned) {
        (false, _) => None,
        (_, true) => Some((height, width)),
        (_, false) => Some((width, height)),
    }
}

/// The creation time in the head of a movie, in 32 or 64 bits by its version.
fn created(file: &mut (impl Read + Seek), head: Range<u64>) -> Option<DateTime<Utc>> {
    let head = whole(file, head)?;
    let seconds = match head.first()? {
        1 => u64::from_be_bytes(*head.get(4..)?.first_chunk()?),
        _ => u32::from_be_bytes(*head.get(4..)?.first_chunk()?).into(),
    };
    let since_1970 = i64::try_from(seconds).ok()?.checked_sub(SINCE_1904)?;
    DateTime::from_timestamp(since_1970, 0).filter(likely)
}

/// Take the camera and the place that a box of metadata at `body` holds into `out`, and answer the
/// local time it states. An iPhone's and an Android's names its values by keys, and a Sony
/// camera's holds XML.
fn tagged(
    file: &mut (impl Read + Seek),
    body: Range<u64>,
    out: &mut Exif,
) -> Option<DateTime<FixedOffset>> {
    // QuickTime's holds its boxes at once, and MP4's after a version.
    let bare = bytes_at::<8>(file, body.start)?[4..] == *b"hdlr";
    let start = body.start + if bare { 0 } else { 4 };
    let inner = boxes(file, start..body.end);
    let mut stated = None;
    let mut take = |name: &str, value: &str| match name {
        "com.apple.quicktime.creationdate" | "CreationDate" => stated = local(value),
        "com.apple.quicktime.make" | "com.android.manufacturer" | "manufacturer" => {
            out.make = value.trim().to_string();
        }
        "com.apple.quicktime.model" | "com.android.model" | "modelName" => {
            out.model = value.trim().to_string();
        }
        "com.apple.quicktime.location.ISO6709" => out.gps = place(value.as_bytes()),
        _ => {}
    };
    if let Some(xml) = named(&inner, b"xml ").and_then(|b| whole(file, b)) {
        let text = String::from_utf8_lossy(xml.get(4..)?);
        let doc = Document::parse(text.trim_matches('\0')).ok()?;
        for node in doc.descendants() {
            match node.tag_name().name() {
                name @ "CreationDate" => take(name, node.attribute("value")?),
                "Device" => (node.attributes()).for_each(|a| take(a.name(), a.value())),
                _ => {}
            }
        }
    }
    if let (Some(keys), Some(values)) = (named(&inner, b"keys"), named(&inner, b"ilst")) {
        // Each key is laid out as a box, after a version and their count, and each value's box is
        // called by the number of its key, from 1.
        let keys = boxes(file, keys.start + 8..keys.end);
        for (number, value) in boxes(file, values) {
            let key = (u32::from_be_bytes(number) as usize).checked_sub(1);
            let data = named(&boxes(file, value), b"data").and_then(|b| whole(file, b));
            if let Some((_, name)) = key.and_then(|key| keys.get(key))
                && let Some(name) = whole(file, name.clone())
                // After its type and its language.
                && let Some(value) = data.as_ref().and_then(|data| data.get(8..))
            {
                take(
                    &String::from_utf8_lossy(&name),
                    &String::from_utf8_lossy(value),
                );
            }
        }
    }
    stated
}

/// A local time with its zone, as an iPhone's `2025-08-03T08:43:56+0200` or a Sony camera's
/// `2025-08-03T08:43:56+02:00`.
fn local(text: &str) -> Option<DateTime<FixedOffset>> {
    let time = DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%z")
        .or_else(|_| DateTime::parse_from_rfc3339(text));
    time.ok().filter(|time| likely(&time.to_utc()))
}

/// Whether a video may have been filmed at `time`, which rules out a clock never set, as 0 is.
fn likely(time: &DateTime<Utc>) -> bool {
    // 1990.
    time.timestamp() >= 631_152_000 && *time <= Utc::now() + TimeDelta::days(1)
}

/// Latitude and longitude in ISO 6709's decimal degrees, as `+46.5742+008.0131/`.
fn place(text: &[u8]) -> Option<(f64, f64)> {
    let text = std::str::from_utf8(text).ok()?;
    let lon = 1 + text.get(1..)?.find(['+', '-'])?;
    let end = (text[lon + 1..].find(['+', '-', '/'])).map_or(text.len(), |at| lon + 1 + at);
    let (lat, lon): (f64, f64) = (text[..lon].parse().ok()?, text[lon..end].parse().ok()?);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::boxed;
    use crate::testing::{avi, mkv, mp4};
    use std::io::Cursor;

    /// 2025-08-03 06:43:56 UTC as a movie box counts it.
    const FILMED: u32 = 3_837_048_236;

    /// What `video` says on a machine an hour east of UTC, its time with its zone apart.
    fn said(video: Vec<u8>) -> (String, Exif) {
        let read = read_in(
            &mut Cursor::new(video),
            &FixedOffset::east_opt(3600).unwrap(),
        );
        let time = (read.taken.zip(read.zone)).map(|(t, zone)| format!("{t} {zone}"));
        (time.unwrap_or_default(), read)
    }

    /// A box of metadata whose `values` stand under their keys, after a version where `mp4`.
    fn keyed(mp4: bool, values: &[(&str, &str)]) -> Vec<u8> {
        let keys = values
            .iter()
            .map(|(key, _)| boxed(b"mdta", &[key.as_bytes()]));
        let count = (values.len() as u32).to_be_bytes();
        let items = values.iter().enumerate().map(|(i, (_, value))| {
            let data = boxed(b"data", &[&[0, 0, 0, 1, 0, 0, 0, 0], value.as_bytes()]);
            boxed(&(i as u32 + 1).to_be_bytes(), &[&data])
        });
        let version: &[u8] = if mp4 { &[0; 4] } else { &[] };
        let (keys, items) = (keys.collect::<Vec<_>>().concat(), items.collect::<Vec<_>>());
        boxed(
            b"meta",
            &[
                version,
                &boxed(b"hdlr", &[&[0; 8], b"mdta", &[0; 13]]),
                &boxed(b"keys", &[&[0; 4], &count, &keys]),
                &boxed(b"ilst", &[&items.concat()]),
            ],
        )
    }

    /// The XML a Sony camera puts in a box of its own beside the movie's.
    fn sony(date: &str) -> Vec<u8> {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.00"><Duration value="100"/><CreationDate value="{date}"/><Device manufacturer="Sony" modelName="ILCE-7CM2" serialNo="1"/></NonRealTimeMeta>"#
        );
        boxed(
            b"meta",
            &[
                &[0; 4],
                &boxed(b"hdlr", &[&[0; 8], b"nrtm", &[0; 13]]),
                &boxed(b"xml ", &[&[0; 4], xml.as_bytes(), &[0]]),
            ],
        )
    }

    #[test]
    fn the_time_a_video_states_goes_before_its_movie_boxs() {
        let (time, read) = said(mp4(FILMED, &[]));
        assert_eq!(time, "2025-08-03 07:43:56 +01:00");
        assert_eq!((read.camera().as_str(), read.gps), ("", None));

        let iphone = |mp4, date| {
            let named = [
                ("com.apple.quicktime.make", "Apple"),
                ("com.apple.quicktime.creationdate", date),
                ("com.apple.quicktime.model", "iPhone 15"),
                (
                    "com.apple.quicktime.location.ISO6709",
                    "+46.5742-008.0131+812.5/",
                ),
            ];
            keyed(mp4, &named)
        };
        for box_of_mp4 in [false, true] {
            let meta = iphone(box_of_mp4, "2025-08-03T08:43:56+0200");
            let (time, read) = said(mp4(0, &[meta]));
            assert_eq!(time, "2025-08-03 08:43:56 +02:00", "{box_of_mp4}");
            assert_eq!(read.camera(), "Apple iPhone 15");
            assert_eq!(read.gps, Some((46.5742, -8.0131)));
        }
        let unlikely = iphone(true, "1970-01-01T00:00:00+0000");
        let (time, _) = said(mp4(FILMED, &[unlikely]));
        assert_eq!(time, "2025-08-03 07:43:56 +01:00");

        for (date, wanted) in [
            ("2025-08-03T08:43:56+02:00", "2025-08-03 08:43:56 +02:00"),
            ("2025-08-03T06:43:56Z", "2025-08-03 06:43:56 +00:00"),
        ] {
            let (time, read) = said([mp4(FILMED, &[]), sony(date)].concat());
            assert_eq!(time, wanted);
            assert_eq!(read.camera(), "Sony ILCE-7CM2");
        }
    }

    #[test]
    fn a_clock_never_set_and_one_ahead_are_no_time() {
        let next_week = Utc::now().timestamp() + SINCE_1904 + 7 * 24 * 60 * 60;
        // The last second of 1989.
        for created in [0, 1, 2_713_996_799, next_week as u32, u32::MAX] {
            assert_eq!(said(mp4(created, &[])).0, "", "{created}");
        }
        assert_ne!(said(mp4(2_713_996_800, &[])).0, "");
    }

    /// 2025-08-03 06:43:56 UTC as Matroska counts it.
    const MADE: i64 = 775_896_236_000_000_000;

    #[test]
    fn a_matroskas_date_is_put_on_this_machines_clock() {
        assert_eq!(said(mkv(MADE)).0, "2025-08-03 07:43:56 +01:00");
        for never in [0, i64::MIN, i64::MAX, -UNTIL_2001 * 1_000_000_000] {
            assert_eq!(said(mkv(never)).0, "", "{never}");
        }
        let whole = mkv(MADE);
        let info = whole.windows(4).position(|w| w == [0x15, 0x49, 0xA9, 0x66]);
        let info = info.unwrap();
        for cut in 0..whole.len() {
            let read = read_in(&mut Cursor::new(&whole[..cut]), &Utc);
            assert!(read.taken.is_none() || cut > info + 16, "{cut}");
        }
        // Without its `Info` it says none, and the walk ends at the media.
        let media = [&whole[..info], &whole[whole.len() - 9..], &whole[info..]].concat();
        assert_eq!(said(media).0, "");
    }

    #[test]
    fn an_avis_time_is_the_cameras_own_clock_in_every_spelling() {
        for (spelling, wanted) in [
            ("Mon Mar 10 15:04:43 2003\n\0", "2003-03-10 15:04:43"),
            ("FRI AUG  5 05:04:43 2005", "2005-08-05 05:04:43"),
            ("2002-12-16  15:35:01\0\0", "2002-12-16 15:35:01"),
            ("2010/04/02 12:07:08", "2010-04-02 12:07:08"),
            ("2001/ 1/27  1:42PM", "2001-01-27 13:42:00"),
            ("2001/ 1/27 12:42AM", "2001-01-27 00:42:00"),
            ("2005/11/28/ 09:19", "2005-11-28 09:19:00"),
            ("1970/01/01 00:00:00", ""),
            ("Mon Foo 10 15:04:43 2003", ""),
            ("\u{e9}\u{e9}", ""),
            ("", ""),
        ] {
            let read = read_in(&mut Cursor::new(avi(spelling)), &Utc);
            let time = read.taken.map(|t| t.to_string()).unwrap_or_default();
            assert_eq!((time.as_str(), read.zone), (wanted, None), "{spelling}");
        }
        let whole = avi("Mon Mar 10 15:04:43 2003");
        for cut in 0..whole.len() {
            read_in(&mut Cursor::new(&whole[..cut]), &Utc);
        }
    }

    /// What a box says of its own length is held to the box around it, and none is read into a
    /// second time, so neither a cut nor a damaged file takes long or panics.
    #[test]
    fn a_cut_or_damaged_video_says_what_was_read_before_it_broke() {
        let whole = mp4(FILMED, &[]);
        let read = |video: Vec<u8>| read_in(&mut Cursor::new(video), &Utc);
        let movie = whole.windows(4).position(|w| w == b"moov").unwrap() - 4;
        for cut in [0, 7, 40, movie, movie + 60, whole.len() - 1] {
            assert_eq!(read(whole[..cut].to_vec()), Exif::default(), "{cut}");
        }
        for (at, length) in [(movie, 0u32), (movie, 7), (movie, u32::MAX), (movie + 8, 1)] {
            let mut broken = whole.clone();
            broken[at..at + 4].copy_from_slice(&length.to_be_bytes());
            assert_eq!(read(broken).taken, None, "{length} at {at}");
        }
        // A track that says it is longer than the movie ends it after its head.
        let mut broken = whole.clone();
        broken[movie + 116..movie + 120].copy_from_slice(&u32::MAX.to_be_bytes());
        let read = read(broken);
        assert!(read.taken.is_some() && read.width == 0);
    }

    #[test]
    fn a_place_is_read_in_degrees_alone() {
        assert_eq!(place(b"-46.5742-008.0131/"), Some((-46.5742, -8.0131)));
        assert_eq!(place(b"+46.5+008.25"), Some((46.5, 8.25)));
        for no in [
            "",
            "+",
            "+46.5",
            "+4634.4+00800.8/",
            "+nan+nan/",
            "\u{e9}+1+1",
        ] {
            assert_eq!(place(no.as_bytes()), None, "{no}");
        }
    }
}
