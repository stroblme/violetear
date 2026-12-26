//! A fake Sony camera for the tests and the window's drills: a PTP responder over memory that
//! answers as an a7C II answered libgphoto2, its device info, extended device info and settings
//! replayed from a recording of 2026-12-17 with a made-up serial, and each of its shots a photo
//! it was handed, the next one each time, with a zero-byte RAW beside it in RAW+JPEG mode, as the generated library's RAWs
//! are. Its live view is a landscape ImageMagick drew at the recorded frame's 1024×680, behind the
//! header the a7C II sent with its frame and the metadata it sent on 2026-12-23, its AF frame at the
//! centre or where it was touched.
//!
//! It keeps the recording's hazards: a shot is counted in `ObjectInMemory` as 1 before 0x8001,
//! reading a file before it counts is refused and noted, and `ObjectAdded` comes after the file
//! was read. A setting written shows only a few reads of the settings later, as a real body takes
//! up to seconds, and a live-view frame asked for too soon is refused, as libgphoto2 found. It
//! says neither that it takes a touch nor that it holds one while the shutter is pressed halfway,
//! for a few reads after and for its first ones, as the a7C II did for a moment.
//!
//! Its card holds the shots it is given, every file being the photo its shot's number counts to or
//! what the test makes of it ([`Fake::card_of`]), and answers as `card.rs` says a camera does, with
//! silence where one was seen to hang. A request for a page of shots, a
//! piece of a file or a preview in any other shape than a camera is known to take fails the test.

