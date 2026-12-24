//! The first trial of the card on a real camera over Wi-Fi, before the app asks for it: which days
//! it names, a page of its shots, a small preview and one RAW fetched whole, then the two things no
//! source settles, whether a page counts a shot of its very start time in and whether the start the
//! library takes for the newest day works. Every request only reads, each step says what it asks
//! and why that is safe, and the first one refused or unanswered ends the trial with what to do.
//!
//! `cargo run --release -p colibri-camera --example card -- <camera address> <user> <folder>
//! [--plain] [--round 2] [-- <ssh options>…]`, connected as the `wifi` example connects, `--russh`
//! and `--direct <host:port>` in place of the address and user included. The file fetched goes into the folder,
//! never over one that is there. `--plain` connects without writing property 0xD25A, the thing to
//! try where step 1 or 2 is refused. `--round 2` comes once the first round went through and lists
//! the card as the library does, fetches a JPEG and a large preview, connects again to compare the
//! shots' numbers and reads the camera's clock.
//!
//! Have at least two shots on the card taken some seconds apart, a RAW among them and better of two
//! days, leave the camera on its shooting screen and connect no phone. What it prints names neither
//! the camera nor the card nor its address, and ends with a summary to paste.

use chrono::DateTime;
use colibri_camera::card::{self, File, Page, Preview, Shot, Size, Slot, Start};
use colibri_camera::{Camera, Error, Value};
use connect::{Failure, Way};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

mod connect;

const USAGE: &str = "usage: card <camera address> <user> <folder> [--plain] [--round 2] [-- <ssh options>…]\n       card --russh <camera address>[:port] <user> <folder> [--plain] [--round 2]\n       card --direct <host:port> <folder> [--plain] [--round 2]";

/// Whether the card in slot 1 and in slot 2 can be read, and when each list changed last.
const CARD_PROPS: [u16; 4] = [0xd1d4, 0xd1d5, 0xd1d6, 0xd1d7];
/// How long the card is given to become readable, and the camera to take a new connection.
const MOUNT: Duration = Duration::from_secs(8);
const PAUSE: Duration = Duration::from_secs(2);
const DAY: u64 = 24 * 60 * 60 * 1000;

/// Why the trial ends early, and whether the session is lost with it.
struct Stop {
    why: String,
    lost: bool,
}

impl Stop {
    fn new(why: impl Into<String>) -> Stop {
        Stop {
            why: why.into(),
            lost: false,
        }
    }
}

struct Trial {
    way: Way,
    plain: bool,
    folder: PathBuf,
    /// What the summary repeats at the end.
    told: Vec<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Run the round asked for and print its summary, answering whether it went through.
fn run() -> Result<bool, Failure> {
    let (mut args, options, russh) = connect::args();
    let plain = args.iter().position(|a| a == "--plain");
    if let Some(at) = plain {
        args.remove(at);
    }
    let second = match args.iter().position(|a| a == "--round") {
        Some(at) => match args.drain(at..args.len().min(at + 2)).nth(1).as_deref() {
            Some("1") => false,
            Some("2") => true,
            _ => return Err(USAGE.into()),
        },
        None => false,
    };
    let folder = PathBuf::from(args.pop().ok_or(USAGE)?);
    if args.len() != 2 {
        return Err(USAGE.into());
    }
    if !folder.is_dir() {
        return Err("the folder to fetch into is not there, so nothing was asked".into());
    }
    let mut trial = Trial {
        way: Way::ask(&args, options, russh)?.ok_or(USAGE)?,
        plain: plain.is_some(),
        folder,
        told: Vec::new(),
    };
    let ended = trial.round(second);
    println!("\n--- summary to paste ---");
    println!(
        "round {}, connected {}",
        if second { 2 } else { 1 },
        if trial.plain {
            "with --plain"
        } else {
            "as colibri does"
        }
    );
    for line in &trial.told {
        println!("{line}");
    }
    match &ended {
        Ok(()) => println!("went through to its end"),
        Err(stop) => println!("{}", stop.why),
    }
    Ok(ended.is_ok())
}

impl Trial {
    /// Print `line` and keep it for the summary.
    fn say(&mut self, line: String) {
        println!("  {line}");
        self.told.push(line);
    }

    /// Say what step `step` asks and why that is safe.
    fn ask(&self, step: &str, what: &str, why: &str) {
        println!("\nStep {step}: {what}\n  Safe, as {why}.");
    }

