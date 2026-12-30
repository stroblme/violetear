//! A Sony camera reached over Wi-Fi, through the SSH server it runs with Access Authen. on: the key
//! that server shows, which the reader compares and the app keeps, and the session with its live
//! view, its settings, the shots it hands over and the photos on its card, the desktop's own
//! (`violetear_tether`).
//!
//! The app keeps the keys as a known-hosts text, each under the name of its camera, which holds no
//! space and no comma. That is the address it was first reached at, and it stays the name where a
//! hotspot gives the camera another address later.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use violetear_camera::card::{JPEG, Shot};
use violetear_camera::ssh::{self, Trust};
use violetear_camera::{AfFrame, Prop, SETTINGS, Transport, Value, login, mac};
use violetear_core::config::Config;
use violetear_tether::card::{CardCommand, CardNews, shown};
use violetear_tether::{Command, Landing, News, Point, Slot, lock};

use crate::{Answer, PhotoLibrary, VioletearError};

/// How long an address has to show its key in a search, where the a7C II took 1.3 s for a whole
/// login on a home network.
const SEARCHED: Duration = Duration::from_secs(2);

/// How a camera's key stands against the one trusted before, the camera crate's own. A changed one
/// says the fingerprint trusted before.
#[uniffi::remote(Enum)]
pub enum Trust {
    New,
    Known,
    Changed(String),
}

/// The key a camera shows.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct CameraKey {
    /// What [`trust_camera`] keeps.
    pub key: String,
    /// As Access Authen. Info on the camera shows it.
    pub fingerprint: String,
    pub trust: Trust,
}

/// The key the camera at `address` shows, a host with or without `:port`, and how it stands against
/// the one `known` holds for `camera`. Nobody is logged in.
#[uniffi::export]
pub fn camera_key(known: String, camera: String, address: String) -> Answer<CameraKey> {
    let key = login::scan(login::address(&address)?)?;
    Ok(CameraKey {
        fingerprint: ssh::fingerprint(&key).unwrap_or_default(),
        trust: ssh::trust(&known, &camera, &key),
        key,
    })
}

/// `known` with `key` the one key trusted for `camera`, once the reader compared its fingerprint.
#[uniffi::export]
pub fn trust_camera(known: String, camera: String, key: String) -> String {
    ssh::keep(&known, &camera, &key)
}

/// `known` without the key trusted for `camera`.
#[uniffi::export]
pub fn forget_camera(known: String, camera: String) -> String {
    ssh::forget(&known, &camera)
}

/// Whether the device at `address` shows the key `known` trusts for `camera`, told within two
/// seconds, for a search of a camera that has another address now. Nobody is logged in.
#[uniffi::export]
pub fn camera_answers(known: String, camera: String, address: String) -> bool {
    let key = ssh::trusted(&known, &camera).into_iter().next();
    key.zip(login::address(&address).ok())
        .is_some_and(|(key, addr)| login::answers(addr, &key, SEARCHED))
}

/// Whether the device at `address` offers what a camera's SSH server does and no more, told within
/// two seconds, for a search that knows no camera yet. It hears that an SSH connection starts and
/// nothing else.
#[uniffi::export]
pub fn is_camera(address: String) -> bool {
    login::address(&address).is_ok_and(|addr| login::is_camera(addr, SEARCHED))
}

/// Whether `text` is a MAC address, as Access Authen. Info on the camera shows one. Android lets no
/// app look one up, so a search takes its place.
#[uniffi::export]
pub fn is_mac_address(text: String) -> bool {
    mac::parse(&text).is_some()
}

/// What the session tells, as `violetear_tether::News` says it.
#[derive(Debug, PartialEq, uniffi::Enum)]
pub enum CameraEvent {
    Connected {
        name: String,
    },
    /// A live-view frame waits for [`CameraSession::frame`].
    Frame,
    /// The camera failed a frame, so the one shown is out of date.
    Stalled,
    /// Every setting of the strip as the camera describes it now.
    Settings {
        settings: Vec<Setting>,
    },
    /// The camera did not take the setting of this code, with why.
    Refused {
        code: u16,
        why: String,
    },
    /// Shoot or Focus found no focus, so a camera that needs it fired nothing.
    NoFocus,
    /// Whether the camera holds a point to focus at.
    Point {
        holds: bool,
    },
    /// A shot landed, its files by their paths from the library's root, the JPEG first. The library
    /// lists them after its next rescan.
    Landed {
        rels: Vec<String>,
    },
    /// How many shots wait as they could not land, 0 once all did, why the oldest did not, and
    /// whether they fill their memory, so the camera keeps further ones.
    Waiting {
        shots: u32,
        why: String,
        full: bool,
    },
    /// What the reader should know.
    Note {
        text: String,
    },
    /// The camera's card was opened, so [`CameraSession::card_shots`] starts anew, empty at first,
    /// and the numbers told before name nothing any more.
    CardOpened,
    /// More photos of the card wait for [`CameraSession::card_shots`], or none do and the listing is
    /// at its `end`, as an empty card's is at once.
    CardListed {
        end: bool,
    },
    /// The card could not be opened or listed on, with why, and [`CameraSession::more_shots`] tries
    /// again.
    CardFailed {
        why: String,
    },
    /// The small preview of the shot of this number on the card, a JPEG of about 64 KB, or a HEIF
    /// where the camera makes one.
    Preview {
        number: u32,
        picture: Vec<u8>,
    },
    /// The large preview of the shot of this number, of 200 to 750 KB, or empty where the camera can
    /// make none.
    LargePreview {
        number: u32,
        picture: Vec<u8>,
    },
    /// How the fetch from the card stands, after each piece of a file, `done` of `of` files being
    /// saved, waiting to be or given up with a [`CameraEvent::Note`], and `bytes` of the `size` of
    /// them all there. It is over once all are done, and 0 of 0 once stopped.
    ///
    /// One that was neither as the session ended goes on in the next one, `seeking` until the first
    /// of the photos left is found on the card again.
    Fetching {
        done: u32,
        of: u32,
        bytes: u64,
        size: u64,
        seeking: bool,
    },
    /// The session let go of the camera, with why where nobody asked it to.
    Ended {
        why: Option<String>,
    },
}

