//! The photos on the camera's card, listed, previewed and fetched over the session that shoots,
//! while the camera stays in its remote mode.
//!
//! How the camera does this was found out by public projects, alpha2go and RawLab above all, and
//! MiniDiT, SonyCompanion, alpha6700-ios, ProofTray and alpha-gps, with our thanks. Only the facts
//! they found were taken and none of their code, through notes in words of their own that this
//! module was written from.
//!
//! One request here can hurt. [`SHOTS`] never gets an answer for an empty card, which ends the
//! session, and with parameters nobody published it crashed an a6700. It is therefore put together
//! in [`Card::request`] alone, whose slot and time come from what this camera answered in this
//! session, and a caller names neither ([`Start`]).

use crate::ptp::{Prop, Reader, Value};
use crate::{Camera, Error, Result};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

/// The days a slot holds shots of, a page of its shots, a piece of a file, a file's preview and the
/// camera's clock.
pub(crate) const DATES: u16 = 0x923b;
pub(crate) const SHOTS: u16 = 0x923c;
pub(crate) const PIECE: u16 = 0x923d;
pub(crate) const PREVIEW: u16 = 0x923e;
pub(crate) const CLOCK: u16 = 0x9248;

/// What the camera answers while it cannot get at its card.
pub(crate) const NOT_NOW: [u16; 2] = [0x2005, 0x2019];
/// What it answers for a slot with no card and for a slot it has not.
const NO_CARD: [u16; 2] = [0x2013, 0x201d];
/// How long to wait before each further try where it says "not now".
const PAUSES: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
];

/// Whether slot 1's list of shots can be read, 1 where so, and 0 for as long as FTP Transfer is on.
/// Slot 2's property is the next one.
const READABLE: u16 = 0xd1d4;
/// How long a card is given to become readable, as a session can be up before the card is, and how
/// long between two looks. The a7C II said 1 at the first look, and a card that takes longer can be
/// opened again in the same session.
const MOUNT: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(300);

/// The most shots a page holds, the one number the a7C II was seen to take.
pub(crate) const PAGE: usize = 100;
/// The most bytes read of a file at once, 4 MiB as proven on the a7C II over SSH.
pub const CHUNK: u32 = 4 << 20;
/// The most bytes the slot's dates, a page of shots and the clock may take.
const DATES_MAX: usize = 256 << 10;
const PAGE_MAX: usize = 2 << 20;
const CLOCK_MAX: usize = 1 << 10;

/// A day in milliseconds, as the camera counts its times.
const DAY: u64 = 24 * 60 * 60 * 1000;
/// The most days one window of [`Camera::next_shots`] reaches back over.
const SPAN: usize = 8;

/// The formats of a file ([`File::format`]).
pub const JPEG: u32 = 0x3801;
pub const ARW: u32 = 0xb101;
pub const HEIF: u32 = 0xb110;

/// A card slot of the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    One = 1,
    Two = 2,
}

/// A press of the shutter on the card, with the files it left there.
///
/// Its number may name another shot once the camera was off or its card changed, so a shot kept
/// past its session is found again in a new listing by a file's name and [`Shot::created`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub slot: Slot,
    /// The camera's number for it.
    pub id: u32,
    pub kind: Kind,
    /// When it was taken and when it was changed last, in milliseconds since 1970 in UTC.
    pub created: u64,
    pub changed: u64,
    /// When it was taken by the camera's own clock, written as [`Shot::created`] is.
    pub taken: u64,
    /// Its stars, which can be negative.
    pub rating: i32,
    pub protected: bool,
    /// Its files, a RAW and its JPEG or HEIF together, none for a placeholder.
    pub files: Vec<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Still,
    Movie,
    Other,
}

/// One file of a [`Shot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// Its number within the shot.
    pub id: u16,
    /// Its bare name, never a path, as `DSC00007.ARW`.
    pub name: String,
    /// [`JPEG`], [`ARW`], [`HEIF`] or another, as 0xb982 for an MP4 and 0xba82 for an XML.
    pub format: u32,
    pub size: u64,
    /// The width and height of a picture.
    pub pixels: Option<(u32, u32)>,
}

/// A page of the card's shots, oldest first, those without files among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// When the card's list changed last, in milliseconds since 1970.
    pub changed: u64,
    pub shots: Vec<Shot>,
}

/// Where a page of shots starts, each a place that at least one shot is sure to follow whether the
/// camera counts a shot of the very start time in or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// The card's oldest shot.
    Oldest,
    /// 24 hours before a day the card holds shots of, named by any time of it. The camera names its
    /// days by its own clock and takes a start in UTC, and no time zone lies further apart.
    Day(u64),
    /// 1 ms before the shot of this number, which this session listed.
    Before(u32),
    /// The very time of the shot of this number, where this session listed a later one too. Only
    /// the `card` example asks this way, to learn whether the camera counts that shot in.
    At(u32),
}