    /// Why step `step` ends the trial, with what to do next.
    fn stop(&self, step: &str, e: &Error) -> Stop {
        let next = match e {
            Error::Link(_) => {
                "The camera gave no answer or the link broke, so the session is over. Turn the camera off and on, its screen may stay locked otherwise, and do not run this step again before the summary was looked at."
            }
            Error::NotNow(_) => {
                "The camera is busy with its card. Leave it on its shooting screen untouched, with no phone connected, and run this again a minute later."
            }
            _ => {
                "The session is still up. Do not go on to another round before this was looked at."
            }
        };
        let mut why = format!("stopped at step {step}: {e}\n{next}");
        let refused = matches!(
            e,
            Error::Refused { .. } | Error::NotNow(_) | Error::NoCard(_)
        );
        if refused && !self.plain && ["1", "2"].contains(&step) {
            why += "\nIf it is refused again, run it with --plain, which connects without colibri's write of 0xD25A, the one thing colibri does that nobody else tried with the card.";
        }
        Stop {
            why,
            lost: matches!(e, Error::Link(_)),
        }
    }

    /// Connect and run the round's steps, the second round's over two sessions.
    fn round(&mut self, second: bool) -> Result<(), Stop> {
        let mut camera = self.connect("0")?;
        if !second {
            let ended = self.first(&mut camera);
            return self.leave(camera, ended, false);
        }
        let mut shots = Vec::new();
        let ended = (self.second(&mut camera)).map(|listed| shots = listed);
        self.leave(camera, ended, false)?;
        std::thread::sleep(PAUSE);
        let mut camera = self.connect("2.4")?;
        let ended = self.again(&mut camera, &shots);
        self.leave(camera, ended, true)
    }

    /// Read the card's properties once more, then the clock where a round that went through asks
    /// for it, and close the session, unless it is lost.
    fn leave(
        &mut self,
        mut camera: Camera,
        mut ended: Result<(), Stop>,
        clock: bool,
    ) -> Result<(), Stop> {
        let lost = |ended: &Result<(), Stop>| ended.as_ref().is_err_and(|stop| stop.lost);
        // Whether 0xD1D4 says that the card is busy is not known either.
        if !lost(&ended) && camera.look(Duration::ZERO).is_ok() {
            let props = props(&camera);
            self.say(format!("at the end {props}"));
        }
        if clock && ended.is_ok() {
            ended = self.clock(&mut camera);
        }
        if !lost(&ended)
            && let Err(e) = camera.close()
        {
            println!("  the session did not close in order: {e}");
        }
        ended
    }

    /// Connect to the camera and wait until it says that the card in slot 1 can be read.
    fn connect(&mut self, step: &str) -> Result<Camera, Stop> {
        self.ask(
            step,
            "connect and read the camera's properties (0x9209)",
            "every session of colibri starts this way",
        );
        let link = self.way.go();
        let link = link.map_err(|e| Stop::new(format!("stopped at step {step}: {e}")))?;
        let camera = if self.plain {
            Camera::connect_plain(Box::new(link))
        } else {
            Camera::connect(Box::new(link))
        };
        let mut camera = camera.map_err(|e| self.stop(step, &e))?;
        let info = &camera.info;
        let who = format!("{} {}", info.model, info.version);
        let start = Instant::now();
        loop {
            (camera.look(Duration::from_millis(300))).map_err(|e| self.stop(step, &e))?;
            let readable = number(&camera, CARD_PROPS[0]) == Some(1);
            if readable || start.elapsed() > MOUNT {
                let props = props(&camera);
                self.say(format!("{who}, {props}"));
                return if readable {
                    Ok(camera)
                } else {
                    Err(Stop::new(format!(
                        "stopped at step {step}: 0xD1D4 is not 1, so the camera does not say that the card can be read\nCheck that a card is in the camera, leave it on its shooting screen and run this again."
                    )))
                };
            }
        }
    }

    /// The page from `start` on, with how long it took.
    fn page(
        &self,
        camera: &mut Camera,
        step: &str,
        start: Start,
    ) -> Result<Option<(Page, f64)>, Stop> {
        let asked = Instant::now();
        let page = camera.card_page(start).map_err(|e| self.stop(step, &e))?;
        Ok(page.map(|page| (page, ms(asked))))
    }