/// A setting of the strip, in the order the desktop shows them.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Setting {
    pub code: u16,
    /// Its short name, as `ISO`.
    pub name: String,
    pub current: Choice,
    /// What it can be set to, none where only the camera changes it, as in some of its modes.
    pub choices: Vec<Choice>,
}

/// A value of a setting, which [`CameraSession::set`] takes, as a photographer reads it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Choice {
    pub value: i64,
    pub label: String,
}

impl Setting {
    fn of(prop: &Prop) -> Option<Setting> {
        let (code, name) = *SETTINGS.iter().find(|(code, _)| *code == prop.code)?;
        // Every setting of the strip is a number.
        let choice = |value: &Value| match value {
            Value::Int(number) => Some(Choice {
                value: i64::try_from(*number).ok()?,
                label: violetear_camera::label(code, value),
            }),
            _ => None,
        };
        let choices = match prop.choices() {
            (values, true) => values.iter().filter_map(choice).collect(),
            _ => Vec::new(),
        };
        Some(Setting {
            code,
            name: name.into(),
            current: choice(&prop.current)?,
            choices,
        })
    }
}

/// A frame the camera draws over its live view where it focuses, its centre and its size as
/// fractions of the image, the camera crate's own.
#[uniffi::remote(Record)]
pub struct AfFrame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A live-view frame whose JPEG lies in the caller's own buffer.
#[derive(Debug, PartialEq, uniffi::Record)]
pub struct LiveFrame {
    /// The JPEG's bytes. Where the buffer is shorter it holds nothing of this frame, and the next
    /// one needs a longer buffer.
    pub len: u64,
    pub af: Vec<AfFrame>,
    /// Whether the camera has focus, which turns its AF frames green.
    pub focused: bool,
}

/// A photo on the camera's card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CardShot {
    /// What names it for as long as the card stays open.
    pub number: u32,
    /// The name of its JPEG, or of its RAW or HEIF where it has none.
    pub name: String,
    /// When it was taken, in milliseconds since 1970 as if the camera's clock were UTC.
    pub taken: u64,
    /// How many bytes its JPEG has, `None` where there is none and so nothing to fetch.
    pub jpeg: Option<u64>,
    /// Its pixels as the camera counts them, 0 by 0 where it does not say.
    pub width: u32,
    pub height: u32,
    /// Whether the library has the file of this name already, under whatever name, told by its size
    /// and the second it was taken. So two photos of one second and one size pass for each other,
    /// and one edited since, or saved since the library's last walk, does not count.
    pub held: bool,
}

/// The camera of an open library, one session at a time on a thread of its own. The shots land in
/// the library by the import's default template without their RAW files, which the phone does not
/// keep, so a shot that is a RAW alone is only told of ([`CameraEvent::Note`]). Those that cannot
/// land wait here, whatever becomes of the session, and so do the photos of the card still to fetch,
/// so the app keeps this for as long as there are any. Kotlin's `close()` ends the session and lets
/// go of them all.
#[derive(uniffi::Object)]
pub struct CameraSession {
    root: PathBuf,
    landing: Arc<Mutex<Landing>>,
    tell: mpsc::Sender<News>,
    /// Drained by one caller ([`CameraSession::next_events`]).
    news: Mutex<mpsc::Receiver<News>>,
    session: Mutex<Option<Session>>,
    /// The photos of the card listed so far, as far as the app has heard of them, or `None` where it
    /// waits for the card to be opened.
    card: Mutex<Option<Vec<Shot>>>,
}

/// The session last started.
struct Session {
    /// What it is asked through, whose end it takes as its own, none once it was told to end.
    ask: Option<mpsc::Sender<Command>>,
    slot: Arc<Slot>,
    thread: JoinHandle<()>,
}

