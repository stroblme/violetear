// Ported from libgphoto2 (LGPL-2.1-or-later): Sony's connect, capture and live view of
// camlibs/ptp2/library.c (camera_init, camera_sony_capture, camera_wait_for_event,
// camera_capture_preview), its settings written as config.c's _put_Sony_* write them, the
// transactions of ptp.c and the framing of usb.c.
//
// Copyright (C) 2001-2005 Mariusz Woloszyn <emsi@ipartners.pl>
// Copyright (C) 2003-2026 Marcus Meissner <marcus@jet.franken.de>
// Copyright (C) 2005 Hubert Figuiere <hfiguiere@teaser.fr>
// Copyright (C) 2006-2008 Linus Walleij <triad@df.lth.se>
// Copyright (C) 2009-2024 Axel Waggershauser <awagger@web.de>
//
// libgphoto2 is licensed "under the terms of the GNU Lesser General Public License as published by
// the Free Software Foundation; either version 2 of the License, or (at your option) any later
// version", and LGPL-2.1 §3 lets this copy be under the GPL-3.0-or-later violetear is under.

//! Tethering a Sony Alpha through violetear's own PTP (user decisions 2026-12-17): a session that
//! takes the camera over as Sony's remote, presses its shutter and downloads each shot, a shot
//! fired on the camera's own shutter as well, fetches its live view and changes its settings.
//!
//! The camera is reached through a [`Transport`], USB on `nusb` (`usb.rs`) or the fake camera of
//! the tests and drills (`fake.rs`). Everything here blocks, so a window runs it on a thread.

pub mod card;
pub mod ftp;
// The desktop logs in through the system's `ssh` and leaves this out.
#[cfg(feature = "login")]
pub mod login;
pub mod mac;
mod ptp;
mod ptpip;
mod settings;
pub mod ssh;
// The phone reaches the camera over Wi-Fi alone, and nusb lists no devices on Android.
#[cfg(not(target_os = "android"))]
mod usb;

#[cfg(any(test, feature = "fake"))]
mod fake;
#[cfg(all(feature = "fake", feature = "login"))]
pub mod stand_in;

#[cfg(any(test, feature = "fake"))]
pub use fake::Fake;
pub use ptp::{AfFrame, DeviceInfo, FOCUS_FOUND, Form, Frame, Prop, Value};
pub use ptpip::PtpIp;
#[cfg(any(test, feature = "fake"))]
pub use ptpip::serve as serve_ptpip;
pub use settings::{EXPOSURE_BIAS, F_NUMBER, FOCUS_MODE, ISO, SETTINGS, SHUTTER_SPEED, label};
pub use ssh::Forward;
#[cfg(target_os = "linux")]
pub use usb::Plugged;
#[cfg(not(target_os = "android"))]
pub use usb::{Found, Usb, find};

use std::time::{Duration, Instant};

