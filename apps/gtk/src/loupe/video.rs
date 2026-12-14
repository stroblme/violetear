//! A video in the loupe, played in a `GtkVideo` with its controls through GTK's own GStreamer
//! backend, and never edited.
//!
//! The file is open only while the video is on screen: the widget opens it as it is mapped and
//! lets it go as it is unmapped, so a step to a photo, the grid brought to the front and the tab
//! closed all stop it. A stream that fails says why in a status page in place of the video.

use adw::prelude::*;
use gtk::gio;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(super) struct Video {
    /// The video over its controls, or a status page saying why it cannot be played.
    pub(super) page: gtk::Stack,
    video: gtk::Video,
    failed: adw::StatusPage,
    /// The video shown, opened while the widget is mapped.
    path: RefCell<Option<PathBuf>>,
}

impl Video {
    pub(super) fn new() -> Rc<Video> {
        // Never the keyboard's, so the loupe keeps it for its keys, Space among them.
        let video = gtk::Video::builder()
            .autoplay(true)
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
        });
        let weak = Rc::downgrade(&this);
        this.video.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open();
            }
        });
        this.video
            .connect_unmap(|video| video.set_file(None::<&gio::File>));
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
        self.path.take();
        self.video.set_file(None::<&gio::File>);
    }

    /// Open the video shown, from its start, and say why if its stream fails.
    fn open(self: &Rc<Self>) {
        let Some(path) = self.path.borrow().clone() else {
            return;
        };
        self.video.set_file(Some(&gio::File::for_path(path)));
        let Some(stream) = self.video.media_stream() else {
            return;
        };
        let weak = Rc::downgrade(self);
        stream.connect_error_notify(move |stream| {
            if let (Some(this), Some(e)) = (weak.upgrade(), stream.error()) {
                this.failed.set_description(Some(reason(e.message())));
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

    /// Play or pause, as Space does.
    pub(super) fn toggle(&self) {
        if let Some(stream) = self.video.media_stream() {
            stream.set_playing(!stream.is_playing());
        }
    }

    /// Whether the stream is prepared, its duration and position in microseconds and whether it
    /// plays, `None` while no file is open, for `COLIBRI_BENCH_VIDEO`.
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

    /// Why the stream failed, as the status page in its place says, for `COLIBRI_BENCH_VIDEO`.
    #[cfg(feature = "bench")]
    pub(super) fn error(&self) -> Option<String> {
        if self.page.visible_child_name().as_deref() != Some("failed") {
            return None;
        }
        Some(self.failed.description()?.to_string())
    }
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
}