#[uniffi::export]
impl CameraSession {
    /// Shots land under `root`, the open library's root.
    #[uniffi::constructor]
    pub fn new(root: String) -> Self {
        let root = PathBuf::from(root);
        let (tell, news) = mpsc::channel();
        let landing = Landing::new(root.clone(), Config::default().import_template).without_raws();
        CameraSession {
            root,
            landing: Arc::new(Mutex::new(landing)),
            tell,
            news: Mutex::new(news),
            session: Mutex::default(),
            card: Mutex::default(),
        }
    }

    /// Start a session on the camera at `address`, logged in as `user` with `password`, and answer
    /// at once, while [`CameraEvent::Connected`] or [`CameraEvent::Ended`] says how it went. What is
    /// asked of it meanwhile is done once it is connected, a shot too. One still up is ended first.
    ///
    /// It is refused where `known` trusts no key for `camera`, and a camera that shows another key
    /// than that one is told neither the user nor the password.
    pub fn connect(
        &self,
        known: String,
        camera: String,
        address: String,
        user: String,
        password: String,
    ) -> Answer<()> {
        let key = ssh::trusted(&known, &camera).into_iter().next();
        let key = key.ok_or_else(|| failed("the camera’s key was not trusted yet"))?;
        let addr = login::address(&address)?;
        let link = move || {
            let link = login::connect(addr, &user, &key, &password, "violetear")?;
            Ok(Box::new(link) as Box<dyn Transport>)
        };
        let (ask, asked) = mpsc::channel();
        let slot = Arc::<Slot>::default();
        let (landing, tell, shared) = (self.landing.clone(), self.tell.clone(), slot.clone());
        let mut session = lock(&self.session);
        let before = session.take().map(|session| session.thread);
        let run = move || {
            // The camera takes one session at a time, and all the last one told comes before this
            // one's news.
            if let Some(before) = before {
                let _ = before.join();
            }
            let say = |news| _ = tell.send(news);
            let work = || violetear_tether::session(link, &landing, &asked, &say, &shared);
            if let Err(panic) = catch_unwind(AssertUnwindSafe(work)) {
                let why = (panic.downcast_ref::<&str>().copied())
                    .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("a panic");
                say(News::Ended(Some(format!("The session stopped: {why}"))));
            }
        };
        let thread = (std::thread::Builder::new().name("camera".into()).spawn(run))
            .map_err(|e| failed(&format!("the session did not start: {e}")))?;
        *session = Some(Session {
            ask: Some(ask),
            slot,
            thread,
        });
        Ok(())
    }

    /// Let go of the camera, which [`CameraEvent::Ended`] says once every shot it handed over has
    /// landed or waits.
    pub fn end(&self) {
        if let Some(session) = lock(&self.session).as_mut() {
            session.ask = None;
        }
    }

    /// The events waiting, after up to `timeout_ms` for the first, and none once that passed.
    pub fn next_events(&self, timeout_ms: u64) -> Vec<CameraEvent> {
        let news = lock(&self.news);
        let first = news.recv_timeout(Duration::from_millis(timeout_ms));
        (first.into_iter().chain(news.try_iter()))
            .filter_map(|news| self.event(news))
            .collect()
    }

    pub fn shoot(&self) {
        self.ask(Command::Shoot);
    }

    /// Press the shutter halfway, which focuses.
    pub fn focus(&self) {
        self.ask(Command::Focus);
    }

    /// Focus at a point of the live view, fractions of its image from the top left, which the
    /// camera holds until [`cancel_point`](Self::cancel_point). Of the points asked for while it
    /// still focuses only the newest counts.
    pub fn focus_at(&self, x: f64, y: f64) {
        self.point(Point::At(x, y));
    }

    /// Leave the focus to the camera again.
    pub fn cancel_point(&self) {
        self.point(Point::Cancel);
    }

    /// Fetch the live view, which a session does only once asked, or stop.
    pub fn live(&self, on: bool) {
        self.ask(Command::Live(on));
    }

    /// Set the setting of `code` to `value`, one of its choices. The camera takes it once
    /// [`CameraEvent::Settings`] says so, which can take seconds, and may keep its own.
    pub fn set(&self, code: u16, value: i64) {
        self.ask(Command::Set(code, Value::Int(value.into())));
    }

    /// The newest live-view frame, its JPEG written into the buffer at the address `into`, or
    /// `None` where none came since the last call.
    ///
    /// The buffer is the caller's, `room` bytes long, and stays its own and untouched until this
    /// answers, as the one [`PhotoEditor::render`](crate::edit::PhotoEditor::render) takes.
    pub fn frame(&self, into: u64, room: u64) -> Option<LiveFrame> {
        let slot = lock(&self.session).as_ref()?.slot.clone();
        let live = lock(&slot.frame).take()?;
        let jpeg = live.frame.jpeg;
        let len = jpeg.len() as u64;
        if len <= room {
            // SAFETY: the caller lends `room` bytes at `into` for the length of this call, as many
            // as were just checked to be enough, and `jpeg` is a buffer of our own.
            unsafe { std::ptr::copy_nonoverlapping(jpeg.as_ptr(), into as *mut u8, jpeg.len()) };
        }
        Some(LiveFrame {
            len,
            af: live.frame.af,
            focused: live.focused,
        })
    }

