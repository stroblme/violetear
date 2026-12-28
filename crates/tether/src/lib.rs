//! A tethered session without a window: the loop that holds the camera, polls it for shots, fired
//! by [`Command::Shoot`] or on the camera's own shutter, and lands each in a folder named by the
//! import's template (`import::land_shot`), and reads the camera's card beside ([`card`]), and the
//! loop that lands what the camera sends the FTP receiver ([`take`]), or once what one left behind
//! ([`land_left`]).
//!
//! Each blocks, so an app runs it on a thread of its own, asks it through a channel and hears its
//! [`News`] on that thread, where the desktop decodes the live view's frames too.

pub mod card;

use card::{Card, CardCommand, CardNews, Fetch};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};
use violetear_camera::card::{ARW, File, JPEG, Shot as CardShot};
use violetear_camera::ftp::{Heard, Receiver, Transfer, Upload, left};
use violetear_camera::{Frame, Prop, SETTINGS, Shot, Transport, Value};
use violetear_core::import::{Hashes, Held, Trash, land_shot};
use violetear_core::{Error, Kind};

/// How long a poll waits for the camera's news, which a press of Shoot waits behind at most.
const POLL: Duration = Duration::from_millis(100);
/// How long the live view waits after the camera had no frame ready, where libgphoto2 waits 20 ms,
/// so a frame comes at most this late.
const RETRY: Duration = Duration::from_millis(10);
/// How long the live view rests after the camera failed a frame, since libgphoto2 fails only that
/// one call and a body may refuse frames for a while.
const STALLED: Duration = Duration::from_secs(1);
/// How much memory the shots that wait to land may hold, a dozen RAW+JPEG pairs or more, before
/// the session leaves further ones in the camera's memory. A poll goes past it by the few files it
/// reads at once.
const ROOM: usize = if cfg!(test) { 1 } else { 1 << 30 };

/// What the tab asks of the session.
pub enum Command {
    Shoot,
    /// Press the shutter halfway, which focuses.
    Focus,
    /// Do what the session's slot says of the point to focus at.
    Point,
    /// Fetch the live view, while the tab is in front, or stop.
    Live(bool),
    /// Change the setting of this code to this value.
    Set(u16, Value),
    /// Do something for the card in the camera's slot 1, of which nothing is asked before.
    Card(CardCommand),
}

/// What the session tells the tab.
pub enum News {
    Connected(String),
    /// A live-view frame waits in the session's slot.
    Frame,
    /// The camera failed a frame, so the stage drops the one it shows.
    Stalled,
    /// The settings of the strip as the camera describes them now.
    Settings(Vec<Prop>),
    /// The camera did not take the setting of this code, with why.
    Refused(u16, String),
    /// Shoot or Focus let go of the shutter as the camera found no focus, so a camera that needs
    /// focus fired nothing.
    NoFocus,
    /// Whether the camera holds a point to focus at.
    Point(bool),
    /// A shot landed, its rendered file first.
    Landed(Vec<PathBuf>),
    /// How the shots stand that could not land, after each try.
    Waiting(Waiting),
    /// Where the FTP receiver's transfer stands.
    Transfer(Transfer),
    /// What the camera's card holds and how a fetch from it stands.
    Card(CardNews),
    /// What the user should know, as an upload refused, with why.
    Note(String),
    /// The session ended, with why where it failed.
    Ended(Option<String>),
}

/// The shots that could not land and wait for a folder that takes them.
#[derive(Clone, Default)]
pub struct Waiting {
    pub shots: usize,
    /// Why the oldest did not land.
    pub why: String,
    /// Whether they hold as much memory as they may, so the camera keeps its further shots.
    pub full: bool,
}

/// What the tab last asked of the point the camera focuses at.
pub enum Point {
    /// Focus there, fractions of the live view's image from its top left.
    At(f64, f64),
    /// Leave the focus to the camera again.
    Cancel,
}

/// A live-view frame, the JPEG the camera sent with its AF frames.
pub struct Live {
    pub frame: Frame,
    /// Whether the camera has focus, which turns its AF frames green.
    pub focused: bool,
}

