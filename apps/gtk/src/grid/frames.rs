//! A video's cell shows the video's first frame, which GTK's own media backend, GStreamer,
//! decodes in a muted `GtkMediaFile` that is never shown, and which goes into the shared
//! thumbnail cache, so GNOME Files and the next start find it there. One video at a time, as each
//! holds a pipeline and its decoder, and only for a video that a cell still shows and a library
//! here holds. A video that shows no frame keeps its placeholder and is noted in the cache as one
//! no thumbnail could be made of, so it is not tried again until it changes.

use crate::item::Item;
use crate::window::Window;
use crate::work::off_thread;
use colibri_core::{Kind, paths, thumb};
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How long a video may take to show its first frame.
const PATIENCE: Duration = Duration::from_secs(10);

/// The largest frame drawn, the spec's largest size, which the core shrinks to the one asked.
const LARGEST: f64 = 1024.0;

pub struct Frames {
    window: Weak<Window>,
    /// The videos asked for, each with the edge its cell wants.
    queue: RefCell<VecDeque<(Item, u32)>>,
    busy: Cell<bool>,
}

impl Frames {
    pub fn new(window: &Rc<Window>) -> Rc<Frames> {
        Rc::new(Frames {
            window: Rc::downgrade(window),
            queue: RefCell::default(),
            busy: Cell::new(false),
        })
    }

    /// Make a frame of `item`'s video for its cell at `edge` pixels, where the cache held no
    /// thumbnail of it.
    pub fn ask(self: &Rc<Self>, item: &Item, edge: u32) {
        if item.photo().kind != Kind::Video || !item.missing() {
            return;
        }
        let mut queue = self.queue.borrow_mut();
        if queue.iter().any(|(queued, _)| queued == item) {
            return;
        }
        queue.push_back((item.clone(), edge));
        drop(queue);
        self.pump();
    }

    /// Make the next frame a cell still waits for, unless one is on its way.
    fn pump(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let next = std::iter::from_fn(|| self.queue.borrow_mut().pop_front())
            .find(|(item, _)| item.is_shown() && item.missing());
        let Some((item, edge)) = next else {
            return;
        };
        let window = self.window.upgrade();
        let local =
            (window.as_ref()).and_then(|w| Some(w.library()?.local()?.root().join(item.rel())));
        let (Some(window), Some(path)) = (window, local) else {
            self.queue.borrow_mut().clear();
            return;
        };
        self.busy.set(true);
        let frames = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (root, asked) = (paths::thumbnails_dir(), path.clone());
            let tried = off_thread("frame", move || {
                // A placeholder, which would start GStreamer for nothing.
                let empty = std::fs::metadata(&asked).is_ok_and(|m| m.len() == 0);
                if empty {
                    thumb::fail(&root, &asked);
                }
                empty || thumb::failed(&root, &asked)
            })
            .await;
            if tried == Some(false) {
                let drawn = frame(&window, &path).await;
                let root = paths::thumbnails_dir();
                let read = off_thread("frame", move || match drawn {
                    Some((size, rgba)) => {
                        let png = thumb::store(&root, &path, edge, size, rgba).ok()?;
                        gdk::Texture::from_filename(png).ok()
                    }
                    None => {
                        thumb::fail(&root, &path);
                        None
                    }
                });
                if let Some(texture) = read.await.flatten() {
                    item.set_thumbnail(Some(&texture));
                    item.set_missing(false);
                }
            }
            if let Some(frames) = frames.upgrade() {
                frames.busy.set(false);
                frames.pump();
            }
        });
    }
}

/// The first frame of the video at `path` as `window`'s renderer draws it, its size and its RGBA
/// pixels, or `None` where GTK's media shows no frame of it within [`PATIENCE`].
async fn frame(window: &Window, path: &Path) -> Option<((u32, u32), Vec<u8>)> {
    let media = gtk::MediaFile::for_filename(path);
    media.set_muted(true);
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let send = move |_: &gtk::MediaFile| {
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(());
        }
    };
    let shown = media.connect_invalidate_contents({
        let send = send.clone();
        move |media| {
            if media.intrinsic_width() > 0 {
                send(media);
            }
        }
    });
    let failed = media.connect_error_notify(send);
    let _ = glib::future_with_timeout(PATIENCE, rx).await;
    media.disconnect(shown);
    media.disconnect(failed);
    let (w, h) = (media.intrinsic_width(), media.intrinsic_height());
    let drawn = (media.error().is_none() && w > 0 && h > 0)
        .then(|| {
            let scale = (LARGEST / f64::from(w.max(h))).min(1.0);
            let (w, h) = (f64::from(w) * scale, f64::from(h) * scale);
            let (w, h) = (w.round().max(1.0), h.round().max(1.0));
            let snapshot = gtk::Snapshot::new();
            media.snapshot(&snapshot, w, h);
            let area = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
            let texture = window
                .window
                .renderer()?
                .render_texture(snapshot.to_node()?, Some(&area));
            let mut downloader = gdk::TextureDownloader::new(&texture);
            downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
            let (bytes, stride) = downloader.download_bytes();
            let (w, h) = (texture.width() as usize, texture.height() as usize);
            let rgba: Vec<u8> = (bytes.chunks(stride).take(h))
                .flat_map(|row| &row[..w * 4])
                .copied()
                .collect();
            Some(((w as u32, h as u32), rgba))
        })
        .flatten();
    media.clear();
    drawn
}
