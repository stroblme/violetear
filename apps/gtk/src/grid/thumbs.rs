//! The grid's thumbnails, read for the cells on screen and nothing else.
//!
//! A cell that shows a photo asks for its thumbnail, and the asks go in batches to the library's
//! `thumbnails` on a worker (`Source::thumbnail_batch`), one batch at a time, so a fast scroll
//! leaves the photos it passed behind once they are off screen. Each batch takes the cells nearest the middle of the
//! view once a frame has laid them out, so a jump fills the view before the rows around it, which
//! GTK binds first. Each texture is made on the worker too. A photo of the batch on its way whose
//! cell lets it go is dropped as its turn comes, unless a cell shows it again by then, and asked
//! for again once a cell does. A photo no cell shows keeps its texture among the last [`KEEP`] such
//! photos, so scrolling back is instant while the memory stays bounded. A video the cache holds no
//! thumbnail of has one made of its frame (`frames.rs`).

use super::frames;
use crate::item::Item;
use crate::source::Source;
use crate::window::Window;
use crate::work::off_thread;
use futures_channel::mpsc::UnboundedReceiver;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use violetear_core::Kind;

/// Set while no cell shows a photo of the batch on its way, which the worker reads before it makes
/// the photo's thumbnail.
type Dropped = Arc<AtomicBool>;

/// Thumbnails kept for photos no cell shows: about 45 MB at the large size, and as many fewer as
/// a larger size's take more.
const KEEP: usize = 256;

pub struct Thumbs {
    /// Whose library the thumbnails come from, asked at each batch.
    window: Weak<Window>,
    /// The thumbnail's edge in pixels, the cell's at the display's scale.
    edge: Cell<u32>,
    /// The photos asked for and not yet sent, each with the cell that asked, if one did.
    queue: RefCell<Vec<(Item, Option<glib::WeakRef<gtk::Widget>>)>>,
    busy: Cell<bool>,
    /// Whether a batch waits for the next frame, so the cells GTK binds in one go are all asked
    /// for and laid out first.
    due: Cell<bool>,
    /// Photos no cell shows that still hold a texture, oldest first.
    kept: RefCell<VecDeque<Item>>,
    /// The photos of the batch on its way, each with the flag that drops it.
    sent: RefCell<Vec<(Item, Dropped)>>,
    /// How many batches went with a cell off screen while one on screen waited, which the grid
    /// drill counts.
    #[cfg(feature = "bench")]
    pub late: Cell<usize>,
    /// The photos batches dropped as their cells let them go, for the grid drill.
    #[cfg(feature = "bench")]
    pub dropped: RefCell<Vec<Item>>,
}

impl Thumbs {
    pub fn new(window: &Rc<Window>, edge: u32) -> Rc<Thumbs> {
        Rc::new(Thumbs {
            window: Rc::downgrade(window),
            edge: Cell::new(edge),
            queue: RefCell::default(),
            busy: Cell::new(false),
            due: Cell::new(false),
            kept: RefCell::default(),
            sent: RefCell::default(),
            #[cfg(feature = "bench")]
            late: Cell::new(0),
            #[cfg(feature = "bench")]
            dropped: RefCell::default(),
        })
    }

    pub fn set_edge(&self, edge: u32) {
        self.edge.set(edge);
    }

    /// The `cell` shows `item` now.
    pub fn bound(self: &Rc<Self>, item: &Item, cell: &impl IsA<gtk::Widget>) {
        item.shown(true);
        self.drop_unshown(item);
        self.ask(item, Some(cell.upcast_ref()));
        self.frame(item);
    }

    /// Have the thumbnail of `item`'s video made of its frame where the cache was found to hold
    /// none, or only a smaller one than the cells want, while a cell shows it.
    ///
    /// ponytail: a video smaller than its cell is looked for in the cache again each time a cell
    /// comes to show it, as its thumbnail never grows to the size asked for.
    fn frame(&self, item: &Item) {
        let edge = self.edge.get();
        let lacks = move |item: &Item| {
            let size = violetear_core::thumb::size_for(edge) as i32;
            let smaller = |held: gdk::Texture| held.width().max(held.height()) < size;
            item.missing() || item.thumbnail().is_some_and(smaller)
        };
        let video = item.photo().kind == Kind::Video;
        let Some(window) = (self.window.upgrade()).filter(|_| video && lacks(item)) else {
            return;
        };
        let asked = item.clone();
        let wanted = move || (asked.is_shown() && lacks(&asked)).then(|| asked.rel());
        let made = frames::make(&window, edge, wanted);
        let item = item.clone();
        glib::spawn_future_local(async move {
            if let Ok(texture) = made.await {
                item.set_thumbnail(Some(&texture));
                item.set_missing(false);
            }
        });
    }