use crate::card::{self, Kind, Shot};
use crate::ptp::{self, Container, ObjectInfo, Reader};
use crate::{Error, Prop, Result, Transport, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const DEVICE_INFO: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-deviceinfo.bin");
const EXTENSION: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-extdeviceinfo.bin");
const PROPS: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-props.bin");
/// What came before the JPEG in the a7C II's live-view frame, its offset and length first.
const LIVE_VIEW_HEADER: &[u8] =
    include_bytes!("../tests/fixtures/sony-ilce-7cm2-liveview-header.bin");
/// Where that header places the metadata, which has room for more than the a7C II sent since.
const META: usize = 500;
/// That metadata with the focus area Center, and with a touch, whose AF frame's centre stands at
/// [`AF_CENTRE`] in 1024ths of the touch's grid.
const META_AREA: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-liveview-af.bin");
const META_TOUCH: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-liveview-touch.bin");
const AF_CENTRE: usize = 0x50;
pub(crate) const LIVE_VIEW_JPEG: &[u8] = include_bytes!("../tests/fixtures/liveview.jpg");
/// How often a new live-view frame is ready, 30 a second. That is a guess, as the recording holds
/// a single frame.
const FRAME: Duration = Duration::from_millis(33);
/// How many reads of the settings pass before a setting written shows, and before a touch is taken
/// or said to hold after a half press.
const SETTING_READS: u32 = 3;
/// The a7C II's bulk packet.
const PACKET: usize = 512;
const GENERAL_ERROR: u16 = 0x2002;
const NOT_SUPPORTED: u16 = 0x2005;
const NO_SLOT: u16 = 0x201d;
const OBJECT_ADDED: u16 = 0xc201;
const PROP_CHANGED: u16 = 0xc203;
/// A clock in the layout `Camera::clock` describes, its time made up, and where its zone's offset
/// starts.
const CLOCK: &[u8; 29] = b"\x64\0\0\x0020261224T100000.0\0+0100\0\0";
const CLOCK_ZONE: usize = 22;
/// How far ahead of UTC that clock is, in milliseconds.
const ZONE: i64 = 60 * 60 * 1000;

/// What a file of a shot on the card holds, or its preview of a size.
type Made = dyn Fn(&Shot, Option<card::Size>) -> Vec<u8> + Send;

/// The camera, whose clones share it: one is the transport a session takes, another presses its
/// shutter.
#[derive(Clone)]
pub struct Fake(Arc<Mutex<State>>);

struct State {
    photos: Vec<Vec<u8>>,
    raw: bool,
    /// Every transfer the computer sent but the empty ones.
    sent: Vec<Vec<u8>>,
    /// A command waiting for its data phase.
    waiting: Option<Container>,
    /// The containers to answer with, the first read up to `at`.
    answers: VecDeque<Vec<u8>>,
    at: usize,
    /// Whether the empty transfer after an answer that filled its last packet is still to read.
    empty: bool,
    events: VecDeque<Vec<u8>>,
    /// The files in memory, the first at [`ptp::SHOT_HANDLE`].
    memory: VecDeque<(ObjectInfo, Vec<u8>)>,
    /// Reads of the settings left before the files shot last are counted, which show 1 meanwhile.
    counting: u32,
    /// Whether the shutter is pressed halfway, and what its focus indication reads meanwhile.
    half: bool,
    focus: u8,
    pressed: bool,
    /// Whether it refuses to describe its settings.
    mute: bool,
    /// Whether it takes a touch, the one it holds, on its grid, and all it took.
    touchable: bool,
    touch: Option<(u16, u16)>,
    touches: Vec<(u16, u16)>,
    /// Reads of the settings left before it says how it stands with touches.
    unsettled: u32,
    shots: u32,
    /// Files asked for before the camera counted them.
    early: u32,
    /// The settings as `SDIO_GetAllExtDevicePropInfo` answers them, the recording's at first.
    props: Vec<u8>,
    /// The settings written, each with its value and the reads of the settings left until it
    /// shows.
    writes: Vec<(u16, Vec<u8>, u32)>,
    /// Whether the settings written wait until let go.
    held: bool,
    /// When the last live-view frame was handed over, and how many were.
    frame_at: Option<Instant>,
    frames: u32,
    /// How many live-view frames it still fails.
    refused: u32,
    /// What the last read of the settings said `ObjectInMemory` was, and the live-view frames
    /// asked for since while it said a file waits.
    reported: u16,
    busy: u32,
    /// The shots on its card in slot 1, and whether their days were asked for in this session.
    card: Vec<Shot>,
    opened: bool,
    /// What its files and previews are, where they are not the photo its shot's number counts to.
    made: Option<Box<Made>>,
    /// Whether it takes as long over its card as a real one.
    slow: bool,
    /// What its clock says, and the milliseconds it adds to the start of a page of shots.
    clock: Vec<u8>,
    zone: i64,
    /// How many requests of its card it still answers with "not now".
    not_now: u32,
    /// How many pieces of a file it still hands over before it goes away, and whether it is gone,
    /// which it is until the next session.
    pieces: Option<u32>,
    gone: bool,
}

impl Fake {
    /// A camera in PC Remote mode whose shots are `photo`, a JPEG.
    pub fn new(photo: Vec<u8>) -> Fake {
        Fake::of(vec![photo])
    }

    /// The same whose shots are `photos` in turn, over and over.
    pub fn of(photos: Vec<Vec<u8>>) -> Fake {
        Fake(Arc::new(Mutex::new(State {
            photos,
            raw: false,
            sent: Vec::new(),
            waiting: None,
            answers: VecDeque::new(),
            at: 0,
            empty: false,
            events: VecDeque::new(),
            memory: VecDeque::new(),
            counting: 0,
            half: false,
            focus: 2,
            pressed: false,
            mute: false,
            touchable: true,
            touch: None,
            touches: Vec::new(),
            unsettled: SETTING_READS,
            shots: 0,
            early: 0,
            props: PROPS.to_vec(),
            writes: Vec::new(),
            held: false,
            frame_at: None,
            frames: 0,
            refused: 0,
            reported: 0,
            busy: 0,
            card: Vec::new(),
            opened: false,
            made: None,
            slow: false,
            clock: CLOCK.to_vec(),
            zone: ZONE,
            not_now: 0,
            pieces: None,
            gone: false,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Save a RAW beside each JPEG from now on, or not.
    pub fn raw(&self, raw: bool) {
        self.state().raw = raw;
    }

    /// Have the focus indication read `indication` while the shutter is pressed halfway, 2 being
    /// focus, 3 autofocus failing and 5 searching for ever. A camera without focus fires nothing,
    /// as one does in AF-S with its focus put before the release.
    pub fn focus(&self, indication: u8) {
        self.state().focus = indication;
    }

    /// Take a touch at a point of the live view from now on, or not.
    pub fn touchable(&self, touchable: bool) {
        self.state().touchable = touchable;
    }

    /// Every point touched so far, in order, on the camera's grid of 640 by 480.
    pub fn touches(&self) -> Vec<(u16, u16)> {
        self.state().touches.clone()
    }

    /// Refuse to describe the settings from now on.
    pub fn mute(&self) {
        self.state().mute = true;
    }

    /// Fire the camera's own shutter, which leaves a shot in its memory as one from the computer.
    pub fn press(&self) {
        self.state().shoot(true);
    }

    /// Fire it with only a RAW saved, a zero-byte one, and no JPEG.
    pub fn press_raw(&self) {
        self.state().shoot(false);
    }

    /// Every transfer the computer sent but the empty ones, in order.
    pub fn sent(&self) -> Vec<Vec<u8>> {
        self.state().sent.clone()
    }

    /// How many files were asked for before the camera counted them, which a real body's firmware
    /// may not survive.
    pub fn early(&self) -> u32 {
        self.state().early
    }

    /// Turn a dial on the camera: setting `code` is `value` from now on.
    pub fn change(&self, code: u16, value: i128) {
        let mut state = self.state();
        state.put_value(code, value);
        state.changed();
    }

    /// Offer `choices` for setting `code` from now on, as another lens or mode does.
    pub fn choices(&self, code: u16, choices: &[i128]) {
        let mut state = self.state();
        let (at, n, prop) = find(&state.props, code).expect("the recording describes it");
        let mut form = vec![2];
        form.extend((choices.len() as u16).to_le_bytes());
        for &choice in choices {
            form.extend(ptp::pack(prop.kind, &Value::Int(choice)).unwrap_or_default());
        }
        // After its code, type, two flags, default and value.
        let start = at + 6 + 2 * width(prop.kind);
        state.props.splice(start..at + n, form);
        state.changed();
    }

    /// Hold the settings written from now on until let go, as a busy body does, or let them go.
    pub fn hold(&self, held: bool) {
        self.state().held = held;
    }

    /// Fail the next `n` live-view frames, as a camera that is busy may.
    pub fn refuse_frames(&self, n: u32) {
        self.state().refused = n;
    }

    /// How many live-view frames were handed over.
    pub fn frames(&self) -> u32 {
        self.state().frames
    }

    /// How many live-view frames were asked for after the settings said a file waits in the
    /// camera's memory, which is all a computer can know of it.
    pub fn busy(&self) -> u32 {
        self.state().busy
    }

    /// Hold `shots` on the card in slot 1, each file being the photo its shot's number counts to,
    /// 1 the first, and as long as it.
    pub fn card(&self, shots: Vec<Shot>) {
        self.state().card = shots;
    }

    /// Hold `shots` on that card, each file and each preview being what `made` answers as it is
    /// asked for, so thousands of them take no memory. A file has to be as long as its shot says.
    pub fn card_of(
        &self,
        shots: Vec<Shot>,
        made: impl Fn(&Shot, Option<card::Size>) -> Vec<u8> + Send + 'static,
    ) {
        let mut state = self.state();
        state.card = shots;
        state.made = Some(Box::new(made));
    }

    /// Take as long over each request of the card from now on as the a7C II was measured to over
    /// Wi-Fi on 2026-12-24, or none.
    pub fn slow(&self, slow: bool) {
        self.state().slow = slow;
    }

    /// Have the clock name the zone `offset`, as `+0100`, and say whether it is `summer` time from
    /// now on, and add `zone` milliseconds to the start of a page of shots. The three are set apart,
    /// as whether a camera adds the hour of summer time too is not known.
    pub fn zone(&self, offset: &str, summer: bool, zone: i64) {
        let mut state = self.state();
        state.clock[CLOCK_ZONE..CLOCK_ZONE + offset.len()].copy_from_slice(offset.as_bytes());
        state.clock[CLOCK.len() - 1] = summer.into();
        state.zone = zone;
    }

    /// Hand over so many more `pieces` of files and go away as the next one is asked for, as a camera
    /// out of the network's reach, until the next session is opened.
    pub fn hang_up_after(&self, pieces: u32) {
        self.state().pieces = Some(pieces);
    }

    /// Answer the next `times` requests of the card with "not now".
    pub fn not_now(&self, times: u32) {
        self.state().not_now = times;
    }
}

/// A page of `shots` as a camera sends it, with what a [`Shot`] leaves out filled in as in the two
/// pages this layout was described with.
pub(crate) fn page(shots: &[&Shot]) -> Vec<u8> {
    let mut out = Vec::new();
    let put = |out: &mut Vec<u8>, numbers: &[u32]| {
        out.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
    };
    put(&mut out, &[100]);
    out.extend(1_773_477_000_000u64.to_le_bytes());
    out.extend([0; 128]);
    put(&mut out, &[1, shots.len() as u32]);
    for shot in shots {
        let movie = shot.kind == Kind::Movie;
        // The number a still's name ends in, as 7 for DSC00007.JPG.
        let number = (shot.files.first())
            .and_then(|file| file.name.get(3..8)?.parse().ok())
            .filter(|_| !movie);
        let kind = match shot.kind {
            Kind::Still => 1,
            Kind::Movie => 4,
            Kind::Other => 9,
        };
        let folder = if movie { 0 } else { 100 };
        put(&mut out, &[kind, shot.id, folder, number.unwrap_or(0)]);
        put(&mut out, &[0, 0, 0]);
        let changed_there = shot.taken + shot.changed - shot.created;
        for time in [shot.created, shot.changed, shot.taken, changed_there] {
            out.extend(time.to_le_bytes());
        }
        put(&mut out, &[shot.rating as u32, shot.protected.into(), 0]);
        let marks: &[u8] = if movie { &[1, 2] } else { &[] };
        put(&mut out, &[marks.len() as u32]);
        out.extend(marks);
        put(&mut out, &[shot.files.len() as u32]);
        for file in &shot.files {
            let folder = if movie {
                "M4ROOT/CLIP"
            } else {
                "DCIM/100MSDCF"
            };
            let path = format!("A:/{folder}/{}\0", file.name);
            put(&mut out, &[file.id.into(), path.len() as u32]);
            out.extend(path.as_bytes());
            put(&mut out, &[file.format]);
            out.extend(file.size.to_le_bytes());
            out.extend([if movie { 0x55 } else { 0x11 * file.id as u8 }; 32]);
            match file.pixels {
                Some((width, height)) => put(&mut out, &[1, width, height]),
                None => put(&mut out, &[0]),
            }
            for (numbers, filler) in [(19, 0x3333_3333), (4, 0x4444_4444)] {
                put(&mut out, &[movie.into()]);
                put(&mut out, &vec![filler; if movie { numbers } else { 0 }]);
            }
        }
    }
    out
}

/// Where property `code` starts in the settings `blob`, how long it is and what it says.
fn find(blob: &[u8], code: u16) -> Option<(usize, usize, Prop)> {
    let mut at = 8;
    while let Some((prop, n)) = blob.get(at..).and_then(ptp::sony_prop) {
        if prop.code == code {
            return Some((at, n, prop));
        }
        at += n;
    }
    None
}

/// How many bytes a number of the PTP data type `kind` takes.
fn width(kind: u16) -> usize {
    ptp::pack(kind, &Value::Int(0)).map_or(0, |b| b.len())
}

impl State {
    /// The photo of the shot numbered `number`, 1 the first.
    fn photo(&self, number: u32) -> &[u8] {
        &self.photos[(number as usize - 1) % self.photos.len()]
    }

    /// What a file of `shot` holds, or its preview of `size`.
    fn made(&self, shot: &Shot, size: Option<card::Size>) -> Vec<u8> {
        match &self.made {
            Some(made) => made(shot, size),
            None => self.photo(shot.id).to_vec(),
        }
    }

    /// Let the time pass that a request of the card takes a slow camera.
    fn takes(&self, ms: u64) {
        if self.slow {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }

    fn shoot(&mut self, jpeg: bool) {
        self.shots += 1;
        let name = format!("DSC{:05}", self.shots);
        if self.raw || !jpeg {
            self.put(format!("{name}.ARW"), ptp::SONY_RAW, Vec::new());
        }
        if jpeg {
            let photo = self.photo(self.shots).to_vec();
            self.put(format!("{name}.JPG"), ptp::JPEG, photo);
        }
        self.counting = 1;
        self.changed();
    }

    fn put(&mut self, name: String, format: u16, bytes: Vec<u8>) {
        let size = bytes.len() as u32;
        self.memory
            .push_back((ObjectInfo { format, size, name }, bytes));
    }

    /// Set the current value of property `code` to `value`, where the recording describes it.
    fn put_value(&mut self, code: u16, value: i128) {
        if let Some((at, _, prop)) = find(&self.props, code) {
            let (at, n) = (at + 6 + width(prop.kind), width(prop.kind));
            self.props[at..at + n].copy_from_slice(&value.to_le_bytes()[..n]);
        }
    }

    /// Tell the computer a setting changed.
    fn changed(&mut self) {
        (self.events).push_back(ptp::operation(ptp::EVENT, PROP_CHANGED, u32::MAX, &[0]));
    }

    /// The settings as they read now, with the settings written whose time came.
    fn read_props(&mut self) -> Vec<u8> {
        for write in self.writes.iter_mut().filter(|_| !self.held) {
            write.2 -= 1;
        }
        let (due, waiting) = std::mem::take(&mut self.writes)
            .into_iter()
            .partition(|w| w.2 == 0);
        self.writes = waiting;
        for (code, bytes, _) in due {
            let kind = find(&self.props, code).map(|(_, _, p)| p.kind);
            // The aperture comes in 32 bits for its 16, whose low half holds it.
            if let Some(Value::Int(v)) = kind.and_then(|kind| Reader::new(&bytes).value(kind)) {
                self.put_value(code, v);
                self.changed();
            }
        }
        self.reported = self.in_memory();
        self.put_value(ptp::OBJECT_IN_MEMORY, self.reported.into());
        let indication = if self.half { self.focus } else { 1 };
        self.put_value(ptp::FOCUS_FOUND, indication.into());
        let settled = self.settled();
        self.put_value(ptp::TOUCH_TAKEN, (self.touchable && settled).into());
        self.put_value(ptp::TOUCH_HELD, (self.touch.is_some() && settled).into());
        self.unsettled = self.unsettled.saturating_sub(1);
        self.counting = self.counting.saturating_sub(1);
        self.props.clone()
    }

    /// Whether it says how it stands with touches, which it does not around a half press.
    fn settled(&self) -> bool {
        !self.half && self.unsettled == 0
    }

    /// The live view's next frame: the recorded header, its JPEG's length put right, with the
    /// metadata as the camera stands, and the JPEG.
    fn frame(&mut self) -> Vec<u8> {
        self.frames += 1;
        self.frame_at = Some(Instant::now());
        let mut frame = LIVE_VIEW_HEADER.to_vec();
        frame[4..8].copy_from_slice(&(LIVE_VIEW_JPEG.len() as u32).to_le_bytes());
        frame[12..16].copy_from_slice(&(META_TOUCH.len() as u32).to_le_bytes());
        let meta = &mut frame[META..META + META_TOUCH.len()];
        meta.copy_from_slice(META_AREA);
        if let Some((x, y)) = self.touch {
            meta.copy_from_slice(META_TOUCH);
            let centre = [x, y].map(|at| (u32::from(at) * 1024).to_le_bytes());
            meta[AF_CENTRE..AF_CENTRE + 8].copy_from_slice(&centre.concat());
        }
        frame.extend(LIVE_VIEW_JPEG);
        frame
    }

    /// What `ObjectInMemory` says now.
    fn in_memory(&self) -> u16 {
        match (self.counting, self.memory.len()) {
            (1.., _) => 1,
            (_, 0) => 0,
            (_, n) => 0x8000 + n as u16,
        }
    }

    /// What a request of the card is answered with, its data, its response's code and that one's
    /// parameters, or `None` for the silence a camera falls into.
    fn card_answer(&mut self, code: u16, params: &[u32]) -> Option<(Vec<u8>, u16, Vec<u32>)> {
        if self.not_now > 0 {
            self.not_now -= 1;
            let busy = card::NOT_NOW[self.not_now as usize % 2];
            return Some((Vec::new(), busy, Vec::new()));
        }
        let named = |shot: &&Shot| shot.id == params[0];
        let (data, sent) = match (code, params) {
            (card::DATES, &[1]) => {
                self.opened = true;
                // Each day by the time of a shot of it, as the a7C II names one.
                let mut days: Vec<u64> = Vec::new();
                for shot in &self.card {
                    if !days
                        .iter()
                        .any(|d| d / 86_400_000 == shot.taken / 86_400_000)
                    {
                        days.push(shot.taken);
                    }
                }
                let mut data = (days.len() as u32).to_le_bytes().to_vec();
                data.extend(days.iter().flat_map(|d| d.to_le_bytes()));
                (data, Vec::new())
            }
            (card::DATES, _) => return Some((Vec::new(), NO_SLOT, Vec::new())),
            (card::SHOTS, &[low, high, 100, 1, 0]) => {
                assert!(self.opened, "the slot's days were not asked for first");
                // The shots taken at or after the start by its own clock, as measured on the a7C II.
                let start = (u64::from(high) << 32 | u64::from(low)) as i64 + self.zone;
                let mut from_start: Vec<&Shot> = (self.card.iter())
                    .filter(|s| s.taken as i64 >= start)
                    .collect();
                from_start.sort_by_key(|s| s.taken);
                from_start.truncate(card::PAGE);
                if from_start.is_empty() {
                    return None;
                }
                // The listing of 4008 shots came in 11 s.
                self.takes(270);
                (page(&from_start), Vec::new())
            }
            (card::PIECE, &[_, selector, low, high, len]) => {
                let shot = (self.card.iter().find(named)).expect("a shot on the card");
                let file = shot
                    .files
                    .iter()
                    .find(|f| 1 << 24 | u32::from(f.id) == selector);
                let size = file.expect("a file of the shot").size;
                let (last, len) = (len >> 31 == 1, u64::from(len & !(1 << 31)));
                let at = u64::from(high) << 32 | u64::from(low);
                assert!(
                    len > 0 && at + len <= size,
                    "{len} bytes from {at} of {size}"
                );
                assert_eq!(last, at + len == size, "its last bytes are marked as such");
                let changed = [shot.changed as u32, (shot.changed >> 32) as u32];
                // 0.7 MB/s.
                self.takes(len / 700);
                let bytes = self.made(shot, None)[at as usize..(at + len) as usize].to_vec();
                (bytes, changed.to_vec())
            }
            (card::PREVIEW, &[_, selector, size @ (1 | 2)]) => {
                let shot = (self.card.iter().find(named)).expect("a shot on the card");
                let named = |f: &&card::File| 1 << 24 | u32::from(f.id) == selector;
                let file = shot.files.iter().find(named).expect("a file of the shot");
                let size = match size {
                    1 => card::Size::Small,
                    _ => card::Size::Large,
                };
                self.takes(match (size, file.format) {
                    // From 0.6 to 8 s, with nothing to tell which.
                    (card::Size::Large, _) => [600, 900, 1500, 3000, 8000][shot.id as usize % 5],
                    (card::Size::Small, card::ARW) => 200,
                    (card::Size::Small, _) => 500,
                });
                (self.made(shot, Some(size)), Vec::new())
            }
            _ => panic!("no camera is asked {code:#06x} with {params:x?}"),
        };
        Some((data, ptp::OK, sent))
    }

    /// Answer `command`, whose data phase was `data`.
    fn answer(&mut self, command: &Container, data: &[u8]) {
        let params = command.params();
        if [card::DATES, card::SHOTS, card::PIECE, card::PREVIEW].contains(&command.code) {
            if let Some((data, code, sent)) = self.card_answer(command.code, &params) {
                if code == ptp::OK {
                    (self.answers).push_back(ptp::data(command.code, command.tid, &data));
                }
                (self.answers).push_back(ptp::operation(ptp::RESPONSE, code, command.tid, &sent));
            }
            return;
        }
        if command.code == ptp::OPEN_SESSION {
            self.opened = false;
            // What the last session left unread as its link broke.
            self.answers.clear();
            (self.at, self.empty) = (0, false);
        }
        let control = params.first().map(|&b| b as u16);
        let (reply, code): (Option<Vec<u8>>, u16) = match command.code {
            ptp::OPEN_SESSION | ptp::CLOSE_SESSION => (None, ptp::OK),
            ptp::SDIO_SET_EXT_DEVICE_PROP_VALUE => {
                if let Some(&code) = params.first() {
                    (self.writes).push((code as u16, data.to_vec(), SETTING_READS));
                }
                (None, ptp::OK)
            }
            ptp::GET_DEVICE_INFO => (Some(DEVICE_INFO.to_vec()), ptp::OK),
            card::CLOCK => (Some(self.clock.clone()), ptp::OK),
            ptp::SDIO_CONNECT => (Some(vec![0; 8]), ptp::OK),
            ptp::SDIO_GET_EXT_DEVICE_INFO => (Some(EXTENSION.to_vec()), ptp::OK),
            ptp::SDIO_CONTROL_DEVICE
                if matches!(control, Some(ptp::TOUCH | ptp::CANCEL_TOUCH)) && !self.settled() =>
            {
                (None, GENERAL_ERROR)
            }
            ptp::SDIO_CONTROL_DEVICE => {
                let pressed = data.first() == Some(&2);
                match control {
                    Some(ptp::HALF_PRESS) => {
                        self.half = pressed;
                        self.unsettled = SETTING_READS;
                    }
                    Some(ptp::TOUCH) => {
                        let mut r = Reader::new(data);
                        self.touch = r.u16().zip(r.u16()).map(|(y, x)| (x, y));
                        self.touches.extend(self.touch);
                    }
                    Some(ptp::CANCEL_TOUCH) => self.touch = None,
                    Some(ptp::FULL_PRESS) if pressed => self.pressed = true,
                    Some(ptp::FULL_PRESS)
                        if std::mem::take(&mut self.pressed) && matches!(self.focus, 2 | 6) =>
                    {
                        self.shoot(true)
                    }
                    _ => {}
                }
                (None, ptp::OK)
            }
            ptp::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO if self.mute => (None, GENERAL_ERROR),
            ptp::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO => (Some(self.read_props()), ptp::OK),
            ptp::GET_OBJECT_INFO | ptp::GET_OBJECT if params.first() == Some(&ptp::LIVE_VIEW) => {
                if self.reported != 0 {
                    self.busy += 1;
                }
                // As the a7C II described its frame.
                let info = ObjectInfo {
                    format: ptp::JPEG,
                    size: 0x4b000,
                    name: "DSC09999.JPG".into(),
                };
                match command.code {
                    ptp::GET_OBJECT_INFO => (Some(info.pack()), ptp::OK),
                    _ if self.refused > 0 => {
                        self.refused -= 1;
                        (None, GENERAL_ERROR)
                    }
                    _ if self.frame_at.is_some_and(|at| at.elapsed() < FRAME) => {
                        (None, ptp::ACCESS_DENIED)
                    }
                    _ => (Some(self.frame()), ptp::OK),
                }
            }
            ptp::GET_OBJECT_INFO | ptp::GET_OBJECT if params.first() == Some(&ptp::SHOT_HANDLE) => {
                match (self.in_memory() > 0x8000, command.code) {
                    (false, _) => {
                        self.early += 1;
                        (None, GENERAL_ERROR)
                    }
                    (true, ptp::GET_OBJECT_INFO) => {
                        (self.memory.front().map(|(i, _)| i.pack()), ptp::OK)
                    }
                    (true, _) => {
                        let bytes = self.memory.pop_front().map(|(_, b)| b).unwrap_or_default();
                        let added = [ptp::SHOT_HANDLE];
                        (self.events).push_back(ptp::operation(
                            ptp::EVENT,
                            OBJECT_ADDED,
                            u32::MAX,
                            &added,
                        ));
                        (Some(bytes), ptp::OK)
                    }
                }
            }
            _ => (None, NOT_SUPPORTED),
        };
        if let Some(reply) = reply {
            (self.answers).push_back(ptp::data(command.code, command.tid, &reply));
        }
        let extra: &[u32] = match command.code {
            // As the a7C II answered.
            ptp::SDIO_GET_EXT_DEVICE_INFO => &[0x136],
            _ => &[],
        };
        (self.answers).push_back(ptp::operation(ptp::RESPONSE, code, command.tid, extra));
    }
}

impl Transport for Fake {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let mut state = self.state();
        if bytes.is_empty() {
            return Ok(());
        }
        state.sent.push(bytes.to_vec());
        let container = Container::parse(bytes).ok_or(Error::Garbled("a container"))?;
        state.gone &= container.code != ptp::OPEN_SESSION;
        if container.code == card::PIECE
            && let Some(left) = state.pieces
        {
            state.pieces = left.checked_sub(1);
            state.gone = left == 0;
        }
        if state.gone {
            return Err(Error::Link("the fake camera hung up".into()));
        }
        match container.kind {
            ptp::COMMAND
                if matches!(
                    container.code,
                    ptp::SDIO_CONTROL_DEVICE | ptp::SDIO_SET_EXT_DEVICE_PROP_VALUE
                ) =>
            {
                state.waiting = Some(container)
            }
            ptp::COMMAND => state.answer(&container, &[]),
            _ => match state.waiting.take() {
                Some(command) if command.tid == container.tid => {
                    state.answer(&command, &container.payload)
                }
                _ => return Err(Error::Garbled("data with no command")),
            },
        }
        Ok(())
    }

    fn read(&mut self, max: usize) -> Result<Vec<u8>> {
        assert!(
            max > 0 && max.is_multiple_of(PACKET),
            "a read of {max} bytes"
        );
        let mut state = self.state();
        if std::mem::take(&mut state.empty) {
            return Ok(Vec::new());
        }
        let at = state.at;
        let Some(answer) = state.answers.front() else {
            return Err(Error::Link("the fake camera has nothing to say".into()));
        };
        let n = max.min(answer.len() - at);
        let (chunk, len) = (answer[at..at + n].to_vec(), answer.len());
        state.at += n;
        if state.at == len {
            state.answers.pop_front();
            state.at = 0;
            // A read filled to its end does not wait for the empty packet after it.
            state.empty = len.is_multiple_of(PACKET) && n == max;
        }
        Ok(chunk)
    }

    fn event(&mut self, wait: Duration) -> Result<Option<Vec<u8>>> {
        let event = self.state().events.pop_front();
        if event.is_none() {
            std::thread::sleep(wait);
        }
        Ok(event)
    }

    fn packet(&self) -> usize {
        PACKET
    }
}
