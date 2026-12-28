//! A video in the loupe, played in a `GtkVideo` with its controls through GTK's own GStreamer
//! backend, and never edited.
//!
//! The file is open only while the video is on screen: the widget opens it as it is mapped and
//! lets it go as it is unmapped, so a step to a photo, the grid brought to the front and the tab
//! closed all stop it. A stream that fails says why in a status page in place of the video.
//!
//! The loupe keeps the keyboard and hands the video its keys (`Video::key`). A video plays as it
//! is shown, unless Play Videos Automatically is off, and muted until one is unmuted, by its
//! volume button or `V`, which then holds for the rest of the session (user decision
//! 2026-12-17). A video seen before in the session goes on from where it was left, which is
//! held in memory alone.

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// How far `,` and `.` seek, in microseconds.
const SEEK: i64 = 5_000_000;
/// How much Up and Down turn the volume, of its whole.
const TURN: f64 = 0.1;

thread_local! {
    /// Whether videos play muted and the volume they play at, kept from each video for the next.
    static SOUND: Cell<(bool, f64)> = const { Cell::new((true, 1.0)) };
    /// Where each video seen was left, in microseconds.
    // ponytail: an entry for every video seen until violetear quits, a few bytes each.
    static LEFT: RefCell<HashMap<PathBuf, i64>> = RefCell::default();
}

pub(super) struct Video {
    /// The video over its controls, or a status page saying why it cannot be played.
    pub(super) page: gtk::Stack,
    video: gtk::Video,
    failed: adw::StatusPage,
    /// The video shown, opened while the widget is mapped.
    path: RefCell<Option<PathBuf>>,
    window: Weak<Window>,
}

impl Video {
    pub(super) fn new(window: &Rc<Window>) -> Rc<Video> {
        // Never the keyboard's, so the loupe keeps it for its keys, Space among them.
        let video = gtk::Video::builder()
            .can_focus(false)
            .hexpand(true)
            .vexpand(true)
            .build();
        let failed = adw::StatusPage::builder()
            .icon_name("video-x-generic-symbolic")
            .title("Can’t Play This Video")
            .build();
        let page = gtk::Stack::new();
        page.add_named(&video, Some("video"));
        page.add_named(&failed, Some("failed"));
        let this = Rc::new(Video {
            page,
            video,
            failed,
            path: RefCell::default(),
            window: Rc::downgrade(window),
        });
        let weak = Rc::downgrade(&this);
        this.video.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open();
            }
        });
        let weak = Rc::downgrade(&this);
        this.video.connect_unmap(move |_| {
            if let Some(this) = weak.upgrade() {
                this.close();
            }
        });
        this
    }

    /// Show the video at `path`, played once it is on screen.
    pub(super) fn show(self: &Rc<Self>, path: &Path) {
        self.path.replace(Some(path.to_path_buf()));
        self.page.set_visible_child_name("video");
        if self.video.is_mapped() {
            self.open();
        }
    }

    /// Let go of the video, as a photo takes its place.
    pub(super) fn stop(&self) {
        self.close();
        self.path.take();
    }

    /// Let go of the file open, keeping where it was left.
    fn close(&self) {
        let path = self.video.file().and_then(|f| f.path());
        if let (Some(path), Some(stream)) = (path, self.video.media_stream()) {
            leave(path, &stream);
        }
        self.video.set_file(None::<&gio::File>);
    }

    /// Open the video shown, from where it was left if it was seen before, played as Play Videos
    /// Automatically says now or paused on its first frame, and say why if its stream fails.
    fn open(self: &Rc<Self>) {
        let Some(path) = self.path.borrow().clone() else {
            return;
        };
        self.close();
        let autoplay =
            (self.window.upgrade()).is_some_and(|w| w.shell.config.borrow().autoplay_videos);
        self.video.set_autoplay(autoplay);
        self.video.set_file(Some(&gio::File::for_path(&path)));
        let Some(stream) = self.video.media_stream() else {
            return;
        };
        let (muted, volume) = SOUND.get();
        stream.set_volume(volume);
        mute(&stream, muted);
        stream.connect_muted_notify(keep_sound);
        stream.connect_volume_notify(keep_sound);
        // A seek before the stream is prepared goes unheard.
        if let Some(at) = LEFT.with_borrow(|left| left.get(&path).copied()) {
            stream.connect_prepared_notify(move |stream| {
                if stream.is_prepared() && stream.is_seekable() {
                    stream.seek(at);
                }
            });
        }
        let weak = Rc::downgrade(self);
        stream.connect_error_notify(move |stream| {
            if let (Some(this), Some(e)) = (weak.upgrade(), stream.error()) {
                let why = glib::markup_escape_text(reason(e.message()));
                this.failed.set_description(Some(&why));
                this.page.set_visible_child_name("failed");
            }
        });
    }

    /// Pause, as the slideshow starts over it.
    pub(super) fn pause(&self) {
        if let Some(stream) = self.video.media_stream() {
            stream.pause();
        }
    }

    /// What `key` does to the video: Space plays and pauses it, `,` and `.` seek five seconds
    /// back and forward, Up and Down turn its volume and `V` mutes and unmutes it. A stream that
    /// failed takes none of them.
    pub(super) fn key(&self, key: gdk::Key) -> bool {
        use gdk::Key;
        let Some(stream) = self.video.media_stream().filter(|s| s.error().is_none()) else {
            return false;
        };
        match key {
            Key::space | Key::KP_Space => stream.set_playing(!stream.is_playing()),
            Key::comma => seek(&stream, -SEEK),
            Key::period => seek(&stream, SEEK),
            Key::Up | Key::KP_Up => turn(&stream, TURN),
            Key::Down | Key::KP_Down => turn(&stream, -TURN),
            Key::v | Key::V => mute(&stream, !stream.is_muted()),
            _ => return false,
        }
        true
    }

    /// Whether the stream is prepared, its duration and position in microseconds and whether it
    /// plays, `None` while no file is open, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub(super) fn state(&self) -> Option<(bool, i64, i64, bool)> {
        let stream = self.video.media_stream()?;
        Some((
            stream.is_prepared(),
            stream.duration(),
            stream.timestamp(),
            stream.is_playing(),
        ))
    }

    /// The stream of the file open, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub(super) fn stream(&self) -> Option<gtk::MediaStream> {
        self.video.media_stream()
    }

    /// Why the stream failed, as the status page in its place says, for `VIOLETEAR_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub(super) fn error(&self) -> Option<String> {
        if self.page.visible_child_name().as_deref() != Some("failed") {
            return None;
        }
        Some(self.failed.description()?.to_string())
    }
}

