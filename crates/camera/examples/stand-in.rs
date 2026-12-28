//! A camera to connect an app to where there is none: the fake camera behind an SSH server as a
//! camera with Access Authen. on runs one, on 127.0.0.1 alone, which an Android emulator reaches at
//! 10.0.2.2. It has a live view, takes settings, shoots the photos given in turn and holds them on
//! its card, over some days of which one has more than a page of shots. Most are RAW+JPEG pairs, the
//! RAW being the same bytes under its name, one in ten is a RAW alone and one in ten a JPEG alone.
//! Each photo of the card says in its EXIF when it was taken there, where the one given has a date,
//! so no two are the same and a library knows those it has. A preview lies on black where the photo
//! has another shape, as a camera makes it.
//!
//! `cargo run -p violetear-camera --example stand-in -- <port> <photo.jpg>…`. It prints the user,
//! the password and the key's fingerprint, and takes these on its stdin, a line each, until it is
//! killed.
//!
//! - `press` fires its own shutter, `raw on` saves a RAW without a byte beside each JPEG, and
//!   `press raw` saves such a RAW alone
//! - `ISO 400` turns a dial, as do `Shutter`, `Aperture`, `Exposure` and `Focus`, each by the
//!   camera's own number, as 560 for f/5.6 and 65736 for 1/200
//! - `card 4000 14` puts another card in with as many shots, each file filled up to about so many
//!   MB, and `card 0` an empty one
//! - `renumber` gives the card's shots other numbers, so that an old one names another shot
//! - `slow on` takes as long over the card as the a7C II over Wi-Fi, until `slow off`
//! - `ftp on` locks the card as FTP Transfer does while it is on, until `ftp off`
//! - `password <new>` takes that one alone, so the one the app keeps is refused
//! - `key` offers another key, as a camera that was reset does
//! - `silent on` answers nothing while its connections stay up, until `silent off`
//! - `hang up` closes every connection and takes new ones

use chrono::DateTime;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, imageops};
use std::sync::Arc;
use violetear_camera::card::{self, File, Kind, Shot, Size, Slot};
use violetear_camera::stand_in::{PASSWORD, StandIn, USER};
use violetear_camera::{Fake, SETTINGS, ssh};

/// 2026-12-24 08:00 in UTC, when the card's newest shot was taken, a minute after the one before.
const NEWEST: u64 = 1_798_099_200_000;
const APART: u64 = 60 * 1000;
const DAY: u64 = 24 * 60 * APART;
/// How many shots its days hold in turn, the newest first, 38 on average as on the user's card.
const DAYS: [usize; 6] = [5, 150, 30, 3, 25, 15];
/// How many shots the card holds at first at least.
const SHOTS: usize = 12;
/// The setting that says whether the card can be read.
const READABLE: u16 = 0xd1d4;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let port = args.next().and_then(|port| port.parse().ok());
    let photos: Vec<Vec<u8>> = args.map(std::fs::read).collect::<Result<_, _>>()?;
    let (Some(port), false) = (port, photos.is_empty()) else {
        return Err("usage: stand-in <port> <photo.jpg>…".into());
    };
    let count = photos.len().max(SHOTS);
    let shot: Vec<Vec<u8>> = (taken(count).into_iter().zip(photos.iter().cycle()))
        .map(|(taken, photo)| dated(photo.clone(), taken))
        .collect();
    let photos = photos.into_iter().map(|photo| {
        let picture = image::load_from_memory(&photo)?;
        let previews = [
            on_black(&picture, 160, 120)?,
            on_black(&picture, 1616, 1080)?,
        ];
        Ok((photo, previews, (picture.width(), picture.height())))
    });
    let photos: Arc<Vec<_>> = Arc::new(photos.collect::<image::ImageResult<_>>()?);
    let fake = Fake::of(shot);
    // `by` is what a shot's number is above that in its files' names.
    let put_in = |count: usize, mb: usize, by: u32| {
        let shots = taken(count).into_iter().zip(1..).map(|(taken, number)| {
            // Some larger and some smaller, and none cut short.
            let (photo, _, pixels) = in_turn(&photos, number);
            let len = (mb * 1_000_000 * (6 + number as usize % 9) / 10).max(photo.len());
            Shot {
                id: number + by,
                ..on_card(number, taken, len as u64, *pixels)
            }
        });
        let (shots, photos) = (shots.collect(), photos.clone());
        fake.card_of(shots, move |shot, size| {
            let (photo, [small, large], _) = in_turn(&photos, shot.id - by);
            match size {
                Some(Size::Small) => small.clone(),
                Some(Size::Large) => large.clone(),
                None => {
                    let mut photo = dated(photo.clone(), shot.taken);
                    photo.resize(shot.files[0].size as usize, 0);
                    photo
                }
            }
        });
    };
    let (mut held, mut by) = ((count, 0), 0);
    put_in(count, 0, by);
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
            ["card", count, ref mb @ ..] if let Ok(count) = count.parse() => {
                held = (
                    count,
                    mb.first().and_then(|mb| mb.parse().ok()).unwrap_or(0),
                );
                put_in(held.0, held.1, by);
            }
            ["renumber"] => {
                by += 3;
                put_in(held.0, held.1, by);
            }
            ["slow", on @ ("on" | "off")] => fake.slow(on == "on"),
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

/// What the shot of this number shows, 1 the first, as they come round again and again.
fn in_turn<T>(photos: &[T], number: u32) -> &T {
    &photos[(number as usize - 1) % photos.len()]
}

/// When each of `count` shots was taken, the oldest first, over as many days as [`DAYS`] takes.
fn taken(count: usize) -> Vec<u64> {
    let days = DAYS.iter().cycle().zip(0..);
    let newest = days.flat_map(|(&many, day)| (0..many as u64).map(move |i| (day, i)));
    let mut taken: Vec<u64> = (newest.take(count))
        .map(|(day, i)| NEWEST - day * DAY - i * APART)
        .collect();
    taken.reverse();
    taken
}

/// `picture` as a JPEG of `width` by `height`, as large as it fits there with black around it.
fn on_black(picture: &DynamicImage, width: u32, height: u32) -> image::ImageResult<Vec<u8>> {
    let small = picture.thumbnail(width, height).to_rgb8();
    let mut whole = image::RgbImage::new(width, height);
    let [x, y] = [width - small.width(), height - small.height()].map(|rest| (rest / 2).into());
    imageops::replace(&mut whole, &small, x, y);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 92).encode_image(&whole)?;
    Ok(jpeg)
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

/// The card's shot of this number, whose files are `size` bytes long and hold so many `pixels`.
fn on_card(number: u32, taken: u64, size: u64, pixels: (u32, u32)) -> Shot {
    let file = |((ext, format), id): ((&str, u32), u16)| File {
        id,
        name: format!("DSC{number:05}.{ext}"),
        format,
        size,
        pixels: Some(pixels),
    };
    let (jpeg, raw) = (("JPG", card::JPEG), ("ARW", card::ARW));
    let files = match number % 10 {
        0 => vec![raw],
        5 => vec![jpeg],
        _ => vec![jpeg, raw],
    };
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