    /// Steps 1 to 8.
    fn first(&mut self, camera: &mut Camera) -> Result<(), Stop> {
        self.ask(
            "1",
            "0x923B (1), the days slot 1 holds shots of",
            "it takes one parameter and was run on this body",
        );
        let asked = Instant::now();
        let dates = (camera.open_card(Slot::One)).map_err(|e| self.stop("1", &e))?;
        let took = ms(asked);
        let (Some(first), Some(last)) = (dates.iter().min(), dates.iter().max()) else {
            return Err(Stop::new(
                "stopped at step 1: the card is empty, and an empty card is never asked for its list\nTake two shots some seconds apart, a RAW among them, and run this again.",
            ));
        };
        let midnights = dates.iter().filter(|&&date| date % DAY == 0).count();
        self.say(format!(
            "0x923B: {} entries in {took:.0} ms with a read of 0x9209 first, {}, {midnights} of them at midnight, from {} to {}",
            dates.len(),
            order(&dates),
            when(*first),
            when(*last),
        ));

        self.ask(
            "2",
            "0x923C (0, 0, 100, 1, 0), the oldest 100 shots",
            "it is the very request run on this body, and step 1 showed the slot is not empty",
        );
        let Some((page, took)) = self.page(camera, "2", Start::Oldest)? else {
            return Err(Stop::new("stopped at step 2: the library would not ask"));
        };
        self.describe(camera, &page, took);
        let Some(oldest) = page.shots.first().cloned() else {
            return Err(Stop::new(
                "stopped at step 2: the list is empty though the camera named days\nDo not go on before this was looked at.",
            ));
        };
        let Some((shot, file)) = pick(&page.shots, &[card::ARW, card::JPEG]) else {
            return Err(Stop::new(
                "stopped at step 2: the oldest 100 shots hold neither an ARW nor a JPEG\nTake a card with one among them and run this again.",
            ));
        };

        self.ask(
            "3",
            &format!("0x923E, the small preview of {}", file.name),
            "its numbers come from the list and the small kind was run on this body",
        );
        self.preview(camera, "3", &shot, &file, Size::Small)?;

        self.ask(
            "4",
            &format!("0x923D, the first 4096 bytes of {}", file.name),
            "the same bytes of an ARW were read on this body",
        );
        let read = camera.read(&shot, &file, 0, 4096);
        let (bytes, time) = read.map_err(|e| self.stop("4", &e))?;
        let magic: &[u8] = match file.format {
            card::ARW => &[0x49, 0x49, 0x2a, 0x00],
            _ => &[0xff, 0xd8],
        };
        let time = match time {
            Some(time) if time == shot.changed => "is the listed change time".to_string(),
            Some(time) => format!(
                "differs from the listed change time by {} ms",
                i128::from(time) - i128::from(shot.changed)
            ),
            None => "is missing".into(),
        };
        self.say(format!(
            "0x923D: {} bytes that start as the format does: {}, the time sent with them {time}",
            bytes.len(),
            yes(bytes.starts_with(magic)),
        ));

        self.ask(
            "5",
            &format!("0x923D, {} whole in chunks of 4 MiB", file.name),
            "this form was run on this body over SSH, and no byte past the listed size is asked for",
        );
        self.fetch(camera, "5", &shot, &file)?;

        self.ask(
            "6",
            "0x923C from the very time of the first shot listed",
            "a later shot is listed too, so the answer cannot be empty, and it is not asked otherwise",
        );
        match self.page(camera, "6", Start::At(oldest.id))? {
            Some((page, took)) => self.say(format!(
                "0x923C from a shot's own time: {} shots in {took:.0} ms, that shot is included: {}",
                page.shots.len(),
                yes(page.shots.iter().any(|s| s.id == oldest.id)),
            )),
            None => self.say(
                "whether the start time is included is still open, as all shots listed bear one time"
                    .into(),
            ),
        }

        self.ask(
            "7",
            "0x923C from 1 ms before the first shot listed",
            "that shot follows, and single files were looked up this way on this body",
        );
        let before = self.page(camera, "7", Start::Before(oldest.id))?;
        let found = before.is_some_and(|(page, _)| page.shots.iter().any(|s| s.id == oldest.id));
        self.say(format!(
            "0x923C from 1 ms before a shot brings it: {}",
            yes(found)
        ));
        if !found {
            return Err(Stop::new(
                "stopped at step 7: a shot does not follow 1 ms before itself, which the library's paging rests on\nDo not go on before this was looked at.",
            ));
        }

        self.newest_day(camera, &dates, page)
    }

