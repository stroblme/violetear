//! A tethered session without a window: the loop that holds the camera, polls it for shots, fired
//! by [`Command::Shoot`] or on the camera's own shutter, and lands each in a folder named by the
//! import's template (`import::land_shot`), and the loop that lands what the camera sends the FTP
//! receiver ([`take`]).
//!
//! Each blocks, so an app runs it on a thread of its own, asks it through a channel and hears its
//! [`News`] on that thread, where the desktop decodes the live view's frames too.

use colibri_camera::ftp::{Heard, Receiver, Upload};
use colibri_camera::{Frame, Prop, SETTINGS, Shot, Transport, Value};
use colibri_core::Kind;
use colibri_core::import::Held;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// How long a poll waits for the camera's news, which a press of Shoot waits behind at most.
const POLL: Duration = Duration::from_millis(100);
/// How long the live view waits after the camera had no frame ready, where libgphoto2 waits 20 ms,
/// so a frame comes at most this late.
const RETRY: Duration = Duration::from_millis(10);
/// How long the live view rests after the camera failed a frame, since libgphoto2 fails only that
/// one call and a body may refuse frames for a while.
const STALLED: Duration = Duration::from_secs(1);

/// What the tab asks of the session.
pub enum Command {
    Shoot,
    /// Press the shutter halfway, which focuses.
    Focus,
    /// Do what the session's slot says of the point to focus at.
    Point,
    /// Land the shots in this folder from now on.
    Folder(PathBuf),
    /// Fetch the live view, while the tab is in front, or stop.
    Live(bool),
    /// Change the setting of this code to this value.
    Set(u16, Value),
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
    /// A shot that did not land, with why.
    Lost(String),
    /// The session ended, with why where it failed.
    Ended(Option<String>),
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
/// asks of the point to focus at. What the other has not taken yet is replaced, so a busy main loop
/// skips frames, a busy session clicks, and neither queues them.
#[derive(Default)]
pub struct Slot {
    pub frame: Mutex<Option<Live>>,
    pub point: Mutex<Option<Point>>,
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

/// Land the shot of `files` in `folder` named by `template`, `{seq}` counting from `next`, and tell
/// where it landed or why it did not, `camera` naming the camera where the shot's EXIF names none.
fn land(
    files: Vec<(String, Held)>,
    folder: &Path,
    template: &str,
    camera: &str,
    next: &mut usize,
    say: &dyn Fn(News),
) {
    let landed = match colibri_core::import::land_shot(folder, template, &files, camera, next) {
        // A template edited by hand that does not read never costs a shot, which the camera
        // holds no more, so it keeps the camera's name.
        Err(colibri_core::Error::Template(why)) => {
            say(News::Lost(format!(
                "The import template does not read, so the shot keeps the camera's name: {why}"
            )));
            colibri_core::import::land_shot(folder, "{name}", &files, camera, next)
        }
        landed => landed,
    };
    match landed {
        Ok(paths) => say(News::Landed(paths)),
        Err(e) => say(News::Lost(format!(
            "Cannot save the shot {}: {e}",
            files[0].0
        ))),
    }
}

/// The session on the camera `link` opens: shoot, focus, at the point `slot` holds too, and change
/// settings when asked, poll for shots and land each in `folder` named by `template`, tell the
/// settings of the strip as they change and, while the tab is in front, leave each live-view frame
/// in `slot`, until the tab lets go of its end of `asked` or the camera goes.
pub fn session(
    link: impl FnOnce() -> colibri_camera::Result<Box<dyn Transport>>,
    mut folder: PathBuf,
    template: &str,
    asked: &mpsc::Receiver<Command>,
    say: &dyn Fn(News),
    slot: &Slot,
) {
    let mut camera = match link().and_then(colibri_camera::Camera::connect) {
        Ok(camera) => camera,
        Err(e) => return say(News::Ended(Some(format!("Cannot connect the camera: {e}")))),
    };
    let info = &camera.info;
    say(News::Connected(format!(
        "{} {}",
        info.manufacturer, info.model
    )));
    let model = info.model.clone();
    // `{seq}` counts this session's shots from the first free number.
    let mut next = 1;
    // Whether the tab is in front, when the live view may be asked for again after the camera
    // failed a frame and whether that was told, and whether no frame was ready when last asked.
    let (mut live, mut resume, mut told_stall, mut waiting) = (false, Instant::now(), false, false);
    let mut told: Vec<Prop> = Vec::new();
    // Whether the tab was told that the camera holds a point.
    let mut held = false;
    let failed = loop {
        match asked.try_recv() {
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
                use colibri_camera::Error::{ManualFocus, NoPoint};
                let point = lock(&slot.point).take();
                match point {
                    Some(Point::At(x, y)) => match camera.focus_at(x, y) {
                        Ok(true) => {}
                        Ok(false) => say(News::NoFocus),
                        Err(e @ (ManualFocus | NoPoint)) => {
                            say(News::Lost(format!("Cannot focus there: {e}")));
                        }
                        Err(e) => break Some(format!("Cannot focus: {e}")),
                    },
                    // A camera gone fails the poll right after.
                    Some(Point::Cancel) => {
                        if let Err(e) = camera.cancel_point() {
                            let why = format!("Cannot let the camera choose the focus: {e}");
                            say(News::Lost(why));
                        }
                    }
                    None => {}
                }
            }
            Ok(Command::Folder(to)) => (folder, next) = (to, 1),
            Ok(Command::Live(on)) => live = on,
            // A camera gone fails the poll right after.
            Ok(Command::Set(code, value)) => {
                if let Err(e) = camera.set(code, &value) {
                    let label = colibri_camera::label(code, &value);
                    say(News::Refused(code, format!("Cannot set {label}: {e}")));
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => break None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        // ponytail: the settings are read before each frame, which the a7C II took 11 to 128 ms
        // for under libgphoto2's debug log; read them every POLL while viewing if that halves the
        // frame rate.
        let viewing = live && Instant::now() >= resume;
        let wait = match (viewing, waiting) {
            (false, _) => POLL,
            (true, false) => Duration::ZERO,
            (true, true) => RETRY,
        };
        let shots = match camera.poll(wait) {
            Ok(shots) => shots,
            Err(e) => break Some(format!("Cannot reach the camera: {e}")),
        };
        for shot in shots {
            land(read(shot), &folder, template, &model, &mut next, say);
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
            Err(colibri_camera::Error::Link(e)) => {
                break Some(format!("Cannot reach the camera: {e}"));
            }
            // The session shoots on meanwhile.
            Err(e) => {
                resume = Instant::now() + STALLED;
                say(News::Stalled);
                if !std::mem::replace(&mut told_stall, true) {
                    say(News::Lost(format!(
                        "The camera gave no live-view frame: {e}"
                    )));
                }
            }
        }
    };
    // The files read and still waiting for a partner, which the camera holds no more.
    for shot in camera.rest() {
        land(read(shot), &folder, template, &model, &mut next, say);
    }
    if failed.is_none()
        && let Err(e) = camera.close()
    {
        tracing::debug!("the camera's session did not close: {e}");
    }
    say(News::Ended(failed));
}

/// The receiver's thread: land each shot it hears of in `folder` named by `template`, tell what
/// it notes and take another folder when asked, until the tab hangs up on `asked`, then land what
/// it holds and stop listening.
pub fn take(
    mut receiver: Receiver,
    mut folder: PathBuf,
    template: &str,
    asked: &mpsc::Receiver<PathBuf>,
    say: &dyn Fn(News),
) {
    // `{seq}` counts the shots since the switch went on from the first free number.
    let mut next = 1;
    loop {
        match asked.try_recv() {
            Ok(to) => {
                receiver.move_to(&to);
                (folder, next) = (to, 1);
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        for heard in receiver.poll(POLL) {
            match heard {
                // The camera's name comes from the photo's EXIF.
                Heard::Shot(shot) => land(uploaded(shot), &folder, template, "", &mut next, say),
                Heard::Note(note) => say(News::Lost(note)),
            }
        }
    }
    for shot in receiver.rest() {
        land(uploaded(shot), &folder, template, "", &mut next, say);
    }
}

#[cfg(test)]
mod tests;