/// How large a preview is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small = 1,
    Large = 2,
}

/// A preview as the camera made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    Jpeg(Vec<u8>),
    Heif(Vec<u8>),
}

/// A card this session found shots on, and how far [`Camera::next_shots`] has listed it.
///
/// The listing goes from the newest day back in windows of days, each read oldest first as the
/// camera hands it out, up to where the window before it began. A window covers more days while one
/// page fills it, as on a card of many days with a few shots each.
pub(crate) struct Card {
    slot: Slot,
    /// Its days as the camera sent them, never none.
    dates: Vec<u64>,
    /// When each shot was taken that this session listed, by number.
    created: HashMap<u32, u64>,
    /// The days not listed yet, the oldest first, and how many of them this window covers.
    days: Vec<u64>,
    span: usize,
    /// The last shot of the window's page before, none at its start.
    last: Option<u32>,
    /// Where the window before began, from which on every shot is known.
    known: u64,
    /// The shots listed so far, and those among them whose day is still to come.
    seen: HashSet<u32>,
    waiting: Vec<Shot>,
}

impl Card {
    /// The card in `slot` with shots of `dates`, `None` for one with none.
    fn new(slot: Slot, dates: Vec<u64>) -> Option<Card> {
        let mut days: Vec<u64> = dates.iter().copied().map(day).collect();
        days.sort_unstable();
        days.dedup();
        (!dates.is_empty()).then(|| Card {
            slot,
            dates,
            created: HashMap::new(),
            days,
            span: 1,
            last: None,
            known: u64::MAX,
            seen: HashSet::new(),
            waiting: Vec::new(),
        })
    }

    /// The time `start` stands for, `None` where nothing this session read vouches for a shot
    /// after it.
    fn time(&self, start: Start) -> Option<u64> {
        match start {
            Start::Oldest => Some(0),
            Start::Day(of) => (self.dates.iter())
                .any(|&date| day(date) == day(of))
                .then(|| day(of).saturating_sub(DAY)),
            Start::Before(id) => self.created.get(&id).map(|at| at.saturating_sub(1)),
            Start::At(id) => (self.created.get(&id).copied())
                .filter(|at| self.created.values().any(|later| later > at)),
        }
    }

    /// The parameters of [`SHOTS`], in the one shape it is ever sent in: the start's low and high
    /// half, the most shots of a page, the slot, and 0 for a start in UTC.
    fn request(&self, start: Start) -> Option<[u32; 5]> {
        let [low, high] = halves(self.time(start)?);
        Some([low, high, PAGE as u32, self.slot as u32, 0])
    }

    /// Where the window under way starts, `None` once every day is listed. The last one starts at
    /// the card's oldest shot, so a shot of a day the camera did not name comes too.
    fn window(&self) -> Option<Start> {
        match self.days.len() {
            0 => None,
            n if n <= self.span => Some(Start::Oldest),
            n => Some(Start::Day(self.days[n - self.span])),
        }
    }

    /// Where the listing's next page starts.
    fn next(&self) -> Option<Start> {
        let window = self.window()?;
        Some(self.last.map_or(window, Start::Before))
    }

    /// Take in the page asked for at [`Card::next`] and answer the shots whose turn it is, those of
    /// the window's newest day, or of all its days once it is over.
    fn take(&mut self, page: Page) -> Result<Vec<Shot>> {
        let time = |start: Option<Start>| start.and_then(|s| self.time(s)).unwrap_or(0);
        let (begun, asked) = (time(self.window()), time(self.next()));
        let last = page.shots.last().map(|shot| (shot.id, shot.created));
        // A short page is the card's last, and one past the window before it brings nothing more.
        let more = last.filter(|&(_, at)| page.shots.len() == PAGE && at <= self.known);
        if more.is_some_and(|(_, at)| at.saturating_sub(1) <= asked) {
            // Asked on from here, it would answer the same page for ever.
            return Err(Error::Garbled("a full page of shots taken at one time"));
        }
        for shot in page.shots {
            if self.seen.insert(shot.id) && !shot.files.is_empty() {
                self.waiting.push(shot);
            }
        }
        let mut turn = self.days.last().copied().unwrap_or(0);
        let paged = self.last.is_some();
        self.last = more.map(|(id, _)| id);
        if more.is_none() {
            let left = self.days.len().saturating_sub(self.span);
            // Whatever is left comes with the oldest days.
            turn = if left == 0 { 0 } else { self.days[left] };
            self.days.truncate(left);
            self.known = begun;
            self.span = if paged { 1 } else { SPAN.min(2 * self.span) };
        }
        let (mut ready, waiting) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition::<Vec<_>, _>(|shot| shot.taken >= turn);
        self.waiting = waiting;
        ready.sort_by_key(|shot| Reverse(shot.taken));
        Ok(ready)
    }
}