/// Why the camera cannot be reached, read as the end of "Cannot <what>: <why>".
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The link to the camera failed, its USB or its network.
    #[error("{0}")]
    Link(String),
    /// The camera at the address offers another SSH key than the one trusted for it.
    #[error("the camera’s key is not the one trusted")]
    Key,
    /// Another program holds the camera's interface.
    #[error("another program holds the camera, as GNOME holds a camera it mounted")]
    Busy,
    #[error("the camera refused to {what} (0x{code:04x})")]
    Refused { what: &'static str, code: u16 },
    #[error("the camera sent {0} that does not read")]
    Garbled(&'static str),
    /// The camera speaks no Sony remote, as in MTP or Mass Storage mode.
    #[error("the camera is not in PC Remote mode")]
    NotRemote,
    /// A point to focus at was asked of a camera that focuses by hand.
    #[error("the camera is set to manual focus")]
    ManualFocus,
    /// The camera takes no point to focus at now.
    #[error("the camera takes no focus point right now")]
    NoPoint,
    /// The camera lets nobody at its card for the moment, as while somebody uses its menu. The
    /// session goes on, so the same can be asked again later.
    #[error("the camera cannot get at its card right now (0x{0:04x})")]
    NotNow(u16),
    /// The camera says that its card cannot be read, as an a7C II does for as long as its FTP
    /// Transfer is on. The session goes on, and the card can be opened again later.
    #[error("the camera does not let its card be read, as while FTP Transfer is on")]
    Locked,
    #[error("the camera has no card in this slot (0x{0:04x})")]
    NoCard(u16),
    /// A page of the card's shots without the shot it was asked from, so some between the two may be
    /// missing. The listing ends there, while the session goes on.
    #[error("its photos no longer follow on from those listed before, so list the card anew")]
    OutOfStep,
    /// What a file of the card is written to failed, a full disk above all.
    #[error("{0}")]
    Write(std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// How PTP reaches the camera: its bulk pipes and its interrupt pipe, a transfer at a time.
pub trait Transport: Send {
    /// Send `bytes` as one transfer on the bulk OUT pipe.
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
    /// Receive one transfer of up to `max` bytes, a multiple of [`Transport::packet`], from the
    /// bulk IN pipe, ended early by a short packet.
    fn read(&mut self, max: usize) -> Result<Vec<u8>>;
    /// Receive one event from the interrupt pipe, waiting up to `wait` for it.
    fn event(&mut self, wait: Duration) -> Result<Option<Vec<u8>>>;
    /// The bulk pipes' packet size.
    fn packet(&self) -> usize;
    /// Refuse an answer of more than `max` bytes from now on, for a link that gathers a whole
    /// answer before [`Transport::read`] hands it out, where the session could check it only then.
    fn limit(&mut self, _max: usize) {}
}

/// A file of a shot, under the name the camera gave it, as `DSC09145.JPG`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// What one press of the shutter made: a JPEG, a RAW or the two, sharing their stem.
pub type Shot = Vec<File>;

/// How long a file waits for a partner of its stem before it lands alone, since a RAW+JPEG pair
/// comes as two files that may not be counted at once.
const SETTLE: Duration = Duration::from_secs(1);
/// How long the shutter is held for focus at most. libgphoto2 holds it for a second, which in a
/// dark room let go before the a7C II found focus, so this leaves autofocus three.
const FOCUS: Duration = Duration::from_secs(3);
/// How long the camera is given to take a point or let go of one, and how long one counts as held
/// after the camera said so, since the a7C II says neither for a moment around a half press.
const MOMENT: Duration = Duration::from_secs(1);
/// How long a touch comes before the half press that focuses there, since the a7C II's AF frame
/// took up to 126 ms to follow one.
const TOUCHED: Duration = Duration::from_millis(150);
/// The most one bulk read asks for, a multiple of any packet size.
const CHUNK: usize = 1 << 20;
/// The most files one poll downloads, so a long burst fired on the camera never keeps a press
/// of Shoot waiting for all of it.
const BATCH: usize = 16;

/// A session with a Sony camera taken over as its remote.
pub struct Camera {
    link: Box<dyn Transport>,
    tid: u32,
    /// What a read brought past the container it ended, the start of the next.
    rest: Vec<u8>,
    pub info: DeviceInfo,
    /// The Sony protocol the camera speaks, 300 for 3.00 and 200 for 2.
    pub protocol: u16,
    /// The files downloaded whose partner may still come.
    held: Pairs<File>,
    /// Every property as the camera described it last.
    props: Vec<Prop>,
    /// When the camera last held a point to focus at.
    point: Option<Instant>,
    /// What [`Camera::focused`] answers.
    focused: bool,
    /// The card [`Camera::open_card`] found shots on.
    card: Option<card::Card>,
}

impl Camera {
    /// Open a session on the camera behind `link` and take it over as libgphoto2 does: its device
    /// info, Sony's connect phases 1 and 2, its extended device info at protocol 3.00 where it
    /// speaks that and 2 otherwise, phase 3, and the computer's settings put before its dials.
    pub fn connect(link: Box<dyn Transport>) -> Result<Camera> {
        let mut camera = Camera::connect_plain(link)?;
        let code = ptp::PRIORITY_MODE.into();
        let set = ptp::SDIO_SET_EXT_DEVICE_PROP_VALUE;
        // A body that keeps its dials first still shoots, as libgphoto2 only logs this failing.
        if let Err(e) = camera.transact("put the computer first", set, &[code], Some(&[1])) {
            tracing::debug!("the camera keeps its dials first: {e}");
        }
        Ok(camera)
    }

    /// Connect as [`Camera::connect`] does but for its last step, which leaves the camera's dials
    /// first.
    pub fn connect_plain(link: Box<dyn Transport>) -> Result<Camera> {
        let mut camera = Camera {
            link,
            tid: 0,
            rest: Vec::new(),
            info: DeviceInfo::default(),
            protocol: 200,
            held: Pairs(Vec::new()),
            props: Vec::new(),
            point: None,
            focused: false,
            card: None,
        };
        camera.transact("open a session", ptp::OPEN_SESSION, &[1], None)?;
        let (info, _) = camera.transact("say who it is", ptp::GET_DEVICE_INFO, &[], None)?;
        camera.info = DeviceInfo::parse(&info).ok_or(Error::Garbled("its device info"))?;
        if camera.info.vendor != ptp::VENDOR_SONY
            || !(camera.info.operations).contains(&ptp::SDIO_GET_EXT_DEVICE_INFO)
        {
            return Err(Error::NotRemote);
        }
        camera.sdio_connect(1)?;
        camera.sdio_connect(2)?;
        // Asked again while it sends nothing, as libgphoto2 asks up to 20 times.
        for _ in 0..20 {
            let asked = [ptp::SONY_PROTOCOL_3.into(), 1];
            let what = "say what it offers";
            let (data, _) = camera.transact(what, ptp::SDIO_GET_EXT_DEVICE_INFO, &asked, None)?;
            if let Some((version, _)) = ptp::sony_extension(&data) {
                camera.protocol = if version == ptp::SONY_PROTOCOL_3 {
                    300
                } else {
                    200
                };
                break;
            }
        }
        camera.sdio_connect(3)?;
        Ok(camera)
    }

    fn sdio_connect(&mut self, phase: u32) -> Result<()> {
        let params = [phase, 0, 0];
        (self.transact("connect", ptp::SDIO_CONNECT, &params, None)).map(drop)
    }

    /// Every property as the camera described it last, which [`Camera::poll`] reads afresh.
    pub fn props(&self) -> &[Prop] {
        &self.props
    }

    fn read_props(&mut self) -> Result<()> {
        let op = ptp::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO;
        let (blob, _) = self.transact("describe its settings", op, &[], None)?;
        self.props = ptp::sony_props(&blob);
        if ptp::number(&self.props, ptp::TOUCH_HELD) == Some(1) {
            self.point = Some(Instant::now());
        }
        match ptp::number(&self.props, FOCUS_FOUND) {
            Some(2 | 6) => self.focused = true,
            // Idle, which it is again once the shutter is let go.
            Some(1) | None => {}
            Some(_) => self.focused = false,
        }
        Ok(())
    }

    /// Press the shutter halfway and fully, hold it until the camera says it has focus or found
    /// none, or for [`FOCUS`], unless it focuses by hand, and let go, as libgphoto2 does. Answers
    /// whether it had focus, since a camera that needs focus to fire fires nothing without. The
    /// shot comes from [`Camera::poll`], as one fired on the camera's own shutter does.
    pub fn shoot(&mut self) -> Result<bool> {
        self.press(&[ptp::HALF_PRESS, ptp::FULL_PRESS])
    }

    /// Press the shutter halfway, hold it as [`Camera::shoot`] does and let go, which focuses
    /// without a shot, answering whether it had focus.
    pub fn focus(&mut self) -> Result<bool> {
        self.press(&[ptp::HALF_PRESS])
    }

    /// Focus at the point `x`, `y` of the live view, fractions of its image from the top left, by a
    /// touch there and a half press, answering whether it had focus as [`Camera::focus`] does.
    ///
    /// The camera holds the point, so a shot focuses there too, until [`Camera::cancel_point`].
    /// It is asked nothing where it focuses by hand ([`Error::ManualFocus`]) or takes no touch for
    /// [`MOMENT`] ([`Error::NoPoint`]).
    pub fn focus_at(&mut self, x: f64, y: f64) -> Result<bool> {
        self.read_props()?;
        if ptp::number(&self.props, FOCUS_MODE) == Some(1) {
            return Err(Error::ManualFocus);
        }
        if !self.awaits(ptp::TOUCH_TAKEN, 1)? {
            return Err(Error::NoPoint);
        }
        let point = ptp::touch(x, y);
        match self.control("focus at a point", ptp::TOUCH, &point) {
            Err(Error::Refused { .. }) => return Err(Error::NoPoint),
            touched => touched?,
        }
        self.point = Some(Instant::now());
        std::thread::sleep(TOUCHED);
        self.focus()
    }

    /// Whether the camera holds a point to focus at, one of [`Camera::focus_at`] or one touched on
    /// the camera itself.
    pub fn point_holds(&self) -> bool {
        self.point.is_some_and(|at| at.elapsed() < MOMENT)
    }

    /// Whether the last press of the shutter found focus, one on the camera itself among them, and
    /// no point was cancelled since.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Let go of the point the camera holds, if it holds one, which leaves the focus to its own
    /// focus area again.
    pub fn cancel_point(&mut self) -> Result<()> {
        if self.awaits(ptp::TOUCH_HELD, 1)? {
            // A button, pressed and let go.
            for value in [2u16, 1] {
                let what = "let go of the point";
                self.control(what, ptp::CANCEL_TOUCH, &value.to_le_bytes())?;
            }
            self.awaits(ptp::TOUCH_HELD, 0)?;
        }
        (self.point, self.focused) = (None, false);
        Ok(())
    }

    /// Wait up to [`MOMENT`] for property `code` to read `value`, answering whether it does.
    fn awaits(&mut self, code: u16, value: i128) -> Result<bool> {
        let start = Instant::now();
        while ptp::number(&self.props, code) != Some(value) {
            if start.elapsed() >= MOMENT {
                return Ok(false);
            }
            self.read_props()?;
        }
        Ok(true)
    }

    /// Press `buttons` in turn, hold them for focus and let go of each, the last first, before any
    /// error is passed on, since the camera would hold its shutter pressed otherwise.
    fn press(&mut self, buttons: &[u16]) -> Result<bool> {
        let held = self.point_holds();
        let mut focused = (buttons.iter())
            .try_for_each(|&button| self.button(button, 2))
            .and_then(|()| self.hold_for_focus());
        for &button in buttons.iter().rev() {
            let let_go = self.button(button, 1);
            focused = focused.and_then(|focused| let_go.map(|()| focused));
        }
        self.focused = matches!(focused, Ok(true));
        // The point outlasts the press, however long the camera did not say so meanwhile.
        if held {
            self.point = Some(Instant::now());
        }
        focused
    }

    /// Wait until the camera's focus indication says it has focus or found none, or [`FOCUS`] has
    /// passed, and answer whether it had focus. A camera that focuses by hand has, and so has one
    /// that holds a file already, since it fired.
    ///
    /// The indication reads 2 for focus in AF-S and 6 in AF-C, 3 where autofocus failed and 1 or
    /// 5 while it is idle or searching, as Alpha-Fairy found on newer Alphas. libgphoto2 lets go at
    /// 2 or 3 as well, reading 3 as focus on an RX0, whose lens has a fixed focus.
    fn hold_for_focus(&mut self) -> Result<bool> {
        let start = Instant::now();
        self.read_props()?;
        if ptp::number(&self.props, FOCUS_MODE) == Some(1) {
            return Ok(true);
        }
        loop {
            if self.holds_files() {
                return Ok(true);
            }
            match ptp::number(&self.props, FOCUS_FOUND) {
                Some(2 | 6) => return Ok(true),
                Some(3) => return Ok(false),
                _ if start.elapsed() >= FOCUS => return Ok(false),
                _ => self.read_props()?,
            }
        }
    }

    /// Ask the camera to change setting `code` to `value`, which shows in [`Camera::props`] only
    /// once the camera took it, and that may take seconds. A body of protocol 3 takes the value
    /// itself, as libgphoto2 sets it.
    // ponytail: protocol 2 bodies step a setting through ControlDevice (libgphoto2's
    // _put_sony_value_*), which is left out until violetear meets one, and how one answers this is
    // untested.
    pub fn set(&mut self, code: u16, value: &Value) -> Result<()> {
        let kind = match self.props.iter().find(|p| p.code == code) {
            // libgphoto2 writes the aperture in 32 bits, though the camera describes it in 16.
            Some(_) if code == F_NUMBER => 6,
            Some(prop) => prop.kind,
            None => return Err(Error::Garbled("a setting it never described")),
        };
        let data = ptp::pack(kind, value).ok_or(Error::Garbled("a setting that is no number"))?;
        let set = ptp::SDIO_SET_EXT_DEVICE_PROP_VALUE;
        (self.transact("change the setting", set, &[code.into()], Some(&data))).map(drop)
    }

    /// The live view's next frame, or `None` while the camera has none ready or its
    /// settings last read said a file waits in its memory, as libgphoto2 reads it: the frame's
    /// info, then the frame.
    ///
    /// libgphoto2 asks again for up to 50 tries, which here is the caller's next turn, so a press
    /// of Shoot never waits behind it.
    pub fn frame(&mut self) -> Result<Option<Frame>> {
        // Unread files stall the camera, and no recording shows a frame read meanwhile is safe.
        if self.holds_files() {
            return Ok(None);
        }
        let handle = [ptp::LIVE_VIEW];
        let not_yet = |e: &Error| {
            matches!(e, Error::Refused { code, .. }
                if [ptp::INVALID_OBJECT_HANDLE, ptp::ACCESS_DENIED].contains(code))
        };
        let what = "describe its live view";
        match self.transact(what, ptp::GET_OBJECT_INFO, &handle, None) {
            Err(e) if not_yet(&e) => return Ok(None),
            answer => answer?,
        };
        let frame = match self.transact("hand over its live view", ptp::GET_OBJECT, &handle, None) {
            Err(e) if not_yet(&e) => return Ok(None),
            answer => answer?.0,
        };
        let frame = ptp::live_view(&frame).ok_or(Error::Garbled("a live-view frame"))?;
        Ok(Some(frame))
    }

    /// Whether the settings last read say that a file waits in the camera's memory, or is about to.
    pub fn holds_files(&self) -> bool {
        ptp::number(&self.props, ptp::OBJECT_IN_MEMORY).is_some_and(|n| n != 0)
    }

    /// Press `button` where `value` is 2 and let go of it where it is 1.
    fn button(&mut self, button: u16, value: u16) -> Result<()> {
        self.control("press the shutter", button, &value.to_le_bytes())
    }

    fn control(&mut self, what: &'static str, control: u16, data: &[u8]) -> Result<()> {
        let op = ptp::SDIO_CONTROL_DEVICE;
        (self.transact(what, op, &[control.into()], Some(data))).map(drop)
    }

    /// Wait up to `wait` for the camera's news, read its settings afresh, download what waits in
    /// its memory and answer the shots complete by now: files sharing a stem, or one that waited
    /// [`SETTLE`] for a partner.
    ///
    /// The camera counts the files it holds in `ObjectInMemory`, from 0x8001 once one can be read,
    /// each from one handle in turn. An event only says to look, since libgphoto2 found a file
    /// read before the count says so crashes the firmware, and the a7C II sent its `ObjectAdded`
    /// after its file was read.
    pub fn poll(&mut self, wait: Duration) -> Result<Vec<Shot>> {
        self.news(wait)?;
        for _ in 0..BATCH {
            self.read_props()?;
            // A blob read short of the count would read as no shot for ever.
            let count = ptp::number(&self.props, ptp::OBJECT_IN_MEMORY)
                .ok_or(Error::Garbled("settings without the count of its files"))?;
            if count <= 0x8000 {
                break;
            }
            let handle = [ptp::SHOT_HANDLE];
            let what = "say what it shot";
            let (info, _) = self.transact(what, ptp::GET_OBJECT_INFO, &handle, None)?;
            let info = ptp::ObjectInfo::parse(&info).ok_or(Error::Garbled("a shot's info"))?;
            let (bytes, _) = self.transact("hand over a shot", ptp::GET_OBJECT, &handle, None)?;
            let name = match info.name.len() {
                // A file with no name of its own, as libgphoto2 names one.
                0..=4 if info.format == ptp::SONY_RAW => format!("capt{:04}.ARW", self.tid),
                0..=4 => format!("capt{:04}.JPG", self.tid),
                _ => info.name,
            };
            self.held.push(name.clone(), File { name, bytes });
        }
        Ok(self.held.complete(Instant::now(), &[]))
    }

    /// Wait and read the settings as [`Camera::poll`] does, but leave every file in the camera's
    /// memory, for a computer with no room for more.
    pub fn look(&mut self, wait: Duration) -> Result<()> {
        self.news(wait)?;
        self.read_props()
    }

    /// Wait up to `wait` for an event and take those that came with it.
    fn news(&mut self, wait: Duration) -> Result<()> {
        if self.link.event(wait)?.is_some() {
            while self.link.event(Duration::ZERO)?.is_some() {}
        }
        Ok(())
    }

    /// Every file downloaded and not handed over yet, as shots, whether its partner came or not,
    /// for a session that ends, since the camera let go of them as they were read.
    pub fn rest(&mut self) -> Vec<Shot> {
        self.held.rest()
    }

    /// Close the session, which gives the camera its own controls back.
    pub fn close(mut self) -> Result<()> {
        (self.transact("close the session", ptp::CLOSE_SESSION, &[], None)).map(drop)
    }

    /// Run operation `code` with `params`, sending `out` as its data phase, and answer the data
    /// the camera sent back and its response's parameters, refusing a response that is not OK.
    fn transact(
        &mut self,
        what: &'static str,
        code: u16,
        params: &[u32],
        out: Option<&[u8]>,
    ) -> Result<(Vec<u8>, Vec<u32>)> {
        self.transact_within(ptpip::MAX_PACKET, what, code, params, out)
    }

    /// [`Camera::transact`] with an answer of `max` bytes at most, a longer one ending the session
    /// as a broken link does, since the rest of it would be read as the next answer.
    fn transact_within(
        &mut self,
        max: usize,
        what: &'static str,
        code: u16,
        params: &[u32],
        out: Option<&[u8]>,
    ) -> Result<(Vec<u8>, Vec<u32>)> {
        // The response may carry five parameters.
        let max = max.max(5 * 4);
        self.link.limit(max);
        let tid = self.tid;
        self.tid += 1;
        self.send(&ptp::operation(ptp::COMMAND, code, tid, params))?;
        if let Some(out) = out {
            self.send(&ptp::data(code, tid, out))?;
        }
        let mut answer = self.receive(max)?;
        let mut data = Vec::new();
        // A camera that refuses answers with the response where the data would be.
        if answer.kind == ptp::DATA && answer.tid == tid {
            data = std::mem::take(&mut answer.payload);
            answer = self.receive(max)?;
        }
        if answer.kind != ptp::RESPONSE || answer.tid != tid {
            return Err(Error::Garbled("an answer out of turn"));
        }
        match answer.code {
            // libgphoto2 goes on with a session left open, as one a crash left.
            ptp::OK | ptp::SESSION_ALREADY_OPEN => Ok((data, answer.params())),
            code => Err(Error::Refused { what, code }),
        }
    }

    /// Send one container, ended by an empty transfer where it fills its last packet, so the
    /// camera knows where it ends.
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        tracing::trace!("sent {}", hex(bytes));
        self.link.write(bytes)?;
        if bytes.len().is_multiple_of(self.link.packet()) {
            self.link.write(&[])?;
        }
        Ok(())
    }

    /// Receive one container of `max` bytes at most behind its header, read a packet first, as its
    /// header says how long it is, and the rest in transfers of up to [`CHUNK`].
    fn receive(&mut self, max: usize) -> Result<ptp::Container> {
        let packet = self.link.packet();
        let mut bytes = std::mem::take(&mut self.rest);
        // An empty transfer first is the end of one that filled its last packet.
        for _ in 0..2 {
            if bytes.is_empty() {
                bytes = self.link.read(packet)?;
            }
        }
        let len = match bytes.get(..4) {
            Some(len) => u32::from_le_bytes(len.try_into().unwrap_or_default()) as usize,
            None => return Err(Error::Garbled("a short container")),
        };
        if len < ptp::HEADER {
            return Err(Error::Garbled("a short container"));
        }
        if len - ptp::HEADER > max {
            return Err(too_long());
        }
        while bytes.len() < len {
            let want = (len - bytes.len()).div_ceil(packet) * packet;
            let more = self.link.read(want.min(CHUNK))?;
            if more.is_empty() {
                return Err(Error::Garbled("a container shorter than it says"));
            }
            bytes.extend(more);
        }
        self.rest = bytes.split_off(len);
        // A page of the card's shots names the card from byte 24 on, which stays out of the log.
        let shown = if bytes[6..8] == card::SHOTS.to_le_bytes() {
            24
        } else {
            64
        };
        tracing::trace!("received {}", hex(&bytes[..len.min(shown)]));
        ptp::Container::parse(&bytes).ok_or(Error::Garbled("a container"))
    }
}

/// The files of shots whose partner may still come, each under its name with when it came, so a
/// RAW+JPEG pair that comes as two files lands as one shot.
struct Pairs<T>(Vec<(String, T, Instant)>);

impl<T> Pairs<T> {
    fn push(&mut self, name: String, file: T) {
        self.0.push((name, file, Instant::now()));
    }

    /// The shots complete at `now`, in the order they came: the files sharing a stem, or one that
    /// waited [`SETTLE`] for a partner, unless a file of their stem is still on its way, as the
    /// stems `coming` say. A name the camera sent twice makes two shots.
    fn complete(&mut self, now: Instant, coming: &[String]) -> Vec<Vec<T>> {
        let mut shots = Vec::new();
        let mut held = std::mem::take(&mut self.0);
        while let Some((first, ..)) = held.first() {
            let first = stem(first);
            let mut names = Vec::new();
            let (shot, rest): (Vec<_>, Vec<_>) = held.into_iter().partition(|(name, ..)| {
                let partner = stem(name) == first && !names.contains(name);
                if partner {
                    names.push(name.clone());
                }
                partner
            });
            held = rest;
            let newest = shot.iter().map(|(.., at)| *at).max();
            let settled = shot.len() > 1 || newest.is_some_and(|at| now - at >= SETTLE);
            if settled && !coming.contains(&first) {
                shots.push(shot.into_iter().map(|(_, file, _)| file).collect());
            } else {
                self.0.extend(shot);
            }
        }
        shots
    }

    /// Every file held, as shots, whether its partner came or not.
    fn rest(&mut self) -> Vec<Vec<T>> {
        self.complete(Instant::now() + SETTLE, &[])
    }
}

/// An answer longer than it may be, whose rest still waits on the link.
fn too_long() -> Error {
    Error::Link("the camera sent more than it was asked for".into())
}

/// `N` bytes of the system's randomness.
fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0; N];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}

/// `name` without its extension, in upper case, so `DSC1.ARW` and `DSC1.jpg` share it.
fn stem(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.to_uppercase()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests;