    /// Say what the page of step 2 shows.
    fn describe(&mut self, camera: &Camera, page: &Page, took: f64) {
        let shots = &page.shots;
        let created: Vec<u64> = shots.iter().map(|shot| shot.created).collect();
        let whole = created.iter().filter(|&&at| at % 1000 == 0).count();
        let changed = match number(camera, CARD_PROPS[2]) {
            Some(at) if at == i128::from(page.changed) => "is 0xD1D6".to_string(),
            Some(at) => format!("is 0xD1D6 {:+} ms", i128::from(page.changed) - at),
            None => "has no 0xD1D6 to compare with".into(),
        };
        self.say(format!(
            "0x923C from 0: {} shots in {took:.0} ms with every byte read, {}, {whole} at a whole second, its header's time {changed}",
            shots.len(),
            order(&created),
        ));
        let mut formats: BTreeMap<u32, usize> = BTreeMap::new();
        for file in shots.iter().flat_map(|shot| &shot.files) {
            *formats.entry(file.format).or_default() += 1;
        }
        let formats: Vec<String> = (formats.iter())
            .map(|(format, n)| format!("{n} of {format:#06x}"))
            .collect();
        self.say(format!(
            "files: {}, {} shots with two or more, {} without any",
            formats.join(", "),
            shots.iter().filter(|shot| shot.files.len() > 1).count(),
            shots.iter().filter(|shot| shot.files.is_empty()).count(),
        ));
    }

    /// Step 8, the start the library takes for the newest day, asked for only where the entries of
    /// step 1 are the days of the shots listed, as that start rests on it.
    fn newest_day(&mut self, camera: &mut Camera, dates: &[u64], page: Page) -> Result<(), Stop> {
        let entries: BTreeSet<u64> = dates.iter().map(|date| date / DAY).collect();
        let newest = entries.last().copied().unwrap_or_default();
        let mut listed: BTreeSet<u64> = BTreeSet::new();
        let (mut pages, mut page) = (1, page);
        let ascending = loop {
            listed.extend(page.shots.iter().map(|shot| shot.taken / DAY));
            if !page.shots.is_sorted_by_key(|shot| shot.created) {
                break false;
            }
            let last = page.shots.last().filter(|_| page.shots.len() == 100);
            let Some((id, at)) = last.map(|shot| (shot.id, shot.created)) else {
                break true;
            };
            if listed.contains(&newest) {
                break true;
            }
            if pages == 1 {
                self.ask(
                    "8, first part",
                    "0x923C from 1 ms before the last shot of each page, up to the newest day",
                    "that shot follows, as in step 7",
                );
            }
            let next = self.page(camera, "8", Start::Before(id))?;
            page = match next {
                Some((page, _)) if page.shots.last().is_some_and(|s| s.created > at) => page,
                _ => {
                    return Err(Stop::new(
                        "stopped at step 8: a page goes no further than the one before\nDo not go on before this was looked at.",
                    ));
                }
            };
            pages += 1;
        };
        let days = |days: Vec<&u64>| -> String {
            let days: Vec<String> = days.iter().map(|&day| when(day * DAY)).collect();
            format!("{} [{}]", days.len(), days.join(", "))
        };
        self.say(format!(
            "the entries of 0x923B are the days of the shots listed over {pages} pages: {}",
            yes(ascending && entries == listed),
        ));
        if !ascending || entries != listed {
            return Err(Stop::new(format!(
                "stopped before step 8, whose start rests on that\nshots oldest first: {}\nentries: {}, first {}\nentries no shot listed lies on: {}\ndays of shots no entry names: {}\nThe library must not list this card before this was looked at.",
                yes(ascending),
                dates.len(),
                dates.first().copied().unwrap_or_default(),
                days(entries.difference(&listed).collect()),
                days(listed.difference(&entries).collect()),
            )));
        }

        self.ask(
            "8",
            "0x923C from 24 hours before the newest day",
            "a shot of that day was listed, and no time zone puts it 24 hours off",
        );
        let Some((page, took)) = self.page(camera, "8", Start::Day(newest * DAY))? else {
            return Err(Stop::new("stopped at step 8: the library would not ask"));
        };
        let start = (newest * DAY).saturating_sub(DAY);
        self.say(format!(
            "0x923C from 24 hours before the newest day: {} shots in {took:.0} ms, none before the start: {}, {} of that day",
            page.shots.len(),
            yes(page.shots.iter().all(|shot| shot.created >= start)),
            page.shots.iter().filter(|shot| shot.taken / DAY == newest).count(),
        ));
        Ok(())
    }