    /// Open the card in the camera's slot 1 and list its photos anew, the newest day first, which
    /// [`CameraEvent::CardOpened`] and then [`CameraEvent::CardListed`] answer, or
    /// [`CameraEvent::CardFailed`]. Nothing is asked of the card before.
    pub fn open_card(&self) {
        // One that cannot be opened has no photos to show either, and what the session still lists
        // for a fetch until then is none of this listing.
        *lock(&self.card) = None;
        self.ask(Command::Card(CardCommand::Open));
    }

    /// List on, up to 100 photos at a time, or anew where the listing broke off, answered as
    /// [`open_card`](Self::open_card) is.
    pub fn more_shots(&self) {
        self.ask(Command::Card(CardCommand::More));
    }

    /// The photos of the card listed so far, without the first `skip`, each with whether `library`
    /// has it by its last walk, so asking again after a walk marks those saved since.
    pub fn card_shots(&self, library: &PhotoLibrary, skip: u32) -> Answer<Vec<CardShot>> {
        let shots: Vec<Shot> = (lock(&self.card).iter().flatten().skip(skip as usize))
            .cloned()
            .collect();
        (shots.iter().filter_map(|shot| Some((shot, shown(shot)?))))
            .map(|(shot, file)| {
                let taken = i64::try_from(shot.taken).unwrap_or(i64::MAX);
                let (width, height) = file.pixels.unwrap_or_default();
                Ok(CardShot {
                    number: shot.id,
                    name: file.name.clone(),
                    taken: shot.taken,
                    jpeg: (file.format == JPEG).then_some(file.size),
                    width,
                    height,
                    held: library.inner.holds(file.size, taken)?,
                })
            })
            .collect()
    }

    /// Have the small previews of the photos of these `numbers` made, the first of them first, each
    /// told as a [`CameraEvent::Preview`]. They replace those asked for before that did not come
    /// yet, so the app names what is in sight and still has no preview.
    pub fn previews(&self, numbers: Vec<u32>) {
        let wanted = self.numbered(&numbers).into();
        if let Some(session) = lock(&self.session).as_ref() {
            *lock(&session.slot.previews) = wanted;
        }
    }

    /// Have the large preview of the photo of this `number` made before any small one, told as a
    /// [`CameraEvent::LargePreview`], in place of the one asked for before where that did not come
    /// yet, or none any more.
    pub fn large_preview(&self, number: Option<u32>) {
        let wanted = self.numbered(number.as_slice()).pop();
        if let Some(session) = lock(&self.session).as_ref() {
            *lock(&session.slot.large) = wanted;
        }
    }

    /// Fetch the JPEGs of the photos of these `numbers` into the library, after those asked for
    /// before, and beside everything else. [`CameraEvent::Fetching`] says how that stands and
    /// [`CameraEvent::Landed`] where each landed, which is left out for one its folder has already.
    /// A photo without a JPEG is refused with a [`CameraEvent::Note`].
    pub fn fetch(&self, numbers: Vec<u32>) {
        self.ask(Command::Card(CardCommand::Fetch(self.numbered(&numbers))));
    }

    /// Stop the fetch, which lets go of the file under way and of those not begun, or of those left
    /// where the camera went away.
    pub fn stop_fetch(&self) {
        // In its turn after a fetch the session has not heard of yet, and at once where it is over
        // or the camera answers no more.
        self.ask(Command::Card(CardCommand::Stop));
        lock(&self.landing).stop_fetch(&|news| _ = self.tell.send(news));
    }

    /// Try to land the shots that wait again, which [`CameraEvent::Waiting`] says the outcome of.
    pub fn try_again(&self) {
        let say = |news| _ = self.tell.send(news);
        lock(&self.landing).move_to(self.root.clone(), &say);
    }

    /// Let go of the shots that wait, for good.
    pub fn give_up(&self) {
        lock(&self.landing).give_up();
        // None is left to try, which this says.
        self.try_again();
    }
}

impl CameraSession {
    /// Ask `command` of the session, where one is up.
    fn ask(&self, command: Command) {
        let session = lock(&self.session);
        if let Some(ask) = session.as_ref().and_then(|session| session.ask.as_ref()) {
            let _ = ask.send(command);
        }
    }

    /// Leave `point` for the session, which hears of one only where it took the last.
    fn point(&self, point: Point) {
        let slot = lock(&self.session).as_ref().map(|s| s.slot.clone());
        if slot.is_some_and(|slot| lock(&slot.point).replace(point).is_none()) {
            self.ask(Command::Point);
        }
    }

    /// The photos listed that `numbers` name, in their order.
    fn numbered(&self, numbers: &[u32]) -> Vec<Shot> {
        let card = lock(&self.card);
        let named = |number: &u32| (card.iter().flatten().find(|s| s.id == *number)).cloned();
        numbers.iter().filter_map(named).collect()
    }