/// Keep where `stream`, of the video at `path`, was left, or forget it once it ended so it starts
/// over. A stream not prepared yet or seeking says nothing of where it is, so what was kept stays.
fn leave(path: PathBuf, stream: &gtk::MediaStream) {
    if !stream.is_prepared() || stream.is_seeking() {
        return;
    }
    LEFT.with_borrow_mut(|left| match stream.is_ended() {
        true => left.remove(&path),
        false => left.insert(path, stream.timestamp()),
    });
}

/// Keep `stream`'s sound for the videos after it.
fn keep_sound(stream: &gtk::MediaStream) {
    SOUND.set((stream.is_muted(), stream.volume()));
}

/// Seek `by` microseconds from where `stream` is, within its length.
fn seek(stream: &gtk::MediaStream, by: i64) {
    if stream.is_seekable() {
        stream.seek((stream.timestamp() + by).clamp(0, stream.duration()));
    }
}

/// Turn `stream`'s volume `by` a share of its whole, as the controls' volume button does, where
/// muted counts as none and none mutes it.
fn turn(stream: &gtk::MediaStream, by: f64) {
    let volume = if stream.is_muted() {
        0.0
    } else {
        stream.volume()
    };
    match turned(volume, by) {
        Some(volume) => {
            stream.set_volume(volume);
            stream.set_muted(false);
        }
        None => mute(stream, true),
    }
}

/// Mute or unmute `stream` at the volume it has, which GTK's controls set to none as it mutes,
/// and unmute one turned down to none at full volume, so it never unmutes silent.
fn mute(stream: &gtk::MediaStream, muted: bool) {
    let volume = stream.volume();
    stream.set_muted(muted);
    stream.set_volume(match muted || volume >= TURN / 2.0 {
        true => volume,
        false => 1.0,
    });
}

/// `volume` turned `by`, within the whole, or `None` for less than half a turn, which mutes.
fn turned(volume: f64, by: f64) -> Option<f64> {
    Some((volume + by).min(1.0)).filter(|v| *v >= TURN / 2.0)
}

/// What a GStreamer error says, without the element it names first or the debugging lines after.
fn reason(message: &str) -> &str {
    let first = message.lines().next().unwrap_or_default();
    first.rsplit(": ").next().unwrap_or(first)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stream_error_says_why_alone() {
        let message = "Error from element /GstPlayBin3:playbin3/GstTypeFindElement:typefind: \
                       Could not determine type of stream.\nStream contains no data.";
        assert_eq!(
            super::reason(message),
            "Could not determine type of stream."
        );
        assert_eq!(super::reason("No such file"), "No such file");
    }

    #[test]
    fn a_turn_stays_within_the_whole_and_mutes_at_none() {
        assert_eq!(super::turned(0.0, 0.1), Some(0.1));
        assert_eq!(super::turned(0.95, 0.1), Some(1.0));
        assert_eq!(super::turned(0.1, -0.1), None);
        assert_eq!(super::turned(0.3 - 0.1 - 0.1, -0.1), None);
    }
}