    /// Steps 1 to 3 of round 2, answering the shots listed.
    fn second(&mut self, camera: &mut Camera) -> Result<Vec<Shot>, Stop> {
        self.ask(
            "2.1",
            "0x923B, then 0x923C for the whole card as the library lists it, the newest day first",
            "round 1 asked for each kind of start it takes",
        );
        let shots = self.list(camera, "2.1")?;

        let pair = |shot: &&Shot| shot.files.iter().any(|file| file.format == card::ARW);
        let pairs: Vec<Shot> = shots.iter().filter(pair).cloned().collect();
        match pick(&pairs, &[card::JPEG]).or_else(|| pick(&shots, &[card::JPEG])) {
            Some((shot, file)) => {
                self.ask(
                    "2.2",
                    &format!("0x923D, {} whole in chunks of 4 MiB", file.name),
                    "round 1 read a file the same way",
                );
                self.fetch(camera, "2.2", &shot, &file)?;
            }
            None => self.say("no JPEG on the card, so none was fetched".into()),
        }

        let (shot, file) = pick(&shots, &[card::ARW, card::JPEG])
            .ok_or_else(|| Stop::new("stopped at step 2.3: the card holds no ARW and no JPEG"))?;
        self.ask(
            "2.3",
            &format!("0x923E, the large preview of {}", file.name),
            "another project asks this body for it, and its numbers come from the list",
        );
        self.preview(camera, "2.3", &shot, &file, Size::Large)?;
        Ok(shots)
    }

    /// Step 4 of round 2, the card listed in a new session and compared with `shots` of the last.
    fn again(&mut self, camera: &mut Camera, shots: &[Shot]) -> Result<(), Stop> {
        self.ask(
            "2.4",
            "the whole card again as in step 2.1, to compare its numbers",
            "all of it was asked before",
        );
        let again = self.list(camera, "2.4")?;
        let numbers = |shots: &[Shot]| -> BTreeMap<(String, u64), (u32, u16)> {
            let files = shots.iter().flat_map(|shot| {
                let named = |f: &File| ((f.name.clone(), shot.created), (shot.id, f.id));
                shot.files.iter().map(named)
            });
            files.collect()
        };
        let (before, after) = (numbers(shots), numbers(&again));
        let same = (before.iter()).filter(|(k, v)| after.get(*k) == Some(v));
        let both = before.keys().filter(|k| after.contains_key(*k)).count();
        self.say(format!(
            "after a new connection {} of {both} files keep their numbers, {} are in one listing only",
            same.count(),
            before.len() + after.len() - 2 * both,
        ));
        Ok(())
    }

    /// List the whole card as the library does.
    fn list(&mut self, camera: &mut Camera, step: &str) -> Result<Vec<Shot>, Stop> {
        let asked = Instant::now();
        let dates = (camera.open_card(Slot::One)).map_err(|e| self.stop(step, &e))?;
        let (mut shots, mut pages, mut shown) = (Vec::new(), 0, None);
        while let Some(more) = camera.next_shots().map_err(|e| self.stop(step, &e))? {
            pages += 1;
            if !more.is_empty() {
                shown.get_or_insert_with(|| ms(asked));
            }
            shots.extend(more);
        }
        let days = shots.is_sorted_by_key(|shot| std::cmp::Reverse(shot.taken / DAY));
        self.say(format!(
            "listed {} shots of {} days in {pages} pages and {:.0} ms, the first after {:.0} ms, newest day first: {}",
            shots.len(),
            dates.len(),
            ms(asked),
            shown.unwrap_or_default(),
            yes(days),
        ));
        Ok(shots)
    }

    fn preview(
        &mut self,
        camera: &mut Camera,
        step: &str,
        shot: &Shot,
        file: &File,
        size: Size,
    ) -> Result<(), Stop> {
        let asked = Instant::now();
        let preview = camera.preview(shot, file, size);
        let (kind, bytes) = match preview.map_err(|e| self.stop(step, &e))? {
            Preview::Jpeg(bytes) => ("JPEG", bytes),
            Preview::Heif(bytes) => ("HEIF", bytes),
        };
        self.say(format!(
            "0x923E {size:?} of a {:#06x}: a {kind} of {} bytes in {:.0} ms",
            file.format,
            bytes.len(),
            ms(asked),
        ));
        Ok(())
    }