/// Where the session leaves the newest live-view frame for the tab to take, and the tab what it
/// asks of the point to focus at and which previews of the card it wants. What the other has not
/// taken yet is replaced, so a busy main loop skips frames, a busy session clicks and previews out
/// of sight by then, and neither queues them.
#[derive(Default)]
pub struct Slot {
    pub frame: Mutex<Option<Live>>,
    pub point: Mutex<Option<Point>>,
    /// The shots listed whose small previews are still wanted, the first made next.
    pub previews: Mutex<VecDeque<CardShot>>,
    /// The one opened whose large preview is still wanted, made before the small ones.
    pub large: Mutex<Option<CardShot>>,
}

impl Slot {
    fn wants_preview(&self) -> bool {
        lock(&self.large).is_some() || !lock(&self.previews).is_empty()
    }
}

pub fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether `name` is a photo, which alone the receiver takes.
pub fn photo(name: &str) -> bool {
    matches!(Kind::of(Path::new(name)), Some(Kind::Image | Kind::Raw))
}

/// The files of a shot read from the camera, which are in memory.
fn read(shot: Shot) -> Vec<(String, Held)> {
    (shot.into_iter())
        .map(|file| (file.name, Held::Bytes(file.bytes)))
        .collect()
}

/// The files of a shot uploaded, which are on disk.
fn uploaded(shot: Vec<Upload>) -> Vec<(String, Held)> {
    (shot.into_iter())
        .map(|upload| (upload.name, Held::File(upload.path)))
        .collect()
}

/// Whether an upload is no longer where it was left.
fn gone((_, held): &(String, Held)) -> bool {
    matches!(held, Held::File(path) if !path.exists())
}

/// Lands shots in a folder named by a template, in the order they came, and keeps those that could
/// not land, as on a full disk, until they can. It outlives a session, so a camera that goes takes
/// no shot with it.
pub struct Landing {
    folder: PathBuf,
    template: String,
    /// `{seq}`'s next number, which counts a session's shots from the first free one.
    next: usize,
    /// The shots that wait, the oldest first, each with the camera it came from.
    waiting: VecDeque<(Vec<(String, Held)>, String)>,
    /// What was read of the folder to tell an upload sent again.
    hashes: Mutex<Hashes>,
    /// Whether a session's RAW files are let go of.
    no_raws: bool,
    /// What takes a small copy to the Trash where its original takes its place, which keeps both
    /// where there is none.
    trash: Option<Trash>,
    /// What is still to fetch from the camera's card.
    fetch: Fetch,
}

impl Landing {
    pub fn new(folder: PathBuf, template: String) -> Landing {
        Landing {
            folder,
            template,
            next: 1,
            waiting: VecDeque::new(),
            hashes: Mutex::default(),
            no_raws: false,
            trash: None,
            fetch: Fetch::default(),
        }
    }

    /// Have an original take the place of its small copy, which `trash` takes to the Trash.
    pub fn with_trash(self, trash: Trash) -> Landing {
        Landing {
            trash: Some(trash),
            ..self
        }
    }

    /// Land only the rendered files of a session's shots, and tell of a shot that is a RAW alone,
    /// as the phone keeps no RAW files (user decision 2026-12-24).
    pub fn without_raws(self) -> Landing {
        Landing {
            no_raws: true,
            ..self
        }
    }

    /// Land a new session's shots, `{seq}` counting afresh, in `folder` by `template`, after those
    /// that wait.
    pub fn begin(&mut self, folder: PathBuf, template: String) {
        (self.folder, self.template, self.next) = (folder, template, 1);
    }

    /// Land the shots in `folder` from now on, those that wait first, which the folder they wait
    /// for tries again.
    pub fn move_to(&mut self, folder: PathBuf, say: &dyn Fn(News)) {
        if folder != self.folder {
            (self.folder, self.next) = (folder, 1);
        }
        self.try_all(say);
    }

    /// How many shots wait.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Let go of the shots that wait, which the user gave up.
    pub fn give_up(&mut self) {
        self.waiting.clear();
    }

    /// Let go of all that is still to fetch from the card, in this session or the next.
    pub fn stop_fetch(&mut self, say: &dyn Fn(News)) {
        self.fetch = Fetch::default();
        self.fetch.tell(say);
    }

