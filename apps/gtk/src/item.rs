//! One photo as the views share it: the grid's cells, the loupe and the Info pane all show the same
//! [`Item`], so a change made through one shows in the others at once.

use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Ref, RefCell};
use std::rc::{Rc, Weak};
use violetear_core::{Meta, Photo};

/// What hears of each photo's change for as long as it is held ([`follow_all`]).
pub type Follower = Rc<Follow>;
type Follow = dyn Fn(&Item);

thread_local! {
    /// What hears of every photo's change at once, where a handler on each photo would cost one
    /// per photo, as the Info pane hears of the photos it shows.
    static FOLLOWERS: RefCell<Vec<Weak<Follow>>> = RefCell::default();
}

/// Call `follow` with each photo as it changes, for as long as the caller holds what this answers.
#[must_use]
pub fn follow_all(follow: impl Fn(&Item) + 'static) -> Follower {
    let follow: Follower = Rc::new(follow);
    FOLLOWERS.with_borrow_mut(|followers| {
        followers.retain(|follow| follow.strong_count() > 0);
        followers.push(Rc::downgrade(&follow));
    });
    follow
}

/// How many followers are held, for `VIOLETEAR_BENCH_LOUPES`.
#[cfg(feature = "bench")]
pub fn followers() -> usize {
    FOLLOWERS.with_borrow(|f| f.iter().filter(|f| f.strong_count() > 0).count())
}

