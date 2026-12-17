//! What the tests of colibri-api, colibri-dav and colibri-cli share, and the drills a RAW, behind
//! the `test-support` feature their dev-dependencies and the drills' build turn on, so a shipped
//! build leaves it out.

use std::io::Write;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::Event;

/// The generated library in `library`, which has to be inside `/tmp`, a copy of the one `make
/// test` names in `$COLIBRI_TEST_LIBRARY`. Without one it says on stderr that the calling test
/// skips and answers `false`, since a plain `cargo test` running the generator in a debug build
/// took 43.5 s for colibri-cli's tests after a core change.
pub fn generate(library: &Path) -> bool {
    let Some(made) = std::env::var_os("COLIBRI_TEST_LIBRARY") else {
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

/// The next event `wanted` takes, within ten seconds.
pub fn wait(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(10);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if wanted(&event) => return event,
            Ok(_) => {}
            Err(e) => panic!("no such event: {e}"),
        }
    }
    panic!("no such event in ten seconds")
}

/// A minimal DNG of `preview`, a baseline JPEG, which it holds as its preview the way Adobe's
/// converter writes one, in a sub-directory beside an 8 × 8 linear raw, with `orientation` and the
/// generator's Canon EOS R6 at `taken` (`YYYY:MM:DD HH:MM:SS`) as its EXIF. A real RAW is tens of
/// megabytes, too large to commit or generate.
pub fn dng(preview: &[u8], orientation: u16, taken: &str) -> Vec<u8> {
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(preview))
        .with_guessed_format()
        .and_then(|r| r.into_dimensions().map_err(std::io::Error::other))
        .expect("a JPEG");
    let mut out = b"II*\0\0\0\0\0".to_vec();
    let raw = out.len() as u32;
    out.extend([0; 8 * 8 * 3 * 2]);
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
            long(0x0100, width),
            long(0x0101, height),
            short(0x0102, &[8, 8, 8]),
            // JPEG in YCbCr.
            short(0x0103, &[7]),
            short(0x0106, &[6]),
            long(0x0111, jpeg),
            short(0x0115, &[3]),
            long(0x0116, height),
            long(0x0117, preview.len() as u32),
        ],
    );
    let main = ifd(
        &mut out,
        vec![
            long(0x00FE, 0),
            long(0x0100, 8),
            long(0x0101, 8),
            short(0x0102, &[16, 16, 16]),
            short(0x0103, &[1]),
            // LinearRaw, which needs no colour filter pattern.
            short(0x0106, &[34892]),
            ascii(0x010F, "Canon"),
            ascii(0x0110, "Canon EOS R6"),
            long(0x0111, raw),
            short(0x0112, &[orientation]),
            short(0x0115, &[3]),
            long(0x0116, 8),
            long(0x0117, 8 * 8 * 3 * 2),
            long(0x014A, shown),
            long(0x8769, exif),
            // DNGVersion 1.4.
            (0xC612, 1, 4, vec![1, 4, 0, 0]),
        ],
    );
    out[4..8].copy_from_slice(&main.to_le_bytes());
    out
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