    /// Fetch `file` into the folder, where a file of its name is left alone.
    fn fetch(
        &mut self,
        camera: &mut Camera,
        step: &str,
        shot: &Shot,
        file: &File,
    ) -> Result<(), Stop> {
        let path = self.folder.join(&file.name);
        let mut out = std::fs::File::create_new(&path).map_err(|e| {
            Stop::new(format!(
                "stopped at step {step}: {} cannot be made in the folder: {e}\nRun this again with an empty folder.",
                file.name
            ))
        })?;
        let mut hash = Hashed(&mut out, Sha256::new());
        let asked = Instant::now();
        let mut on = |at: u64| {
            print!("\r  {at} of {} bytes", file.size);
            let _ = std::io::stdout().flush();
            ControlFlow::Continue(())
        };
        let fetched = camera.fetch(shot, file, &mut hash, &mut on);
        let took = asked.elapsed().as_secs_f64();
        println!();
        if let Err(e) = fetched {
            // What came of it is no photo.
            let _ = std::fs::remove_file(&path);
            return Err(self.stop(step, &e));
        }
        let hash: String = (hash.1.finalize().iter())
            .map(|b| format!("{b:02x}"))
            .collect();
        self.say(format!(
            "{}: {} bytes in {took:.1} s, {:.1} MB/s, SHA-256 {hash}",
            file.name,
            file.size,
            file.size as f64 / 1e6 / took,
        ));
        println!(
            "  Compare that with `sha256sum` of the same file read from the card in a reader."
        );
        Ok(())
    }

    /// The last step of round 2.
    fn clock(&mut self, camera: &mut Camera) -> Result<(), Stop> {
        self.ask(
            "2.5",
            "0x9248, the camera's clock",
            "it takes no parameters and only reads, though it comes last as only an a6700 was seen to answer",
        );
        let clock = camera.clock().map_err(|e| self.stop("2.5", &e))?;
        // The version, the time of 18 bytes, the offset of 6 and the summer time.
        let read = (clock.len() == 29).then(|| {
            let text = |bytes: &[u8]| bytes.escape_ascii().to_string();
            format!(
                "version {:?}, {}, {}, summer time {}",
                &clock[..4],
                text(&clock[4..21]),
                text(&clock[22..27]),
                clock[28]
            )
        });
        self.say(format!(
            "0x9248: {} bytes, {}",
            clock.len(),
            read.unwrap_or_else(|| "not the 29 of an a6700".into())
        ));
        Ok(())
    }
}

/// A file written with its hash taken along.
struct Hashed<'a>(&'a mut std::fs::File, Sha256);

impl Write for Hashed<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.0.write(bytes)?;
        self.1.update(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// The first file among `shots` of the first of `formats` they hold, with its shot.
fn pick(shots: &[Shot], formats: &[u32]) -> Option<(Shot, File)> {
    formats.iter().find_map(|&format| {
        shots.iter().find_map(|shot| {
            let file = shot.files.iter().find(|file| file.format == format)?;
            Some((shot.clone(), file.clone()))
        })
    })
}

fn number(camera: &Camera, code: u16) -> Option<i128> {
    match camera.props().iter().find(|p| p.code == code)?.current {
        Value::Int(n) => Some(n),
        _ => None,
    }
}

/// What the camera says of its slots, as "0xD1D4 = 1 (enabled 1)".
fn props(camera: &Camera) -> String {
    let said = CARD_PROPS.map(
        |code| match camera.props().iter().find(|p| p.code == code) {
            Some(prop) => {
                let value = number(camera, code).unwrap_or(-1);
                format!("{code:#06X} = {value} (enabled {})", prop.enabled)
            }
            None => format!("{code:#06X} missing"),
        },
    );
    said.join(", ")
}

/// `at`, milliseconds since 1970, as a date and time.
fn when(at: u64) -> String {
    let time = i64::try_from(at)
        .ok()
        .and_then(DateTime::from_timestamp_millis);
    time.map_or_else(|| at.to_string(), |t| t.format("%F %T%.3f").to_string())
}

fn order(times: &[u64]) -> &'static str {
    if times.is_sorted() {
        "oldest first"
    } else if times.is_sorted_by_key(|&at| std::cmp::Reverse(at)) {
        "newest first"
    } else {
        "in no order"
    }
}

fn yes(is: bool) -> &'static str {
    if is { "yes" } else { "no" }
}

/// The milliseconds since `asked`.
fn ms(asked: Instant) -> f64 {
    asked.elapsed().as_secs_f64() * 1000.0
}