    /// `news` as the app hears it, `None` for the FTP receiver's, which the phone runs none of.
    fn event(&self, news: News) -> Option<CameraEvent> {
        let rel = |path: PathBuf| {
            let rel = path.strip_prefix(&self.root).unwrap_or(Path::new(&path));
            rel.display().to_string()
        };
        Some(match news {
            News::Connected(name) => {
                // A number may name another shot in another session.
                *lock(&self.card) = None;
                CameraEvent::Connected { name }
            }
            News::Frame => CameraEvent::Frame,
            News::Stalled => CameraEvent::Stalled,
            News::Settings(props) => CameraEvent::Settings {
                settings: props.iter().filter_map(Setting::of).collect(),
            },
            News::Refused(code, why) => CameraEvent::Refused { code, why },
            News::NoFocus => CameraEvent::NoFocus,
            News::Point(holds) => CameraEvent::Point { holds },
            News::Landed(paths) => CameraEvent::Landed {
                rels: paths.into_iter().map(rel).collect(),
            },
            News::Waiting(now) => CameraEvent::Waiting {
                shots: now.shots as u32,
                why: now.why,
                full: now.full,
            },
            News::Note(text) => CameraEvent::Note { text },
            News::Transfer(_) => return None,
            News::Card(CardNews::Opened) => {
                *lock(&self.card) = Some(Vec::new());
                CameraEvent::CardOpened
            }
            News::Card(CardNews::Listed(shots)) => {
                let end = shots.is_empty();
                lock(&self.card).as_mut()?.extend(shots);
                CameraEvent::CardListed { end }
            }
            News::Card(CardNews::Failed(why)) => CameraEvent::CardFailed { why },
            News::Card(CardNews::Preview(number, picture)) => {
                CameraEvent::Preview { number, picture }
            }
            News::Card(CardNews::Large(number, picture)) => {
                CameraEvent::LargePreview { number, picture }
            }
            News::Card(CardNews::Fetching(now)) => CameraEvent::Fetching {
                done: now.done as u32,
                of: now.of as u32,
                bytes: now.bytes,
                size: now.size,
                seeking: now.seeking,
            },
            News::Ended(why) => CameraEvent::Ended { why },
        })
    }
}