    /// Leave what is still to fetch to the next session, whose numbers for it are its own, with the
    /// files that came of a shot landed, whose others land beside them then.
    fn leave_fetch(&mut self, camera: &str, say: &dyn Fn(News)) {
        let came = self.fetch.lose();
        if !came.is_empty() {
            self.land(came, camera, say);
        }
    }

    /// Whether a file of this name is landed and not let go of.
    fn keeps(&self, name: &str) -> bool {
        !self.no_raws || Kind::of(Path::new(name)) != Some(Kind::Raw)
    }

    /// The files of `shot` on the camera's card to fetch, its JPEG and its RAW where those are kept,
    /// or why there is none.
    // ponytail: HEIF originals are left out until one was fetched from a camera.
    fn wanted(&self, shot: &CardShot) -> Result<Vec<File>, String> {
        let files = shot.files.iter();
        let wanted = files.filter(|f| [JPEG, ARW].contains(&f.format) && self.keeps(&f.name));
        let wanted: Vec<File> = wanted.cloned().collect();
        match (wanted.is_empty(), card::shown(shot)) {
            (true, Some(file)) => Err(format!(
                "{} stays on the card, as only JPEG files are fetched from it",
                file.name
            )),
            _ => Ok(wanted),
        }
    }

    /// Whether the shots that wait hold as much memory as they may.
    fn full(&self) -> bool {
        let sizes = self.waiting.iter().flat_map(|(files, _)| files);
        let sizes = sizes.map(|(_, held)| match held {
            Held::Bytes(bytes) | Held::Fetched(bytes) => bytes.len(),
            Held::File(_) => 0,
        });
        sizes.sum::<usize>() >= ROOM
    }

    /// Land the shot of `files` after those that wait, `camera` naming the camera where its EXIF
    /// names none.
    fn land(&mut self, files: Vec<(String, Held)>, camera: &str, say: &dyn Fn(News)) {
        let (files, raws): (Vec<_>, Vec<_>) =
            files.into_iter().partition(|(name, _)| self.keeps(name));
        if let (Some((raw, _)), []) = (raws.first(), &files[..]) {
            let why = "was not saved, as the phone keeps no RAW files";
            return say(News::Note(format!("{raw} {why}")));
        }
        self.waiting.push_back((files, camera.to_string()));
        self.try_all(say);
    }

    /// Land the shots that wait, the oldest first until one fails, so they keep their order, and
    /// tell where each landed and how many still wait.
    fn try_all(&mut self, say: &dyn Fn(News)) {
        while let Some((files, camera)) = self.waiting.front_mut() {
            // An upload removed meanwhile would hold up every shot after it.
            files.retain(|file| !gone(file));
            if files.is_empty() {
                self.waiting.pop_front();
                continue;
            }
            let (folder, hashes, trash) = (&self.folder, &self.hashes, self.trash);
            let mut land = |template| {
                land_shot(
                    folder,
                    template,
                    files,
                    camera,
                    &mut self.next,
                    hashes,
                    trash,
                )
            };
            let landed = match land(&self.template) {
                // A template edited by hand that does not read never keeps a shot waiting, so it
                // lands under the camera's name.
                Err(Error::Template(why)) => land("{name}").inspect(|_| {
                    say(News::Note(format!(
                        "The import template does not read, so the shot keeps the camera's name: {why}"
                    )));
                }),
                landed => landed,
            };
            match landed {
                Ok(paths) => {
                    self.waiting.pop_front();
                    // None of an upload that had landed before.
                    if !paths.is_empty() {
                        say(News::Landed(paths));
                    }
                }
                // Landed meanwhile by whoever else found it in the folder.
                Err(_) if files.iter().any(gone) => {}
                Err(e) => {
                    let why = format!("Cannot save the shot {}: {e}", files[0].0);
                    return say(News::Waiting(Waiting {
                        shots: self.waiting(),
                        why,
                        full: self.full(),
                    }));
                }
            }
        }
        say(News::Waiting(Waiting::default()));
    }
}