    /// A cell no longer shows `item`.
    pub fn unbound(&self, item: &Item) {
        item.shown(false);
        self.drop_unshown(item);
        if item.is_shown() || item.thumbnail().is_none() {
            return;
        }
        let mut kept = self.kept.borrow_mut();
        kept.push_back(item.clone());
        let size = violetear_core::thumb::size_for(self.edge.get()).max(256) as usize;
        while kept.len() > KEEP * 256 * 256 / (size * size) {
            if let Some(old) = kept.pop_front().filter(|old| !old.is_shown()) {
                old.forget_thumbnail();
            }
        }
    }

    /// Have the batch on its way drop `item` where no cell shows it as its turn comes.
    fn drop_unshown(&self, item: &Item) {
        if let Some((_, dropped)) = self.sent.borrow().iter().find(|(i, _)| i == item) {
            dropped.store(!item.is_shown(), Ordering::Relaxed);
        }
    }

    /// Ask for `item`'s thumbnail while a cell shows it, unless it has one or has been asked for
    /// at a size of the cache that holds the cells'.
    pub fn want(self: &Rc<Self>, item: &Item) {
        if item.is_shown() {
            self.ask(item, None);
        }
    }

    fn ask(self: &Rc<Self>, item: &Item, cell: Option<&gtk::Widget>) {
        if item.ask_at(self.edge.get()) {
            return;
        }
        self.queue
            .borrow_mut()
            .push((item.clone(), cell.map(|c| c.downgrade())));
        if self.due.replace(true) {
            return;
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        // On idle from the window's next frame, so after it has laid out the cells GTK binds in
        // one go, which a cell bound again keeps the place of until then.
        let thumbs = Rc::downgrade(self);
        window.window.add_tick_callback(move |_, _| {
            let thumbs = thumbs.clone();
            glib::idle_add_local_once(move || {
                if let Some(thumbs) = thumbs.upgrade() {
                    thumbs.due.set(false);
                    thumbs.pump();
                }
            });
            glib::ControlFlow::Break
        });
    }

    /// The photos of the batch on its way, and those batches dropped as their cells let them go.
    #[cfg(feature = "bench")]
    pub fn dropping(&self) -> [Vec<Item>; 2] {
        let sent = self.sent.borrow().iter().map(|(i, _)| i.clone()).collect();
        [sent, self.dropped.borrow().clone()]
    }

    /// How many cells show a thumbnail once every cell shows its thumbnail or the sign that its
    /// photo has none, and some cell shows a photo.
    #[cfg(feature = "bench")]
    pub fn settled(&self, items: impl Iterator<Item = Item>) -> Option<usize> {
        let (mut cells, mut painted) = (0, 0);
        for item in items.filter(Item::is_shown) {
            cells += 1;
            if item.thumbnail().is_some() {
                painted += 1;
            } else if !item.missing() {
                return None;
            }
        }
        (!self.busy.get() && cells > 0).then_some(painted)
    }

    /// Send the next batch, of the photos still on screen nearest the middle of the view, unless
    /// one is on its way.
    fn pump(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(source) = self.window.upgrade().and_then(|w| w.library()) else {
            return;
        };
        let batch: Vec<Item> = {
            let mut queue = self.queue.borrow_mut();
            let (mut shown, gone): (Vec<_>, Vec<_>) =
                queue.drain(..).partition(|(item, _)| item.is_shown());
            // Asked again once a cell shows them again.
            for (item, _) in gone {
                item.ask(false);
            }
            shown.sort_by_cached_key(|(_, cell)| {
                cell.as_ref()
                    .and_then(|c| c.upgrade())
                    .map_or(i32::MAX, |c| off_middle(&c))
            });
            let size = source.thumbnail_batch();
            *queue = shown.split_off(size.min(shown.len()));
            #[cfg(feature = "bench")]
            if seen(&shown).any(|on| !on) && seen(&queue).any(|on| on) {
                self.late.set(self.late.get() + 1);
            }
            shown.into_iter().map(|(item, _)| item).collect()
        };
        if batch.is_empty() {
            return;
        }
        self.busy.set(true);
        let rels: Vec<String> = batch.iter().map(Item::rel).collect();
        let asked = rels.clone();
        let flags: Vec<Dropped> = batch.iter().map(|_| Dropped::default()).collect();
        let sent = batch.iter().cloned().zip(flags.iter().cloned()).collect();
        self.sent.replace(sent);
        let by_rel: Vec<(String, Dropped)> = rels.iter().cloned().zip(flags).collect();
        let wanted = move |rel: &str| {
            // A drill holds each photo back here, to let its cell go first.
            #[cfg(feature = "bench")]
            crate::decodes::bench_delay();
            let flag = by_rel.iter().find(|(r, _)| r == rel);
            flag.is_none_or(|(_, dropped)| !dropped.load(Ordering::Relaxed))
        };
        let mut rx = read_while(source, rels, self.edge.get(), wanted);
        let thumbs = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut again = Vec::new();
            while let Ok((rel, texture, dropped)) = rx.recv().await {
                let Some(at) = asked.iter().position(|r| *r == rel) else {
                    continue;
                };
                let Some(item) = Some(&batch[at]).filter(|i| i.is_asked()) else {
                    continue;
                };
                // A rename on the way leaves the file read under another name, so it is asked for
                // again.
                if item.rel() != rel {
                    item.ask(false);
                    again.push(item.clone());
                    continue;
                }
                match texture {
                    Some(texture) => {
                        item.set_thumbnail(Some(texture));
                        if let Some(thumbs) = thumbs.upgrade() {
                            thumbs.frame(item);
                        }
                    }
                    // Dropped as its cell let it go, so asked again once one shows it.
                    None if dropped => {
                        item.ask(false);
                        again.push(item.clone());
                        #[cfg(feature = "bench")]
                        if let Some(thumbs) = thumbs.upgrade() {
                            thumbs.dropped.borrow_mut().push(item.clone());
                        }
                    }
                    None => {
                        item.set_missing(true);
                        if let Some(thumbs) = thumbs.upgrade() {
                            thumbs.frame(item);
                        }
                    }
                }
            }
            if let Some(thumbs) = thumbs.upgrade() {
                thumbs.sent.borrow_mut().clear();
                thumbs.busy.set(false);
                for item in &again {
                    thumbs.want(item);
                }
                thumbs.pump();
            }
        });
    }
}