impl Camera {
    /// Read which days the card in `slot` holds shots of, in milliseconds since 1970 by the
    /// camera's own clock and in its order, and start listing it anew. An empty card has no days.
    ///
    /// Where the camera says that the card cannot be read and still does after [`MOUNT`], nothing is
    /// asked of the card ([`Error::Locked`]).
    pub fn open_card(&mut self, slot: Slot) -> Result<Vec<u64>> {
        self.card = None;
        self.await_card(slot)?;
        let answer = self.ask(DATES_MAX, "read its card's days", DATES, &[slot as u32]);
        let (data, _) = answer.map_err(|e| match e {
            Error::Refused { code, .. } if NO_CARD.contains(&code) => Error::NoCard(code),
            e => e,
        })?;
        let dates = dates(&data).ok_or(Error::Garbled("its card's days"))?;
        self.card = Card::new(slot, dates.clone());
        Ok(dates)
    }

    /// Wait up to [`MOUNT`] until the camera says that the card in `slot` can be read, where it
    /// speaks of that at all.
    fn await_card(&mut self, slot: Slot) -> Result<()> {
        let start = Instant::now();
        loop {
            self.read_props()?;
            let code = READABLE + slot as u16 - 1;
            if (self.props.iter().find(|p| p.code == code)).is_none_or(readable) {
                return Ok(());
            }
            if start.elapsed() >= MOUNT {
                return Err(Error::Locked);
            }
            std::thread::sleep(LOOK);
        }
    }

    /// The next shots of the card [`Camera::open_card`] opened, the newest day first and each shot
    /// once, or `None` after the last. A call asks the camera for one page, which may bring none
    /// whose turn it is, and a day of several pages comes in no order beyond a page's own.
    ///
    /// After an error that leaves the session up the listing goes on from where it stood.
    pub fn next_shots(&mut self) -> Result<Option<Vec<Shot>>> {
        let Some(start) = self.card.as_ref().and_then(Card::next) else {
            return Ok(None);
        };
        let page = self.card_page(start)?;
        match page.zip(self.card.as_mut()) {
            Some((page, card)) => card.take(page).map(Some),
            None => Ok(None),
        }
    }

    /// The page of up to 100 shots from `start` on, oldest first, or `None`, with nothing asked,
    /// where nothing this session read vouches for a shot after it.
    pub fn card_page(&mut self, start: Start) -> Result<Option<Page>> {
        let Some((slot, request)) =
            (self.card.as_ref()).and_then(|card| Some((card.slot, card.request(start)?)))
        else {
            return Ok(None);
        };
        let answer = self.ask(PAGE_MAX, "list its card", SHOTS, &request);
        if matches!(answer, Err(Error::Link(_))) {
            // The session is lost, and with it what vouched for the card.
            self.card = None;
        }
        let page = Page::parse(&answer?.0, slot).ok_or(Error::Garbled("a page of its card"))?;
        if let Some(card) = &mut self.card {
            (card.created).extend(page.shots.iter().map(|shot| (shot.id, shot.created)));
        }
        Ok(Some(page))
    }

    /// The preview of `file` of `shot`, which the camera makes as a JPEG or a HEIF.
    pub fn preview(&mut self, shot: &Shot, file: &File, size: Size) -> Result<Preview> {
        let max = match size {
            Size::Small => 2 << 20,
            Size::Large => 8 << 20,
        };
        let params = [shot.id, selector(shot, file), size as u32];
        let (bytes, _) = self.ask(max, "make a preview", PREVIEW, &params)?;
        if bytes.starts_with(&[0xff, 0xd8]) {
            Ok(Preview::Jpeg(bytes))
        } else if bytes.get(4..8) == Some(b"ftyp") {
            Ok(Preview::Heif(bytes))
        } else {
            Err(Error::Garbled("a preview"))
        }
    }

    /// Up to `len` bytes of `file` of `shot` from `at` on, [`CHUNK`] at most and none past its end,
    /// with a time the camera sends along, seemingly when the file changed last.
    pub fn read(
        &mut self,
        shot: &Shot,
        file: &File,
        at: u64,
        len: u32,
    ) -> Result<(Vec<u8>, Option<u64>)> {
        let Some((params, len)) = piece(shot, file, at, len) else {
            return Ok((Vec::new(), None));
        };
        let (bytes, sent) = self.ask(len, "hand over a file", PIECE, &params)?;
        if bytes.len() != len {
            return Err(Error::Garbled("a piece of a file of another length"));
        }
        let time = match sent[..] {
            [low, high, ..] => Some(u64::from(high) << 32 | u64::from(low)),
            _ => None,
        };
        Ok((bytes, time))
    }