/// The session on the camera `link` opens: shoot, focus, at the point `slot` holds too, and change
/// settings when asked, poll for shots and land each by `landing`, tell the settings of the strip
/// as they change and, while the tab is in front, leave each live-view frame in `slot`, until the
/// tab lets go of its end of `asked` or the camera goes. What the card is asked for is done a step a
/// turn, only where nothing else was asked and in turns with the live view, so all of that waits for
/// one step at most.
pub fn session(
    link: impl FnOnce() -> violetear_camera::Result<Box<dyn Transport>>,
    landing: &Mutex<Landing>,
    asked: &mpsc::Receiver<Command>,
    say: &dyn Fn(News),
    slot: &Slot,
) {
    let mut camera = match link().and_then(violetear_camera::Camera::connect) {
        Ok(camera) => camera,
        Err(e) => return say(News::Ended(Some(format!("Cannot connect the camera: {e}")))),
    };
    let info = &camera.info;
    say(News::Connected(format!(
        "{} {}",
        info.manufacturer, info.model
    )));
    let model = info.model.clone();
    // Whether the shots that wait leave no room for more.
    let mut full = false;
    // Whether the tab is in front, when the live view may be asked for again after the camera
    // failed a frame and whether that was told, and whether no frame was ready when last asked.
    let (mut live, mut resume, mut told_stall, mut waiting) = (false, Instant::now(), false, false);
    let mut told: Vec<Prop> = Vec::new();
    // Whether the tab was told that the camera holds a point.
    let mut held = false;
    // What is to do for the card, and whether the last turn was its and not the live view's.
    let (mut card, mut carded) = (Card::begin(landing, &model, say), false);
    let failed = loop {
        // As it was while the tab has them tried again, which the camera need not wait for.
        if let Ok(landing) = landing.try_lock() {
            full = landing.full();
        }
        let mut quiet = false;
        match asked.try_recv() {
            Ok(Command::Shoot) if full => {
                let why = "Cannot shoot until the shots that wait are saved";
                say(News::Note(why.into()));
            }
            Ok(Command::Shoot) => match camera.shoot() {
                Ok(true) => {}
                Ok(false) => say(News::NoFocus),
                Err(e) => break Some(format!("Cannot shoot: {e}")),
            },
            Ok(Command::Focus) => match camera.focus() {
                Ok(true) => {}
                Ok(false) => say(News::NoFocus),
                Err(e) => break Some(format!("Cannot focus: {e}")),
            },
            Ok(Command::Point) => {
                use violetear_camera::Error::{ManualFocus, NoPoint};
                let point = lock(&slot.point).take();
                match point {
                    Some(Point::At(x, y)) => match camera.focus_at(x, y) {
                        Ok(true) => {}
                        Ok(false) => say(News::NoFocus),
                        Err(e @ (ManualFocus | NoPoint)) => {
                            say(News::Note(format!("Cannot focus there: {e}")));
                        }
                        Err(e) => break Some(format!("Cannot focus: {e}")),
                    },
                    // A camera gone fails the poll right after.
                    Some(Point::Cancel) => {
                        if let Err(e) = camera.cancel_point() {
                            let why = format!("Cannot let the camera choose the focus: {e}");
                            say(News::Note(why));
                        }
                    }
                    None => {}
                }
            }
            Ok(Command::Live(on)) => live = on,
            // A camera gone fails the poll right after.
            Ok(Command::Set(code, value)) => {
                if let Err(e) = camera.set(code, &value) {
                    let label = violetear_camera::label(code, &value);
                    say(News::Refused(code, format!("Cannot set {label}: {e}")));
                }
            }
            Ok(Command::Card(asked)) => card.ask(asked, landing, say),
            Err(mpsc::TryRecvError::Disconnected) => break None,
            Err(mpsc::TryRecvError::Empty) => quiet = true,
        }
        // ponytail: the settings are read before each frame, which the a7C II took 11 to 128 ms
        // for under libgphoto2's debug log; read them every POLL while viewing if that halves the
        // frame rate.
        let viewing = live && Instant::now() >= resume;
        let step = quiet && !(viewing && carded);
        let wait = match (viewing, waiting) {
            _ if step && card.ready(&camera, slot, landing) => Duration::ZERO,
            (false, _) => POLL,
            (true, false) => Duration::ZERO,
            (true, true) => RETRY,
        };
        let polled = match full {
            true => camera.look(wait).map(|()| Vec::new()),
            false => camera.poll(wait),
        };
        let shots = match polled {
            Ok(shots) => shots,
            Err(e) => break Some(format!("Cannot reach the camera: {e}")),
        };
        for shot in shots {
            lock(landing).land(read(shot), &model, say);
        }
        let settings: Vec<Prop> = (SETTINGS.iter())
            .filter_map(|(code, _)| camera.props().iter().find(|p| p.code == *code).cloned())
            .collect();
        if settings != told {
            told = settings.clone();
            say(News::Settings(settings));
        }
        let holds = camera.point_holds();
        if std::mem::replace(&mut held, holds) != holds {
            say(News::Point(holds));
        }
        // Asked again, as the poll may have found a shot.
        carded = step && card.ready(&camera, slot, landing);
        if carded {
            if let Err(e) = card.step(&mut camera, slot, landing, &model, say) {
                break Some(format!("Cannot reach the camera: {e}"));
            }
            continue;
        }
        if !viewing {
            continue;
        }
        match camera.frame() {
            Ok(Some(frame)) => {
                waiting = false;
                let live = Live {
                    frame,
                    focused: camera.focused(),
                };
                // The tab hears of a frame only where it took the last one.
                if lock(&slot.frame).replace(live).is_none() {
                    say(News::Frame);
                }
            }
            Ok(None) => waiting = true,
            Err(violetear_camera::Error::Link(e)) => {
                break Some(format!("Cannot reach the camera: {e}"));
            }
            // The session shoots on meanwhile.
            Err(e) => {
                resume = Instant::now() + STALLED;
                say(News::Stalled);
                if !std::mem::replace(&mut told_stall, true) {
                    say(News::Note(format!(
                        "The camera gave no live-view frame: {e}"
                    )));
                }
            }
        }
    };
    // The files read and still waiting for a partner, which the camera holds no more.
    for shot in camera.rest() {
        lock(landing).land(read(shot), &model, say);
    }
    // What was asked of the card since the camera last answered counts for the next session.
    for asked in asked.try_iter() {
        if let Command::Card(asked) = asked {
            card.ask(asked, landing, say);
        }
    }
    lock(landing).leave_fetch(&model, say);
    if failed.is_none()
        && let Err(e) = camera.close()
    {
        tracing::debug!("the camera's session did not close: {e}");
    }
    say(News::Ended(failed));
}

