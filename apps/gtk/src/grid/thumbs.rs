//! The grid's thumbnails, read for the cells on screen and nothing else.
//!
//! A cell that shows a photo asks for its thumbnail, and the asks go in small batches to the
//! library's `thumbnails` on a worker, one batch at a time, so a fast scroll leaves the photos it
//! passed behind once they are off screen. Each texture is made on the worker too. A photo no cell
//! shows keeps its texture among the last [`KEEP`] such photos, so scrolling back is instant
//! while the memory stays bounded.

use crate::item::Item;
use crate::window::Window;
use crate::work::off_thread;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

/// Thumbnails kept for photos no cell shows: about 45 MB at the large size.
const KEEP: usize = 256;

pub struct Thumbs {
    /// Whose library the thumbnails come from, asked at each batch.
    window: Weak<Window>,
    /// The thumbnail's edge in pixels, the cell's at the display's scale.
    edge: Cell<u32>,
    /// The photos asked for and not yet sent, in the order they were asked.
    queue: RefCell<Vec<Item>>,
    busy: Cell<bool>,
    /// Photos no cell shows that still hold a texture, oldest first.
    kept: RefCell<VecDeque<Item>>,
}

impl Thumbs {
    pub fn new(window: &Rc<Window>, edge: u32) -> Rc<Thumbs> {
        Rc::new(Thumbs {
            window: Rc::downgrade(window),
            edge: Cell::new(edge),
            queue: RefCell::default(),
            busy: Cell::new(false),
            kept: RefCell::default(),
        })
    }

    pub fn set_edge(&self, edge: u32) {
        self.edge.set(edge);
    }

    /// A cell shows `item` now.
    pub fn bound(self: &Rc<Self>, item: &Item) {
        item.shown(true);
        self.want(item);
    }

    /// A cell no longer shows `item`.
    pub fn unbound(&self, item: &Item) {
        item.shown(false);
        if item.is_shown() || item.thumbnail().is_none() {
            return;
        }
        let mut kept = self.kept.borrow_mut();
        kept.push_back(item.clone());
        while kept.len() > KEEP {
            if let Some(old) = kept.pop_front().filter(|old| !old.is_shown()) {
                old.forget_thumbnail();
            }
        }
    }

    /// Ask for `item`'s thumbnail, unless it has one or has been asked for.
    pub fn want(self: &Rc<Self>, item: &Item) {
        if item.ask(true) {
            return;
        }
        self.queue.borrow_mut().push(item.clone());
        self.pump();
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

    /// Send the next batch, of the photos still on screen, unless one is on its way.
    fn pump(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(source) = self.window.upgrade().and_then(|w| w.library()) else {
            return;
        };
        let batch: Vec<Item> = {
            let mut queue = self.queue.borrow_mut();
            let (shown, gone): (Vec<Item>, Vec<Item>) = queue.drain(..).partition(Item::is_shown);
            // Asked again once a cell shows them again.
            for item in gone {
                item.ask(false);
            }
            let size = std::thread::available_parallelism().map_or(4, |n| n.get());
            let rest = shown.get(size..).map(<[Item]>::to_vec).unwrap_or_default();
            *queue = rest;
            shown.into_iter().take(size).collect()
        };
        if batch.is_empty() {
            return;
        }
        self.busy.set(true);
        let rels: Vec<String> = batch.iter().map(Item::rel).collect();
        let asked = rels.clone();
        let edge = self.edge.get();
        let (tx, mut rx) = futures_channel::mpsc::unbounded();
        glib::spawn_future_local(off_thread("thumbnail", move || {
            source.thumbnails(&rels, edge, |rel, made| {
                let texture = made
                    .ok()
                    .and_then(|png| gdk::Texture::from_filename(png).ok());
                let _ = tx.unbounded_send((rel.to_string(), texture));
            });
        }));
        let thumbs = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut again = Vec::new();
            while let Ok((rel, texture)) = rx.recv().await {
                let item = asked.iter().position(|r| *r == rel).map(|at| &batch[at]);
                let Some(item) = item.filter(|i| i.is_asked()) else {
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
                    Some(texture) => item.set_thumbnail(Some(texture)),
                    None => item.set_missing(true),
                }
            }
            if let Some(thumbs) = thumbs.upgrade() {
                thumbs.busy.set(false);
                for item in &again {
                    thumbs.want(item);
                }
                thumbs.pump();
            }
        });
    }
}