    /// Write `file` of `shot` to `out` a [`CHUNK`] at a time, telling `on` after each how many
    /// bytes are written, which can stop it there. Answers whether the whole file was written.
    pub fn fetch(
        &mut self,
        shot: &Shot,
        file: &File,
        out: &mut dyn Write,
        on: &mut dyn FnMut(u64) -> ControlFlow<()>,
    ) -> Result<bool> {
        let mut at = 0;
        while at < file.size {
            let (bytes, _) = self.read(shot, file, at, CHUNK)?;
            out.write_all(&bytes).map_err(Error::Write)?;
            at += bytes.len() as u64;
            if on(at).is_break() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What the camera's clock says, as it sends it: a version in 32 bits, the time, the offset of
    /// its time zone, both closed by a zero byte, and 1 during summer time. The `card` example
    /// alone reads it, as only an a6700 was seen to answer.
    pub fn clock(&mut self) -> Result<Vec<u8>> {
        (self.ask(CLOCK_MAX, "read its clock", CLOCK, &[])).map(|(clock, _)| clock)
    }

    /// Ask the camera for something of its card, an answer of `max` bytes at most, and try again
    /// after each of [`PAUSES`] while it says "not now", which leaves the session as it was.
    fn ask(
        &mut self,
        max: usize,
        what: &'static str,
        code: u16,
        params: &[u32],
    ) -> Result<(Vec<u8>, Vec<u32>)> {
        // A camera without the operation would answer as one that is busy.
        if !self.info.operations.contains(&code) {
            return Err(Error::Refused {
                what,
                code: NOT_NOW[0],
            });
        }
        let mut pauses = PAUSES.iter();
        loop {
            match self.transact_within(max, what, code, params, None) {
                Err(Error::Refused { code, .. }) if NOT_NOW.contains(&code) => {
                    match pauses.next() {
                        Some(&pause) => std::thread::sleep(pause),
                        None => return Err(Error::NotNow(code)),
                    }
                }
                answer => return answer,
            }
        }
    }
}

/// Midnight of the day `time` lies on.
fn day(time: u64) -> u64 {
    time - time % DAY
}

/// `n` as two parameters, its low half first.
fn halves(n: u64) -> [u32; 2] {
    [n as u32, (n >> 32) as u32]
}

/// Whether a slot's property says that its list can be read.
fn readable(prop: &Prop) -> bool {
    matches!(prop.enabled, 1 | 2) && matches!(prop.current, Value::Int(n) if n & 0xff == 1)
}

/// How [`PIECE`] and [`PREVIEW`] name `file` beside the number of `shot`.
fn selector(shot: &Shot, file: &File) -> u32 {
    (shot.slot as u32) << 24 | u32::from(file.id)
}

/// The parameters of [`PIECE`] for up to `len` bytes of `file` of `shot` from `at` on, and how many
/// bytes that asks for, with bit 31 set where they reach its end. `None` where that is no byte.
fn piece(shot: &Shot, file: &File, at: u64, len: u32) -> Option<([u32; 5], usize)> {
    let left = file.size.checked_sub(at).filter(|&left| left > 0)?;
    let len = u64::from(len.min(CHUNK)).min(left) as u32;
    let last = if u64::from(len) == left { 1 << 31 } else { 0 };
    let [low, high] = halves(at);
    let params = [shot.id, selector(shot, file), low, high, len | last];
    (len > 0).then_some((params, len as usize))
}

/// A slot's days, behind their count in 32 bits.
fn dates(data: &[u8]) -> Option<Vec<u64>> {
    let mut r = Reader::new(data);
    let n = r.u32()? as usize;
    (r.left().is_multiple_of(8) && r.left() / 8 == n).then_some(())?;
    (0..n).map(|_| r.u64()).collect()
}

impl Page {
    /// A page of the shots in `slot`, `None` for one that is not used up to its last byte.
    fn parse(data: &[u8], slot: Slot) -> Option<Page> {
        let mut r = Reader::new(data);
        let _version = r.u32()?;
        let changed = r.u64()?;
        // What tells this card from another, and the slot.
        r.bytes(128 + 4)?;
        let n = r.u32()? as usize;
        (n <= PAGE).then_some(())?;
        let shots = (0..n)
            .map(|_| Shot::parse(&mut r, slot))
            .collect::<Option<_>>()?;
        (r.left() == 0).then_some(Page { changed, shots })
    }
}

impl Shot {
    fn parse(r: &mut Reader, slot: Slot) -> Option<Shot> {
        let kind = match r.u32()? {
            1 => Kind::Still,
            4 => Kind::Movie,
            _ => Kind::Other,
        };
        let id = r.u32()?;
        // The numbers of its folder and its file, and the group it belongs to.
        r.bytes(5 * 4)?;
        let (created, changed) = (r.u64()?, r.u64()?);
        let (taken, _changed_there) = (r.u64()?, r.u64()?);
        let (rating, protected, placeholder) = (r.u32()? as i32, r.u32()? != 0, r.u32()? != 0);
        let marks = r.u32()? as usize;
        r.bytes(marks)?;
        // No room is made for the files ahead, as a broken count may name billions.
        let n = r.u32()?;
        let mut files = (0..n).map(|_| File::parse(r)).collect::<Option<Vec<_>>>()?;
        if placeholder {
            files.clear();
        }
        Some(Shot {
            slot,
            id,
            kind,
            created,
            changed,
            taken,
            rating,
            protected,
            files,
        })
    }
}

impl File {
    fn parse(r: &mut Reader) -> Option<File> {
        // Its upper half is zero.
        let id = u16::try_from(r.u32()?).ok()?;
        let path = r.u32()? as usize;
        let name = name(r.bytes(path)?)?;
        let (format, size) = (r.u32()?, r.u64()?);
        // An ID that holds the camera's MAC address, which goes no further than here.
        r.bytes(32)?;
        let pixels = match r.u32()? {
            0 => None,
            _ => Some((r.u32()?, r.u32()?)),
        };
        // What it says of a movie's video and audio, which nobody has read yet.
        for numbers in [19, 4] {
            if r.u32()? != 0 {
                r.bytes(numbers * 4)?;
            }
        }
        Some(File {
            id,
            name,
            format,
            size,
            pixels,
        })
    }
}

/// The name at the end of `path`, which a zero byte closes, `None` for one that would leave the
/// folder it is saved to or that no file bears.
fn name(path: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(path.strip_suffix(&[0])?).ok()?;
    let name = path.rsplit('/').next()?;
    let refused =
        matches!(name, "" | "." | "..") || name.contains(|c: char| c == '\\' || c.is_control());
    (!refused).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::page;
    use crate::{Fake, PtpIp, ptp};

    /// 2026-03-14 08:26:53.250 in UTC, and what a camera an hour ahead writes for it.
    const CREATED: u64 = 1_773_476_813_250;
    const TAKEN: u64 = CREATED + HOUR;
    const HOUR: u64 = 60 * 60 * 1000;

    /// A still taken at `created` by a clock `ahead` hours ahead of UTC, with the files `formats`.
    fn still(number: u32, created: u64, ahead: u64, formats: &[u32]) -> Shot {
        let file = |(i, &format): (usize, &u32)| File {
            id: i as u16 + 1,
            name: match format {
                JPEG => format!("DSC{number:05}.JPG"),
                _ => format!("DSC{number:05}.ARW"),
            },
            format,
            size: 34_000_000,
            pixels: Some((7008, 4672)),
        };
        Shot {
            slot: Slot::One,
            id: 0x0001_0000 + number,
            kind: Kind::Still,
            created,
            changed: created,
            taken: created + ahead * HOUR,
            rating: 0,
            protected: false,
            files: formats.iter().enumerate().map(file).collect(),
        }
    }

    /// The RAW+JPEG pair and the movie the layout of a page was described with.
    fn examples() -> [Shot; 2] {
        let mut pair = still(7, CREATED, 1, &[JPEG, ARW]);
        pair.files[0].size = 5_000_000;
        let created = 1_773_478_800_000;
        let movie = Shot {
            slot: Slot::One,
            id: 0x0002_0001,
            kind: Kind::Movie,
            created,
            changed: created,
            taken: created + HOUR,
            rating: -1,
            protected: false,
            files: vec![File {
                id: 1,
                name: "C0001.MP4".into(),
                format: 0xb982,
                size: 5_000_000_000,
                pixels: None,
            }],
        };
        [pair, movie]
    }

    fn connect(fake: &Fake) -> Camera {
        Camera::connect(Box::new(fake.clone())).unwrap()
    }

    /// The parameters of every request of `code` the camera was sent, in order.
    fn asked(fake: &Fake, code: u16) -> Vec<Vec<u32>> {
        (fake.sent().iter())
            .filter_map(|sent| ptp::Container::parse(sent))
            .filter(|sent| sent.kind == ptp::COMMAND && sent.code == code)
            .map(|sent| sent.params())
            .collect()
    }

    /// The numbers of the shots a whole listing brings, a page at a time.
    fn listed(camera: &mut Camera) -> Vec<Vec<u32>> {
        assert!(!camera.open_card(Slot::One).unwrap().is_empty());
        let mut pages = Vec::new();
        while let Some(shots) = camera.next_shots().unwrap() {
            pages.push(shots.iter().map(|shot| shot.id & 0xffff).collect());
        }
        pages
    }

    #[test]
    fn the_two_pages_the_layout_was_described_with_read_byte_for_byte() {
        use sha2::{Digest, Sha256};
        let hashes = [
            "94d0b0e847a05917eff348df9fa4943877d421aba70220fa6b3587d3f3eccd2a",
            "412159c61fa4c2faa5837e78cc9814145a7dda6f43384438f4bae20a2add6aaf",
        ];
        for ((shot, len), hash) in examples().iter().zip([432, 411]).zip(hashes) {
            let bytes = page(&[shot]);
            assert_eq!(bytes.len(), len);
            let hashed: String = (Sha256::digest(&bytes).iter())
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(hashed, hash);
            let read = Page::parse(&bytes, Slot::One).unwrap();
            assert_eq!(read.changed, 1_773_477_000_000);
            assert_eq!(read.shots, std::slice::from_ref(shot));
        }
        assert_eq!(TAKEN, examples()[0].taken);
        let empty = page(&[]);
        assert_eq!(empty.len(), 148);
        assert_eq!(Page::parse(&empty, Slot::One).unwrap().shots, []);
    }

    #[test]
    fn a_broken_page_or_list_of_days_is_refused_wherever_it_breaks() {
        let [pair, movie] = &examples();
        let whole = page(&[pair, movie]);
        assert!(Page::parse(&whole, Slot::One).is_some());
        for n in 0..whole.len() {
            assert_eq!(Page::parse(&whole[..n], Slot::One), None, "cut at {n}");
        }
        let more = [&whole[..], &[0]].concat();
        assert_eq!(Page::parse(&more, Slot::One), None);
        // The counts of shots, marks and files, a path's length and a file's number past 16 bits.
        for at in [0x90, 0xdc, 0xe0, 0xe8, 0xe4] {
            let mut broken = page(&[pair]);
            broken[at..at + 4].fill(0xff);
            assert_eq!(Page::parse(&broken, Slot::One), None, "broken at {at:#x}");
        }
        // More shots than were asked for.
        assert_eq!(Page::parse(&page(&[pair; 101]), Slot::One), None);

        let mut days = vec![2, 0, 0, 0];
        days.extend(1_773_446_400_000u64.to_le_bytes());
        days.extend(1_773_532_800_000u64.to_le_bytes());
        assert_eq!(
            dates(&days),
            Some(vec![1_773_446_400_000, 1_773_532_800_000])
        );
        assert_eq!(dates(&[0; 4]), Some(Vec::new()));
        for n in 0..days.len() {
            assert_eq!(dates(&days[..n]), None);
        }
        assert_eq!(dates(&[0xff; 12]), None);
    }

    #[test]
    fn a_file_keeps_its_bare_name_and_one_that_leaves_the_folder_is_refused() {
        let named = |path: &str| name(path.as_bytes());
        let bare = Some("_DSC0007.ARW".to_string());
        assert_eq!(named("A:/DCIM/100MSDCF/_DSC0007.ARW\0"), bare);
        assert_eq!(named("_DSC0007.ARW\0"), bare);
        for path in [
            "",
            "\0",
            "A:/DCIM/\0",
            "A:/DCIM/.\0",
            "A:/DCIM/..\0",
            "A:/DCIM/..\\..\\DSC00007.ARW\0",
            "A:/DCIM/DSC00007.ARW",
            "A:/DCIM/DSC0\n007.ARW\0",
            "A:/DCIM/DSC00007.ARW\0\0",
        ] {
            assert_eq!(named(path), None, "{path:?}");
        }
        assert_eq!(name(b"A:/DCIM/\xff.ARW\0"), None);
        let mut shot = examples()[0].clone();
        shot.files[1].name = "..".into();
        assert_eq!(Page::parse(&page(&[&shot]), Slot::One), None);
    }

    #[test]
    fn an_empty_or_missing_card_is_never_asked_for_its_shots() {
        let fake = Fake::new(Vec::new());
        let mut camera = connect(&fake);
        assert_eq!(camera.open_card(Slot::One).unwrap(), []);
        // The recording says slot 2 cannot be read, which would be waited for.
        fake.change(READABLE + 1, 1);
        let two = camera.open_card(Slot::Two);
        assert!(matches!(two, Err(Error::NoCard(0x201d))));
        assert_eq!(camera.next_shots().unwrap(), None);
        let id = examples()[0].id;
        let starts = [
            Start::Oldest,
            Start::Day(TAKEN),
            Start::Before(id),
            Start::At(id),
        ];
        for start in starts {
            assert_eq!(camera.card_page(start).unwrap(), None);
        }
        // Nor is a card for a start that no shot this session listed is sure to follow.
        fake.card(vec![still(1, CREATED, 1, &[ARW])]);
        camera.open_card(Slot::One).unwrap();
        for start in [Start::Day(TAKEN + DAY), Start::Before(id), Start::At(id)] {
            assert_eq!(camera.card_page(start).unwrap(), None);
        }
        assert_eq!(asked(&fake, SHOTS), Vec::<Vec<u32>>::new());
        let page = camera.card_page(Start::Oldest).unwrap().unwrap();
        // The last shot's own time might bring nothing, 1 ms before it brings that shot.
        let only = page.shots[0].id;
        assert_eq!(camera.card_page(Start::At(only)).unwrap(), None);
        let again = camera.card_page(Start::Before(only)).unwrap().unwrap();
        assert_eq!(again.shots, page.shots);
        let expected = [vec![0, 0, 100, 1, 0], vec![0xeb74_99c1, 0x19c, 100, 1, 0]];
        assert_eq!(asked(&fake, SHOTS), expected);
        // A card emptied meanwhile never answers, and is asked no more in this session.
        fake.card(Vec::new());
        assert!(matches!(camera.next_shots(), Err(Error::Link(_))));
        assert_eq!(camera.card_page(Start::Oldest).unwrap(), None);
        assert_eq!(asked(&fake, SHOTS).len(), 3);
    }

    #[test]
    fn a_burst_across_the_end_of_a_page_comes_whole_and_once() {
        // 130 shots a second apart, but for ten of one time around the hundredth.
        let shots: Vec<Shot> = (1..=130)
            .map(|n| {
                let second = if (96..=105).contains(&n) { 96 } else { n };
                let formats: &[u32] = if n == 100 { &[] } else { &[JPEG, ARW] };
                still(n, CREATED + 1000 * u64::from(second), 1, formats)
            })
            .collect();
        for counts in [false, true] {
            let fake = Fake::new(Vec::new());
            fake.card(shots.clone());
            fake.counts_start(counts);
            let pages = listed(&mut connect(&fake));
            assert_eq!(pages.len(), 2);
            let mut all = pages.concat();
            all.sort_unstable();
            // All but the one without files, a placeholder's like.
            let expected: Vec<u32> = (1..=130).filter(|&n| n != 100).collect();
            assert_eq!(all, expected);
        }
        // A full page of one time leads nowhere, which is said rather than asked for ever.
        let fake = Fake::new(Vec::new());
        fake.card((1..=120).map(|n| still(n, CREATED, 1, &[ARW])).collect());
        let mut camera = connect(&fake);
        camera.open_card(Slot::One).unwrap();
        assert_eq!(camera.next_shots().unwrap().unwrap().len(), PAGE);
        assert!(matches!(camera.next_shots(), Err(Error::Garbled(_))));
        assert_eq!(asked(&fake, SHOTS).len(), 2);
    }

    #[test]
    fn a_card_of_several_days_comes_newest_day_first_and_whole() {
        // 14 hours ahead of UTC, so most shots of a day lie on the day before it there.
        let shots = |days: u64, a_day: u64| -> Vec<Shot> {
            let midnight = day(CREATED);
            let of = |d: u64| {
                (0..a_day).map(move |i| {
                    let taken = midnight + d * DAY + i * (DAY - 1) / (a_day - 1).max(1);
                    let number = (d * a_day + i + 1) as u32;
                    still(number, taken - 14 * HOUR, 14, &[ARW])
                })
            };
            (0..days).flat_map(of).collect()
        };
        for (days, a_day, most) in [(4, 130, 12), (90, 3, 14), (1, 1, 1)] {
            for counts in [false, true] {
                let shots = shots(days, a_day);
                let fake = Fake::new(Vec::new());
                fake.card(shots.clone());
                fake.counts_start(counts);
                let pages = listed(&mut connect(&fake));
                assert!(pages.len() <= most, "{} pages", pages.len());
                let day_of = |number: &u32| (u64::from(*number) - 1) / a_day;
                let all = pages.concat();
                assert!(all.is_sorted_by_key(|n| Reverse(day_of(n))));
                let mut numbers = all.clone();
                numbers.sort_unstable();
                assert_eq!(numbers, (1..=shots.len() as u32).collect::<Vec<_>>());
                // The newest shots are there before the rest was asked for.
                let first = pages.iter().find(|page| !page.is_empty()).unwrap();
                assert_eq!(day_of(&first[0]), days - 1);
            }
        }
    }

    #[test]
    fn a_card_that_cannot_be_read_now_is_asked_again_and_then_left_with_the_session_up() {
        let fake = Fake::new(Vec::new());
        fake.card(vec![still(1, CREATED, 1, &[ARW])]);
        let mut camera = connect(&fake);
        fake.not_now(2);
        assert_eq!(camera.open_card(Slot::One).unwrap(), [day(TAKEN)]);
        assert_eq!(asked(&fake, DATES).len(), 3);
        fake.not_now(u32::MAX);
        let start = Instant::now();
        let busy = camera.next_shots();
        assert!(matches!(busy, Err(Error::NotNow(code)) if NOT_NOW.contains(&code)));
        assert!(start.elapsed() >= PAUSES.iter().sum());
        assert_eq!(asked(&fake, SHOTS).len(), 1 + PAUSES.len());
        // The session goes on, and so does the listing.
        assert!(camera.shoot().unwrap());
        fake.not_now(0);
        assert_eq!(camera.next_shots().unwrap().unwrap().len(), 1);
        assert_eq!(camera.next_shots().unwrap(), None);
    }

    #[test]
    fn a_card_is_asked_once_the_camera_says_it_can_be_read() {
        let fake = Fake::new(Vec::new());
        fake.card(vec![still(1, CREATED, 1, &[ARW])]);
        fake.change(READABLE, 0);
        let mut camera = connect(&fake);
        // Never while FTP Transfer is on, which the error names.
        let start = Instant::now();
        let locked = camera.open_card(Slot::One).unwrap_err();
        assert!(locked.to_string().contains("FTP Transfer"));
        assert!((MOUNT..2 * MOUNT).contains(&start.elapsed()));
        assert_eq!(camera.next_shots().unwrap(), None);
        // Once it is off, the same session opens the card.
        let mounted = fake.clone();
        std::thread::spawn(move || {
            std::thread::sleep(LOOK);
            assert!(asked(&mounted, DATES).is_empty());
            mounted.change(READABLE, 1);
        });
        let start = Instant::now();
        camera.open_card(Slot::One).unwrap();
        assert!((LOOK..MOUNT / 2).contains(&start.elapsed()));
    }

    #[test]
    fn a_file_comes_byte_for_byte_a_chunk_at_a_time_until_it_is_stopped() {
        let photo: Vec<u8> = (0..5_000_000u32).map(|i| (i ^ i >> 9) as u8).collect();
        let [pair, movie] = &examples();
        let jpeg = &pair.files[0];
        let fake = Fake::new(photo.clone());
        fake.card(vec![pair.clone()]);
        // Over PTP/IP, whose packets are cut otherwise than a chunk is.
        let addr = crate::serve_ptpip(fake.clone()).unwrap();
        let link = PtpIp::connect(addr, "colibri").unwrap();
        let mut camera = Camera::connect(Box::new(link)).unwrap();
        let (mut out, mut told) = (Vec::new(), Vec::new());
        let mut on = |at| {
            told.push(at);
            ControlFlow::Continue(())
        };
        assert!(camera.fetch(pair, jpeg, &mut out, &mut on).unwrap());
        assert!(out == photo);
        assert_eq!(told, [4_194_304, 5_000_000]);
        let expected = [
            vec![0x0001_0007, 0x0100_0001, 0, 0, 0x0040_0000],
            vec![0x0001_0007, 0x0100_0001, 0x0040_0000, 0, 0x800c_4b40],
        ];
        assert_eq!(asked(&fake, PIECE), expected);
        // A piece alone, with the time that comes with it, and none past the end.
        let (start, time) = camera.read(pair, jpeg, 0, 4096).unwrap();
        assert_eq!((&start[..], time), (&photo[..4096], Some(CREATED)));
        assert_eq!(asked(&fake, PIECE)[2][4], 4096);
        assert_eq!(camera.read(pair, jpeg, 5_000_000, 1).unwrap().0, []);
        // Stopped after the first chunk.
        let mut out = Vec::new();
        let mut stop = |_| ControlFlow::Break(());
        assert!(!camera.fetch(pair, jpeg, &mut out, &mut stop).unwrap());
        assert_eq!(out.len(), CHUNK as usize);
        assert_eq!(asked(&fake, PIECE).len(), 4);
        // The last chunk of a file past 4 GiB.
        let params = [0x0002_0001, 0x0100_0001, 0x2a00_0000, 1, 0x8005_f200];
        let last = piece(movie, &movie.files[0], 0x1_2a00_0000, CHUNK);
        assert_eq!(last, Some((params, 389_632)));
    }

    #[test]
    fn a_preview_says_what_it_is_and_one_too_long_ends_the_session() {
        let pair = &examples()[0];
        let raw = &pair.files[1];
        let jpeg = vec![0xff, 0xd8, 0xff, 0xe0];
        let heif = b"\0\0\0\x18ftypheic".to_vec();
        let previewed = |photo: &[u8], size| {
            let fake = Fake::new(photo.to_vec());
            fake.card(vec![pair.clone()]);
            let preview = connect(&fake).preview(pair, raw, size);
            assert_eq!(asked(&fake, PREVIEW)[0][..2], [0x0001_0007, 0x0100_0002]);
            preview
        };
        let small = previewed(&jpeg, Size::Small).unwrap();
        assert_eq!(small, Preview::Jpeg(jpeg.clone()));
        let large = previewed(&heif, Size::Large).unwrap();
        assert_eq!(large, Preview::Heif(heif));
        assert!(matches!(
            previewed(b"none", Size::Small),
            Err(Error::Garbled(_))
        ));
        let long = [jpeg, vec![0; 3 << 20]].concat();
        assert!(previewed(&long, Size::Large).is_ok());
        assert!(matches!(previewed(&long, Size::Small), Err(Error::Link(_))));
        // Over PTP/IP it is refused before it is gathered.
        let fake = Fake::new(long);
        fake.card(vec![pair.clone()]);
        let addr = crate::serve_ptpip(fake).unwrap();
        let link = PtpIp::connect(addr, "colibri").unwrap();
        let mut camera = Camera::connect(Box::new(link)).unwrap();
        let long = camera.preview(pair, raw, Size::Small);
        assert!(matches!(long, Err(Error::Link(why)) if why.contains("more than")));
    }
}