fn failed(why: &str) -> VioletearError {
    VioletearError::Failed { reason: why.into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PhotoLibrary;
    use crate::tests::{LONG, walked};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Instant;
    use violetear_camera::stand_in::{PASSWORD, StandIn, USER};
    use violetear_camera::{Fake, ISO};

    /// Its EXIF says 2025-08-03 06:43:56.
    const PHOTO: &[u8] = include_bytes!("../../../crates/core/tests/fixtures/IMG_0104.JPG");
    const LANDED: &str = "2025/2025-08-03/DSC00001.JPG";
    const NAME: &str = "a-camera";

    /// The app's end of a session, with the events heard and not looked at yet.
    struct Phone {
        session: CameraSession,
        known: String,
        address: String,
        heard: RefCell<VecDeque<CameraEvent>>,
    }

    impl Phone {
        /// A phone with the library at `root` that trusts the key `camera` shows now.
        fn trusting(camera: &StandIn, root: &Path) -> Phone {
            let address = camera.addr.to_string();
            let shown = camera_key(String::new(), NAME.into(), address.clone()).unwrap();
            assert_eq!(shown.trust, Trust::New);
            let known = trust_camera(String::new(), NAME.into(), shown.key);
            Phone {
                session: CameraSession::new(root.display().to_string()),
                known,
                address,
                heard: RefCell::default(),
            }
        }

        fn connect(&self, password: &str) {
            let (known, address) = (self.known.clone(), self.address.clone());
            (self.session)
                .connect(known, NAME.into(), address, USER.into(), password.into())
                .unwrap();
        }

        /// What `wanted` makes of the next event it takes, within [`LONG`], those before it
        /// passed over.
        fn hears<T>(&self, wanted: impl Fn(&CameraEvent) -> Option<T>) -> T {
            let start = Instant::now();
            loop {
                let next = self.heard.borrow_mut().pop_front();
                match next {
                    Some(event) => {
                        if let Some(wanted) = wanted(&event) {
                            return wanted;
                        }
                    }
                    None => {
                        assert!(start.elapsed() < LONG, "never told");
                        self.heard.borrow_mut().extend(self.session.next_events(50));
                    }
                }
            }
        }

        fn ends(&self) -> Option<String> {
            self.hears(|event| match event {
                CameraEvent::Ended { why } => Some(why.clone()),
                _ => None,
            })
        }

        fn is_connected(&self) {
            self.hears(|event| matches!(event, CameraEvent::Connected { .. }).then_some(()));
        }

        fn lands(&self) -> Vec<String> {
            self.hears(|event| match event {
                CameraEvent::Landed { rels } => Some(rels.clone()),
                _ => None,
            })
        }

        /// The setting `code` once `wanted` takes it.
        fn setting(&self, code: u16, wanted: impl Fn(&Setting) -> bool) -> Setting {
            self.hears(|event| match event {
                CameraEvent::Settings { settings } => {
                    let setting = settings.iter().find(|s| s.code == code)?;
                    wanted(setting).then(|| setting.clone())
                }
                _ => None,
            })
        }
    }

    fn camera(fake: &Fake) -> StandIn {
        StandIn::start(fake.clone(), 0).unwrap()
    }

    #[test]
    fn a_session_shows_the_live_view_changes_a_setting_and_lands_a_pairs_jpeg_in_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        if !violetear_core::testing::generate(&root) {
            return;
        }
        let fake = Fake::new(PHOTO.to_vec());
        fake.raw(true);
        let camera = camera(&fake);
        let phone = Phone::trusting(&camera, &root);
        let answers =
            |address: &str| camera_answers(phone.known.clone(), NAME.into(), address.to_string());
        // A busy machine may answer later than the phone waits.
        let start = Instant::now();
        while !answers(&phone.address) {
            assert!(start.elapsed() < LONG, "it never answered");
        }
        // Nothing listens on the discard port.
        assert!(!answers("127.0.0.1:9"));
        phone.connect(PASSWORD);
        phone.is_connected();
        let iso = phone.setting(ISO, |_| true);
        assert_eq!(iso.name, "ISO");
        let session = &phone.session;

        session.live(true);
        let mut buffer = vec![0u8; 1 << 20];
        let mut frame = |room: u64| {
            phone.hears(|event| (*event == CameraEvent::Frame).then_some(()));
            let frame = session.frame(buffer.as_mut_ptr() as u64, room).unwrap();
            let (len, af) = (frame.len as usize, frame.af.len());
            (len, af, buffer[..len].starts_with(&[0xff, 0xd8]))
        };
        let (len, af, written) = frame(100);
        assert!(len > 100 && af > 0 && !written, "too short a buffer");
        assert_eq!(frame(len as u64), (len, af, true));
        session.live(false);

        let other = iso.choices.iter().find(|&c| *c != iso.current);
        let other = other.unwrap().clone();
        session.set(ISO, other.value);
        phone.setting(ISO, |iso| iso.current == other);

        session.shoot();
        assert_eq!(phone.lands(), [LANDED]);
        assert!(std::fs::read(root.join(LANDED)).unwrap() == PHOTO);
        let index = dir.path().join("cache").display().to_string();
        let library = PhotoLibrary::open(root.display().to_string(), index).unwrap();
        walked(&library);
        let photos = library.photos(String::new()).unwrap();
        let shot = photos.iter().find(|photo| photo.rel == LANDED).unwrap();
        assert!(shot.partners.is_empty(), "{:?}", shot.partners);

        session.end();
        assert_eq!(phone.ends(), None);
        let start = Instant::now();
        while camera.seen().last().unwrap() != "gone" {
            assert!(start.elapsed() < LONG, "it stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The card as a screen shows it, over the login the phone uses.
    #[test]
    fn the_cards_photos_are_listed_previewed_and_fetched_with_a_shot_in_between() {
        use violetear_camera::card::{self, ARW, File, Kind};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        let index = dir.path().join("cache").display().to_string();
        let library = PhotoLibrary::open(root.display().to_string(), index).unwrap();
        walked(&library);
        // The photo the shutter makes, then those of the card, the first long enough to shoot
        // while it comes.
        let photo = |n: u8, len: usize| {
            let mut photo = PHOTO.to_vec();
            photo.resize(len, n);
            photo
        };
        let photos = vec![photo(1, 20_000), photo(2, 2 << 20), photo(3, 30_000)];
        // When the EXIF says, and the day before for the second.
        let shot = |number: u32, taken: u64, formats: &[(&str, u32)]| Shot {
            slot: card::Slot::One,
            id: number,
            kind: Kind::Still,
            created: taken,
            changed: taken,
            taken,
            rating: 0,
            protected: false,
            files: (formats.iter().zip(1..))
                .map(|(&(ext, format), id)| File {
                    id,
                    name: format!("DSC{number:05}.{ext}"),
                    format,
                    size: photos[number as usize - 1].len() as u64,
                    pixels: Some((7008, 4672)),
                })
                .collect(),
        };
        let taken = 1_754_203_436_250;
        let fake = Fake::of(photos.clone());
        fake.raw(true);
        fake.card(vec![
            shot(3, taken - 86_400_000, &[("ARW", ARW)]),
            shot(2, taken, &[("ARW", ARW), ("JPG", JPEG)]),
        ]);
        let camera = camera(&fake);
        let phone = Phone::trusting(&camera, &root);
        phone.connect(PASSWORD);
        phone.is_connected();
        let session = &phone.session;

        session.open_card();
        phone.hears(|event| (*event == CameraEvent::CardOpened).then_some(()));
        let mut listed: Vec<CardShot> = Vec::new();
        while !phone.hears(|event| match event {
            CameraEvent::CardListed { end } => Some(*end),
            CameraEvent::CardFailed { why } => panic!("{why}"),
            _ => None,
        }) {
            let more = session.card_shots(&library, listed.len() as u32).unwrap();
            assert!(!more.is_empty());
            listed.extend(more);
            session.more_shots();
        }
        let told = |number, ext, taken, jpeg, held| CardShot {
            number,
            name: format!("DSC{number:05}.{ext}"),
            taken,
            jpeg,
            width: 7008,
            height: 4672,
            held,
        };
        let raw = told(3, "ARW", taken - 86_400_000, None, false);
        let jpeg = |held| told(2, "JPG", taken, Some(2 << 20), held);
        assert_eq!(listed, [jpeg(false), raw.clone()]);

        session.previews(vec![3]);
        let picture = phone.hears(|event| match event {
            CameraEvent::Preview { number: 3, picture } => Some(picture.clone()),
            _ => None,
        });
        assert!(picture == photos[2]);
        session.large_preview(Some(2));
        let picture = phone.hears(|event| match event {
            CameraEvent::LargePreview { number: 2, picture } => Some(picture.clone()),
            _ => None,
        });
        assert!(picture == photos[1]);

        session.fetch(vec![2]);
        let stands = |wanted: fn(u32, u64) -> bool| {
            phone.hears(|event| match event {
                CameraEvent::Fetching {
                    done, of: 1, bytes, ..
                } if wanted(*done, *bytes) => Some(()),
                CameraEvent::Fetching { done: 1, .. } => panic!("it was over already"),
                _ => None,
            })
        };
        stands(|_, bytes| bytes > 0);
        session.shoot();
        assert_eq!(phone.lands(), [LANDED]);
        stands(|done, bytes| done == 0 && bytes > 0);
        assert_eq!(phone.lands(), ["2025/2025-08-03/DSC00002.JPG"]);
        stands(|done, _| done == 1);
        let landed = std::fs::read(root.join("2025/2025-08-03/DSC00002.JPG"));
        assert!(landed.unwrap() == photos[1]);

        library.rescan().unwrap();
        walked(&library);
        let marked = session.card_shots(&library, 0).unwrap();
        assert_eq!(marked, [jpeg(true), raw]);

        // Opened again it is another listing, so one that cannot be read shows no photo of the last.
        fake.change(0xd1d4, 0);
        session.open_card();
        phone.hears(|event| matches!(event, CameraEvent::CardFailed { .. }).then_some(()));
        assert_eq!(session.card_shots(&library, 0).unwrap(), []);
        session.end();
        assert_eq!(phone.ends(), None);
    }

    #[test]
    fn a_fetch_goes_on_over_a_new_login_under_other_numbers_and_one_stopped_meanwhile_does_not() {
        use violetear_camera::card::{self, File, Kind};
        let dir = tempfile::tempdir().unwrap();
        // The photo DSC0000<n>.JPG as the shot of any number, in three pieces.
        const SIZE: usize = 600_000;
        let photo = |n: u8| [PHOTO, &vec![n; SIZE - PHOTO.len()]].concat();
        let shot = |number: u32, n: u64| Shot {
            slot: card::Slot::One,
            id: number,
            kind: Kind::Still,
            created: n,
            changed: n,
            taken: 1_754_203_436_250 + n * 60_000,
            rating: 0,
            protected: false,
            files: vec![File {
                id: 1,
                name: format!("DSC0000{n}.JPG"),
                format: JPEG,
                size: SIZE as u64,
                pixels: None,
            }],
        };
        let fake = Fake::new(PHOTO.to_vec());
        fake.card_of(vec![shot(1, 1), shot(2, 2), shot(3, 3)], move |shot, _| {
            photo(shot.created as u8)
        });
        let camera = camera(&fake);
        let phone = Phone::trusting(&camera, dir.path());
        let session = &phone.session;
        let fetching = |event: &CameraEvent| match event {
            CameraEvent::Fetching {
                done, of, seeking, ..
            } => Some((*done, *of, *seeking)),
            _ => None,
        };
        let connect = || {
            phone.connect(PASSWORD);
            phone.is_connected();
        };
        connect();
        session.open_card();
        phone.hears(|event| (*event == CameraEvent::CardListed { end: false }).then_some(()));
        fake.hang_up_after(4);
        session.fetch(vec![1, 2, 3]);
        assert_eq!(phone.lands(), ["2025/2025-08-03/DSC00001.JPG"]);
        assert!(phone.ends().is_some());

        fake.card(vec![shot(1, 2), shot(2, 3), shot(3, 1)]);
        connect();
        assert_eq!(phone.hears(fetching), (1, 3, true));
        let mut landed = [phone.lands(), phone.lands()].concat();
        landed.sort();
        let left = [
            "2025/2025-08-03/DSC00002.JPG",
            "2025/2025-08-03/DSC00003.JPG",
        ];
        assert_eq!(landed, left);
        assert_eq!(phone.hears(fetching), (3, 3, false));
        for (rel, n) in left.iter().zip(2..) {
            assert!(std::fs::read(dir.path().join(rel)).unwrap() == photo(n));
        }

        session.open_card();
        phone.hears(|event| (*event == CameraEvent::CardListed { end: false }).then_some(()));
        fake.hang_up_after(1);
        session.fetch(vec![1, 2]);
        assert!(phone.ends().is_some());
        session.stop_fetch();
        assert_eq!(phone.hears(fetching), (0, 0, false));
        connect();
        session.end();
        let told = phone.hears(|event| match event {
            CameraEvent::Ended { why } => Some(why.clone()),
            event => fetching(event).map(|stands| Some(format!("{stands:?}"))),
        });
        assert_eq!(told, None);

        // What is listed before the card is opened anew is none of the new listing.
        session.open_card();
        let late = News::Card(CardNews::Listed(vec![shot(1, 1)]));
        assert_eq!(session.event(late), None);
    }

    #[test]
    fn a_changed_key_is_told_no_user_and_no_password_and_no_event_names_one() {
        let dir = tempfile::tempdir().unwrap();
        let camera = camera(&Fake::new(PHOTO.to_vec()));
        let mut phone = Phone::trusting(&camera, dir.path());
        let before = ssh::fingerprint(&camera.key()).unwrap();
        camera.new_key();
        let shown = camera_key(phone.known.clone(), NAME.into(), phone.address.clone()).unwrap();
        assert_eq!(shown.trust, Trust::Changed(before));
        assert!(!camera_answers(
            phone.known.clone(),
            NAME.into(),
            phone.address.clone()
        ));
        phone.connect(PASSWORD);
        let why = phone.ends().unwrap();
        assert!(why.contains(&shown.fingerprint), "{why}");
        // Nor does a camera whose key nobody compared hear of either.
        let known = forget_camera(phone.known.clone(), NAME.into());
        let (user, password) = (USER.to_string(), PASSWORD.to_string());
        let address = phone.address.clone();
        let refused = (phone.session).connect(known, NAME.into(), address, user, password);
        assert!(refused.is_err());
        assert!(
            camera.seen().iter().all(|s| s == "gone"),
            "{:?}",
            camera.seen()
        );

        phone.known = trust_camera(phone.known, NAME.into(), shown.key);
        let session = CameraSession::new(dir.path().display().to_string());
        let phone = Phone { session, ..phone };
        phone.connect("wr0ng-passw0rd");
        let (start, mut told) = (Instant::now(), Vec::new());
        while !matches!(told.last(), Some(CameraEvent::Ended { why: Some(_) })) {
            assert!(start.elapsed() < LONG, "never refused, only {told:?}");
            told.extend(phone.session.next_events(1_000));
        }
        assert!(camera.seen().contains(&"answer wr0ng-passw0rd".to_string()));
        assert!(!format!("{told:?}").contains("wr0ng-passw0rd"), "{told:?}");
    }

    #[test]
    fn a_raw_is_let_go_of_with_a_note_where_it_is_alone_and_never_waits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let fake = Fake::new(PHOTO.to_vec());
        fake.raw(true);
        let camera = camera(&fake);
        let phone = Phone::trusting(&camera, &root);
        phone.connect(PASSWORD);
        phone.is_connected();
        // With the library's folder gone, a shot that has something to land waits.
        fake.press_raw();
        let note = phone.hears(|event| match event {
            CameraEvent::Note { text } => Some(text.clone()),
            CameraEvent::Waiting { shots: 1.., .. } => panic!("the RAW waits"),
            _ => None,
        });
        let told = "DSC00001.ARW was not saved, as the phone keeps no RAW files";
        assert_eq!(note, told);

        // The camera let go of it, so its next shot comes, a pair whose RAW is not told of.
        fake.press();
        let waiting = phone.hears(|event| match event {
            CameraEvent::Waiting { shots, .. } => Some(*shots),
            CameraEvent::Note { text } => panic!("{text}"),
            _ => None,
        });
        assert_eq!(waiting, 1);
        std::fs::create_dir(&root).unwrap();
        phone.session.try_again();
        assert_eq!(phone.lands(), ["2025/2025-08-03/DSC00002.JPG"]);
        let names = |folder: &str| -> Vec<_> {
            let entries = std::fs::read_dir(root.join(folder)).unwrap();
            entries.map(|entry| entry.unwrap().file_name()).collect()
        };
        assert_eq!(names(""), ["2025"]);
        assert_eq!(names("2025/2025-08-03"), ["DSC00002.JPG"]);
    }

    #[test]
    fn a_camera_that_hangs_up_says_why_and_loses_no_shot_that_waits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let fake = Fake::new(PHOTO.to_vec());
        fake.raw(true);
        let camera = camera(&fake);
        let phone = Phone::trusting(&camera, &root);
        let waits = |shots: u32| {
            phone.hears(|event| match event {
                CameraEvent::Waiting { shots: now, .. } if *now == shots => Some(()),
                _ => None,
            })
        };
        phone.connect(PASSWORD);
        phone.is_connected();
        // The library's folder is gone, as with a card taken out of the phone.
        fake.press();
        waits(1);
        camera.hang_up();
        let why = "Cannot reach the camera: the camera closed the connection";
        assert_eq!(phone.ends().as_deref(), Some(why));

        // The shot waits past the session, and the next one too.
        phone.connect(PASSWORD);
        phone.is_connected();
        std::fs::create_dir(&root).unwrap();
        phone.session.try_again();
        assert_eq!(phone.lands(), [LANDED]);
        assert!(std::fs::read(root.join(LANDED)).unwrap() == PHOTO);
        waits(0);

        std::fs::remove_dir_all(&root).unwrap();
        fake.press();
        waits(1);
        phone.session.give_up();
        waits(0);
        phone.session.end();
        assert_eq!(phone.ends(), None);
        assert!(!root.exists());
    }
}
