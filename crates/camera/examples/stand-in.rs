//! A camera to connect an app to where there is none: the fake camera behind an SSH server as a
//! camera with Access Authen. on runs one, on 127.0.0.1 alone, which an Android emulator reaches at
//! 10.0.2.2. It has a live view, takes settings, shoots the photos given in turn and holds them on
//! its card as RAW+JPEG pairs of the last days, the RAW being the same bytes under its name, and each
//! third as a RAW alone. Each photo of the card says in its EXIF when it was taken there, where the
//! one given has a date, so no two are the same and a library knows those it has.
//!
//! `cargo run -p colibri-camera --example stand-in -- <port> <photo.jpg>…`. It prints the user, the
//! password and the key's fingerprint, and takes these on its stdin, a line each, until it is
//! killed.
//!
//! - `press` fires its own shutter, `raw on` saves a RAW without a byte beside each JPEG, and
//!   `press raw` saves such a RAW alone
//! - `ISO 400` turns a dial, as do `Shutter`, `Aperture`, `Exposure` and `Focus`, each by the
//!   camera's own number, as 560 for f/5.6 and 65736 for 1/200
//! - `ftp on` locks the card as FTP Transfer does while it is on, until `ftp off`
//! - `password <new>` takes that one alone, so the one the app keeps is refused
//! - `key` offers another key, as a camera that was reset does
//! - `silent on` answers nothing while its connections stay up, until `silent off`
//! - `hang up` closes every connection and takes new ones

use chrono::DateTime;
use colibri_camera::card::{self, File, Kind, Shot, Slot};
use colibri_camera::stand_in::{PASSWORD, StandIn, USER};
use colibri_camera::{Fake, SETTINGS, ssh};

/// 2026-12-24 08:00 in UTC, when the card's newest shot was taken, and the time between two.
const NEWEST: u64 = 1_798_099_200_000;
const APART: u64 = 7 * 60 * 60 * 1000;
/// How many shots the card holds at least.
const SHOTS: usize = 12;
/// The most bytes of a photo, which is its own small preview, and those are taken up to this.
const LARGEST: usize = 2 << 20;
/// The setting that says whether the card can be read.
const READABLE: u16 = 0xd1d4;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok());
    let photos: Vec<Vec<u8>> = args.map(std::fs::read).collect::<Result<_, _>>()?;
    let (Some(port), false) = (port, photos.is_empty()) else {
        return Err("usage: stand-in <port> <photo.jpg>…".into());
    };
    if photos.iter().any(|photo| photo.len() > LARGEST) {
        return Err("a photo has to be of 2 MiB at most, as it is its own small preview".into());
    }
    let count = photos.len().max(SHOTS);
    let photos: Vec<(u64, Vec<u8>)> = (photos.iter().cycle().take(count).enumerate())
        .map(|(i, photo)| {
            let taken = NEWEST - (count - 1 - i) as u64 * APART;
            (taken, dated(photo.clone(), taken))
        })
        .collect();
    let card = photos
        .iter()
        .zip(1..)
        .map(|((taken, photo), number)| shot(number, *taken, photo));
    let card = card.collect();
    let fake = Fake::of(photos.into_iter().map(|(_, photo)| photo).collect());
    fake.card(card);
    let mut camera = StandIn::start(fake.clone(), port)?;
    println!(
        "a camera at {}, user {USER}, password {PASSWORD}",
        camera.addr
    );
    say_key(&camera);
    for line in std::io::stdin().lines() {
        let line = line?;
        let words: Vec<&str> = line.split_whitespace().collect();
        let dial = |name: &str| SETTINGS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name));
        match words[..] {
            ["press"] => fake.press(),
            ["press", "raw"] => fake.press_raw(),
            ["raw", on @ ("on" | "off")] => fake.raw(on == "on"),
            ["ftp", on @ ("on" | "off")] => fake.change(READABLE, (on == "off").into()),
            ["password", new] => camera.password(new),
            ["key"] => {
                camera.new_key();
                say_key(&camera);
            }
            ["silent", on @ ("on" | "off")] => camera.silence(on == "on"),
            ["hang", "up"] => camera.hang_up(),
            [name, value] if let (Some(&(code, _)), Ok(value)) = (dial(name), value.parse()) => {
                fake.change(code, value);
            }
            _ => {
                println!("not understood: {line}");
                continue;
            }
        }
        println!("done: {line}");
    }
    // Whoever started it with nothing to say wants the camera all the same.
    loop {
        std::thread::park();
    }
}

fn say_key(camera: &StandIn) {
    let fingerprint = ssh::fingerprint(&camera.key()).unwrap_or_default();
    println!("its key has the fingerprint {fingerprint}");
}

/// `photo` with every date its EXIF holds, as `2026:12:24 08:00:00`, saying `taken`.
fn dated(mut photo: Vec<u8>, taken: u64) -> Vec<u8> {
    let taken = DateTime::from_timestamp_millis(taken as i64).unwrap_or_default();
    let taken = taken.format("%Y:%m:%d %H:%M:%S").to_string();
    let shape = |b: &u8| if b.is_ascii_digit() { b'0' } else { *b };
    for at in 0..photo.len().saturating_sub(taken.len()) {
        let text = &mut photo[at..at + taken.len()];
        if text.iter().map(shape).eq(*b"0000:00:00 00:00:00") {
            text.copy_from_slice(taken.as_bytes());
        }
    }
    photo
}

/// The card's shot of this number, whose files are as long as `photo`.
fn shot(number: u32, taken: u64, photo: &[u8]) -> Shot {
    let file = |((ext, format), id): ((&str, u32), u16)| File {
        id,
        name: format!("DSC{number:05}.{ext}"),
        format,
        size: photo.len() as u64,
        pixels: None,
    };
    let mut files = vec![("ARW", card::ARW)];
    if !number.is_multiple_of(3) {
        files.insert(0, ("JPG", card::JPEG));
    }
    Shot {
        slot: Slot::One,
        id: number,
        kind: Kind::Still,
        created: taken,
        changed: taken,
        taken,
        rating: 0,
        protected: false,
        files: files.into_iter().zip(1..).map(file).collect(),
    }
}