/// Read the thumbnails of `rels` at `edge` pixels from `source`, `window`'s library, on a worker,
/// each sent with its path as it lands, `None` for a photo that has none. A RAW lands twice where
/// a smaller one stands in first, and a video again once one is made of its frame.
pub fn read(
    window: &Rc<Window>,
    source: Arc<Source>,
    rels: Vec<String>,
    edge: u32,
) -> UnboundedReceiver<(String, Option<gdk::Texture>)> {
    let (tx, rx) = futures_channel::mpsc::unbounded();
    let (mut landed, window) = (
        read_while(source, rels, edge, |_| true),
        Rc::downgrade(window),
    );
    glib::spawn_future_local(async move {
        while let Ok((rel, texture, _)) = landed.recv().await {
            let missing = texture.is_none() && Kind::of(Path::new(&rel)) == Some(Kind::Video);
            let _ = tx.unbounded_send((rel.clone(), texture));
            let Some(window) = window.upgrade().filter(|_| missing) else {
                continue;
            };
            let (asked, view) = (rel.clone(), tx.clone());
            let wanted = move || (!view.is_closed()).then(|| asked.clone());
            let (made, tx) = (frames::make(&window, edge, wanted), tx.clone());
            glib::spawn_future_local(async move {
                if let Ok(texture) = made.await {
                    let _ = tx.unbounded_send((rel, Some(texture)));
                }
            });
        }
    });
    rx
}

/// [`read`], dropping each photo that `wanted` no longer wants as its turn comes, which comes
/// back as `None` and `true`.
fn read_while(
    source: Arc<Source>,
    rels: Vec<String>,
    edge: u32,
    wanted: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> UnboundedReceiver<(String, Option<gdk::Texture>, bool)> {
    use violetear_api::Error::Core;
    let (tx, rx) = futures_channel::mpsc::unbounded();
    glib::spawn_future_local(off_thread("thumbnail", move || {
        source.thumbnails(&rels, edge, wanted, |rel, made| {
            let dropped = matches!(made, Err(Core(violetear_core::Error::Cancelled)));
            let texture = made
                .ok()
                .and_then(|png| gdk::Texture::from_filename(png).ok());
            let _ = tx.unbounded_send((rel.to_string(), texture, dropped));
        });
    }));
    rx
}

/// How far the middle of `cell` lies from the middle of the scrolled view round it, in pixels, or
/// `i32::MAX` where it is in none or not laid out yet.
fn off_middle(cell: &gtk::Widget) -> i32 {
    let view = cell.ancestor(gtk::ScrolledWindow::static_type());
    let bounds = view.as_ref().and_then(|view| cell.compute_bounds(view));
    match (view, bounds) {
        (Some(view), Some(at)) if at.height() > 0.0 => {
            (at.y() + at.height() / 2.0 - view.height() as f32 / 2.0).abs() as i32
        }
        _ => i32::MAX,
    }
}

/// Whether each of `asked`'s cells lies on screen, in the scrolled view round it.
#[cfg(feature = "bench")]
fn seen(asked: &[(Item, Option<glib::WeakRef<gtk::Widget>>)]) -> impl Iterator<Item = bool> + '_ {
    asked.iter().map(|(_, cell)| {
        let cell = cell.as_ref().and_then(|c| c.upgrade());
        let view = (cell.as_ref()).and_then(|c| c.ancestor(gtk::ScrolledWindow::static_type()));
        let bounds = cell
            .zip(view.as_ref())
            .and_then(|(c, v)| c.compute_bounds(v));
        bounds
            .zip(view)
            .is_some_and(|(at, view)| at.y() + at.height() > 0.0 && at.y() < view.height() as f32)
    })
}
