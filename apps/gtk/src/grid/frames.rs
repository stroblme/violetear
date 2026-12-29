//! A video's thumbnail where the shared cache holds none: a frame of it that GTK's own media
//! backend, GStreamer, decodes in a muted `GtkMediaFile` that is never shown, and that goes into
//! the cache, so GNOME Files and the next start find it there.
//!
//! Every view that shows a video's thumbnail has it made here ([`make`]), the cells and tiles
//! through [`Thumbs`](super::thumbs::Thumbs), the map and the camera's shots through
//! [`read`](super::thumbs::read), and compare and survey through
//! [`Decodes`](crate::decodes::Decodes). One video at a time, whichever view or window asks, as
//! each holds a pipeline and its decoder, and only for a video that a view still shows and a
//! library here holds. A video that shows no frame is noted in the cache as one no thumbnail could
//! be made of, so it is not tried again until it changes.

use crate::window::Window;
use crate::work::off_thread;
use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_channel::oneshot;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;
use violetear_core::{paths, thumb};

/// How long a video may take to show a frame.
const PATIENCE: Duration = Duration::from_secs(10);

/// The largest frame drawn, the spec's largest size, which the core shrinks to the one asked.
const LARGEST: f64 = 1024.0;

/// A video a view waits for.
struct Ask {
    window: Weak<Window>,
    /// Its path in the library where the view still wants it, as of now.
    wanted: Box<dyn Fn() -> Option<String>>,
    edge: u32,
    made: oneshot::Sender<gdk::Texture>,
}

/// How many videos were looked for in the cache, for `VIOLETEAR_BENCH_FRAME`.
#[cfg(feature = "bench")]
pub static LOOKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

thread_local! {
    /// Where the videos asked for wait their turn.
    static ASKS: UnboundedSender<Ask> = {
        let (tx, mut asks) = unbounded::<Ask>();
        glib::spawn_future_local(async move {
            while let Ok(ask) = asks.recv().await {
                let (Some(window), Some(rel)) = (ask.window.upgrade(), (ask.wanted)()) else {
                    continue;
                };
                let local = (window.library()).and_then(|l| Some(l.local()?.root().join(&rel)));
                let Some(path) = local else {
                    continue;
                };
                if let Some(texture) = thumbnail(&window, path, ask.edge).await {
                    let _ = ask.made.send(texture);
                }
            }
        });
        tx
    };
}

/// Have the thumbnail at `edge` pixels of a video of `window`'s library made in its turn of one of
/// its frames, where `wanted` still answers its path then. It is told where it is made, and
/// dropped where the video shows no frame or is of a library elsewhere.
pub fn make(
    window: &Rc<Window>,
    edge: u32,
    wanted: impl Fn() -> Option<String> + 'static,
) -> oneshot::Receiver<gdk::Texture> {
    let (made, texture) = oneshot::channel();
    let ask = Ask {
        window: Rc::downgrade(window),
        wanted: Box::new(wanted),
        edge,
        made,
    };
    let _ = ASKS.with(|asks| asks.unbounded_send(ask));
    texture
}

/// The thumbnail the cache holds of the video at `path`, as another view may have had it made
/// since, or one made of its frame.
async fn thumbnail(window: &Window, path: PathBuf, edge: u32) -> Option<gdk::Texture> {
    #[cfg(feature = "bench")]
    LOOKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (root, asked) = (paths::thumbnails_dir(), path.clone());
    let read = |png: PathBuf| gdk::Texture::from_filename(png).ok();
    let held = off_thread("frame", move || {
        // A placeholder, which would start GStreamer for nothing.
        if std::fs::metadata(&asked).is_ok_and(|m| m.len() == 0) {
            thumb::fail(&root, &asked);
        }
        match thumb::held(&root, &asked, edge) {
            Some((png, true)) => Some(read(png)),
            // A smaller one stands in until this one is made.
            _ => thumb::failed(&root, &asked).then_some(None),
        }
    });
    if let Some(held) = held.await? {
        return held;
    }
    let drawn = frame(window, &path).await;
    off_thread("frame", move || {
        let root = paths::thumbnails_dir();
        match drawn {
            Some((size, rgba)) => read(thumb::store(&root, &path, edge, size, rgba).ok()?),
            None => {
                thumb::fail(&root, &path);
                None
            }
        }
    })
    .await?
}

/// A frame of a video, its size and its RGBA pixels.
type Frame = ((u32, u32), Vec<u8>);

/// The first frame of the video at `path` as `window`'s renderer draws it, or where that is plain,
/// as of a clip that fades in, the one a third in, where GNOME's thumbnailer looks first. `None`
/// where GTK's media shows no frame of it within [`PATIENCE`].
async fn frame(window: &Window, path: &Path) -> Option<Frame> {
    let media = gtk::MediaFile::for_filename(path);
    media.set_muted(true);
    settled(&media, |_| {}).await;
    let mut shown = draw(window, &media);
    if (shown.as_ref()).is_some_and(|(_, rgba)| thumb::plain(rgba)) && media.is_seekable() {
        settled(&media, |media| media.seek(media.duration() / 3)).await;
        shown = draw(window, &media).or(shown);
    }
    media.clear();
    shown
}

/// Wait until `media` shows a frame it did not before `ask`, or fails, for [`PATIENCE`] at most. The
/// frame comes before the media tells how long it is and that a seek has ended, so for those too.
async fn settled(media: &gtk::MediaFile, ask: impl Fn(&gtk::MediaFile)) {
    let (tx, rx) = oneshot::channel::<()>();
    let (tx, fresh) = (Cell::new(Some(tx)), Cell::new(false));
    let tell = Rc::new(move |media: &gtk::MediaFile, drawn: bool| {
        fresh.set(fresh.get() || drawn && media.intrinsic_width() > 0);
        let still = media.is_prepared() && !media.is_seeking();
        if (media.error().is_some() || fresh.get() && still)
            && let Some(tx) = tx.take()
        {
            let _ = tx.send(());
        }
    });
    let tells = |drawn| {
        let tell = tell.clone();
        move |media: &gtk::MediaFile| tell(media, drawn)
    };
    let handlers = [
        media.connect_invalidate_contents(tells(true)),
        media.connect_prepared_notify(tells(false)),
        media.connect_seeking_notify(tells(false)),
        media.connect_error_notify(tells(false)),
    ];
    ask(media);
    let _ = glib::future_with_timeout(PATIENCE, rx).await;
    for handler in handlers {
        media.disconnect(handler);
    }
}

/// What `media` shows as `window`'s renderer draws it.
fn draw(window: &Window, media: &gtk::MediaFile) -> Option<Frame> {
    let (w, h) = (media.intrinsic_width(), media.intrinsic_height());
    if media.error().is_some() || w <= 0 || h <= 0 {
        return None;
    }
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
}