mod imp {
    use super::*;
    use gtk::prelude::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Item)]
    pub struct Item {
        /// Always set, from [`super::Item::new`] on.
        pub photo: RefCell<Option<Photo>>,
        /// The thumbnail once it is read, dropped again while no cell shows it (`grid::thumbs`).
        #[property(get, set, nullable)]
        pub thumbnail: RefCell<Option<gdk::Texture>>,
        /// Whether the photo has no thumbnail to show, a RAW, a video or a file that does not read.
        #[property(get, set)]
        pub missing: Cell<bool>,
        /// Whether the photo holds edits not saved as they stand, which its cell marks.
        #[property(get, set)]
        pub edited: Cell<bool>,
        /// Bumped at each change of the photo, which the cells and the Info pane redraw on.
        #[property(get)]
        pub revision: Cell<u32>,
        /// How many photos the stack it heads holds while the grid shows stacks, 0 for a photo
        /// that heads none.
        #[property(get, set)]
        pub stack: Cell<u32>,
        /// Whether it lies in a stack the grid shows open, its top included.
        #[property(get, set)]
        pub open: Cell<bool>,
        /// Whether its thumbnail has been asked for since it last lost one, and the largest
        /// edge in pixels it was asked for at.
        pub asked: Cell<bool>,
        pub edge: Cell<u32>,
        /// The largest size of the cache its video's frame was asked for at since the file changed.
        pub framed: Cell<u32>,
        /// How many cells show it.
        pub bound: Cell<u32>,
        /// Sidecar writes on their way, during which a query's answer leaves it alone.
        pub writing: Cell<u32>,
        /// The grid's last query asked before its last write landed, whose answer, and those of
        /// the queries before it, may hold what it was before that write.
        pub stale: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Item {
        const NAME: &'static str = "VioletearItem";
        type Type = super::Item;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Item {}
}

glib::wrapper! {
    pub struct Item(ObjectSubclass<imp::Item>);
}

impl Item {
    pub fn new(photo: Photo) -> Item {
        let item: Item = glib::Object::new();
        item.imp().photo.replace(Some(photo));
        item
    }

    pub fn photo(&self) -> Ref<'_, Photo> {
        Ref::map(self.imp().photo.borrow(), |p| {
            p.as_ref().expect("an item holds its photo from the start")
        })
    }

    pub fn rel(&self) -> String {
        self.photo().rel.clone()
    }

    pub fn meta(&self) -> Meta {
        self.photo().meta.clone()
    }

    /// Show `meta` in every view of the photo.
    pub fn set_meta(&self, meta: Meta) {
        if let Some(photo) = self.imp().photo.borrow_mut().as_mut() {
            photo.meta = meta;
        }
        self.bump();
    }

    /// Call the photo `rel` from now on, as a rename it was given has named it.
    pub fn set_rel(&self, rel: &str) {
        if let Some(photo) = self.imp().photo.borrow_mut().as_mut() {
            photo.rel = rel.to_string();
        }
        self.bump();
    }

    /// Take in `photo` as the grid's query `ticket` found it in the index, unless a write of
    /// ours is on its way or landed after that query was asked. A file that changed loses its
    /// thumbnail, and the answer says so, to ask for it again.
    pub fn update(&self, photo: Photo, ticket: u64) -> bool {
        let imp = self.imp();
        if imp.writing.get() > 0 || ticket <= imp.stale.get() || *self.photo() == photo {
            return false;
        }
        let old = self.imp().photo.replace(Some(photo));
        self.bump();
        let changed = old.is_none_or(|old| {
            let new = self.photo();
            (old.size, old.mtime_ns) != (new.size, new.mtime_ns)
        });
        if changed {
            self.set_framed(0);
            self.forget_thumbnail();
        }
        changed
    }

    /// Drop the thumbnail, so the next cell to show the photo asks for it again.
    pub fn forget_thumbnail(&self) {
        self.imp().asked.set(false);
        self.set_missing(false);
        self.set_thumbnail(None::<gdk::Texture>);
    }

    /// Count a cell showing it, or with `false` one that no longer does.
    pub fn shown(&self, on: bool) {
        let n = self.imp().bound.get();
        self.imp()
            .bound
            .set(if on { n + 1 } else { n.saturating_sub(1) });
    }

    /// Whether a cell shows it.
    pub fn is_shown(&self) -> bool {
        self.imp().bound.get() > 0
    }

    /// Mark its thumbnail asked for, or with `false` not, answering whether it was.
    pub fn ask(&self, on: bool) -> bool {
        self.imp().asked.replace(on)
    }

    /// Mark its thumbnail asked for at `edge` pixels, answering whether it was asked for already
    /// at a size of the cache that holds `edge`, so a cell that grows past the size it holds asks
    /// for the next one.
    pub fn ask_at(&self, edge: u32) -> bool {
        let imp = self.imp();
        let size = violetear_core::thumb::size_for;
        let held = imp.asked.replace(true) && size(imp.edge.get()) >= size(edge);
        if !held {
            imp.edge.set(edge);
        }
        held
    }

    /// The size of the cache its video's frame was last asked for at, 0 before that.
    pub fn framed(&self) -> u32 {
        self.imp().framed.get()
    }

    pub fn set_framed(&self, size: u32) {
        self.imp().framed.set(size);
    }

    pub fn is_asked(&self) -> bool {
        self.imp().asked.get()
    }

    /// Count a sidecar write on its way.
    pub fn writing(&self) {
        let imp = self.imp();
        imp.writing.set(imp.writing.get() + 1);
    }

    /// Count a sidecar write landed while the grid's last query asked was `ticket`.
    pub fn landed(&self, ticket: u64) {
        let imp = self.imp();
        imp.writing.set(imp.writing.get().saturating_sub(1));
        imp.stale.set(ticket);
    }

    fn bump(&self) {
        let imp = self.imp();
        imp.revision.set(imp.revision.get().wrapping_add(1));
        self.notify_revision();
        // Out of the list first, as a follower may let another go or put a new one in.
        let followers: Vec<Follower> =
            FOLLOWERS.with_borrow(|f| f.iter().filter_map(Weak::upgrade).collect());
        followers.iter().for_each(|follow| follow(self));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_follower_hears_of_each_change_for_as_long_as_it_is_held() {
        let item = Item::new(Photo {
            rel: "a.jpg".to_string(),
            kind: violetear_core::Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Default::default(),
        });
        let heard = Rc::new(Cell::new(0));
        let hears = |heard: &Rc<Cell<u32>>| {
            let heard = heard.clone();
            follow_all(move |_| heard.set(heard.get() + 1))
        };
        let (kept, gone) = (hears(&heard), hears(&heard));
        item.set_rel("b.jpg");
        assert_eq!(heard.get(), 2);
        drop(gone);
        item.set_rel("c.jpg");
        assert_eq!(heard.get(), 3);
        drop(kept);
    }
}