/// The receiver's thread: land each shot it hears of in `folder` named by `template`, tell what
/// it notes and take another folder when asked, or try the shots that wait again when asked for the
/// same, until the tab hangs up on `asked`, then land what it holds and stop listening. A shot that
/// still waits then lies in its folder until the next receiver for it or [`land_left`].
pub fn take(
    mut receiver: Receiver,
    mut landing: Landing,
    asked: &mpsc::Receiver<PathBuf>,
    say: &dyn Fn(News),
) {
    loop {
        match asked.try_recv() {
            Ok(to) => {
                receiver.move_to(&to);
                landing.move_to(to, say);
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        for heard in receiver.poll(POLL) {
            match heard {
                // The camera's name comes from the photo's EXIF.
                Heard::Shot(shot) => landing.land(uploaded(shot), "", say),
                Heard::Note(note) => say(News::Note(note)),
                Heard::Transfer(stands) => say(News::Transfer(stands)),
            }
        }
    }
    for shot in receiver.rest() {
        landing.land(uploaded(shot), "", say);
    }
    landing.try_all(say);
}

/// Land what a receiver left in `folder`, named by `template`, as [`take`] does for one that goes on
/// for it with `trash`, telling nothing where nothing was left. A shot that cannot land stays where
/// it is.
pub fn land_left(folder: PathBuf, template: String, trash: Trash, say: &dyn Fn(News)) {
    let shots = left(&folder);
    if shots.is_empty() {
        return;
    }
    let mut landing = Landing::new(folder, template).with_trash(trash);
    // The camera's name comes from each photo's EXIF.
    (landing.waiting).extend(
        shots
            .into_iter()
            .map(|shot| (uploaded(shot), String::new())),
    );
    landing.try_all(say);
}

#[cfg(test)]
mod tests;
