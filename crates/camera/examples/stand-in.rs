//! A camera to connect an app to where there is none: the fake camera behind an SSH server as a
//! camera with Access Authen. on runs one, on 127.0.0.1 alone, which an Android emulator reaches at
//! 10.0.2.2. It has a live view, takes settings, shoots the photos given in turn and holds them on
//! its card as RAW+JPEG pairs of the last days, the RAW being the same bytes under its name.
//!
//! `cargo run -p colibri-camera --example stand-in -- <port> <photo.jpg>…`. It prints the user, the
//! password and the key's fingerprint, and takes these on its stdin, a line each, until it is
//! killed.
//!
//! - `press` fires its own shutter, `raw on` saves a RAW without a byte beside each JPEG, and
//!   `press raw` saves such a RAW alone
//! - `ISO 400` turns a dial, as do `Shutter`, `Aperture`, `Exposure` and `Focus`, each by the
//!   camera's own number, as 560 for f/5.6 and 65736 for 1/200
//! - `password <new>` takes that one alone, so the one the app keeps is refused
//! - `key` offers another key, as a camera that was reset does
//! - `silent on` answers nothing while its connections stay up, until `silent off`
//! - `hang up` closes every connection and takes new ones

use colibri_camera::card::{self, File, Kind, Shot, Slot};
use colibri_camera::stand_in::{PASSWORD, StandIn, USER};
use colibri_camera::{Fake, SETTINGS, ssh};

/// 2026-12-24 08:00 in UTC, when the card's newest shot was taken, and the time between two.
const NEWEST: u64 = 1_798_099_200_000;
const APART: u64 = 7 * 60 * 60 * 1000;
/// How many shots the card holds at least.
const SHOTS: usize = 12;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok());
    let photos: Vec<Vec<u8>> = args.map(std::fs::read).collect::<Result<_, _>>()?;
    let (Some(port), false) = (port, photos.is_empty()) else {
        return Err("usage: stand-in <port> <photo.jpg>…".into());
    };
    let sizes: Vec<u64> = photos.iter().map(|photo| photo.len() as u64).collect();
    let fake = Fake::of(photos);
    fake.card(card(&sizes));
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

/// The card's shots, the oldest first, whose files are as long as the photos they are, `sizes`.
fn card(sizes: &[u64]) -> Vec<Shot> {
    let count = sizes.len().max(SHOTS);
    let shot = |i: usize| {
        let at = NEWEST - (count - 1 - i) as u64 * APART;
        let file = |(n, (ext, format)): (usize, (&str, u32))| File {
            id: n as u16 + 1,
            name: format!("DSC{:05}.{ext}", i + 1),
            format,
            size: sizes[i % sizes.len()],
            pixels: None,
        };
        let files = [("JPG", card::JPEG), ("ARW", card::ARW)];
        Shot {
            slot: Slot::One,
            id: i as u32 + 1,
            kind: Kind::Still,
            created: at,
            changed: at,
            taken: at,
            rating: 0,
            protected: false,
            files: files.into_iter().enumerate().map(file).collect(),
        }
    };
    (0..count).map(shot).collect()
}
