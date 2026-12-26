//! Duplicates and similar photos: a tab listing the library's groups of files that hold the same
//! bytes, or of photos that look alike, each a row of its photos with their names, folders and
//! sizes, and for similar ones how many bits each lies from the group's first.
//!
//! The groups come from the library on a worker, newest first, and again after its news while the
//! tab is in front, or as it comes to the front after some, and each row lays out the photos of the
//! group it is bound to, so only the rows on screen hold tiles. The arrows move the photo the
//! culling keys act on, outlined in the accent colour, Enter opens it in the loupe, `C` compares it
//! with the rest of its group, and Reject All but the Best (`B`) keeps a group's highest rated
//! photo, the largest and then the oldest of those rated alike, and rejects the rest.

mod rows;

use crate::analysis;
use crate::cull::{self, Edit};
use crate::grid::thumbs::Thumbs;
use crate::item::Item;
use crate::statusbar::Operation;
use crate::tile::Tile;
use crate::views::Front;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::{Flag, Photo, Query};
use gtk::{gdk, gio, glib};
use rows::{Found, Row, all_but_best, details, fingerprint, row, with_photos};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

/// The photos a group's row shows at first, and how many more each press of its Show More button
/// shows, so a timelapse of thousands of alike frames stays one row of tiles.
const SHOWN: usize = 24;

/// What the tab lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Find {
    /// Files that hold the same bytes.
    Duplicates,
    /// Photos whose pHashes lie close.
    Similar,
}

impl Find {
    /// The tab's title.
    pub fn title(self) -> &'static str {
        match self {
            Find::Duplicates => "Duplicates",
            Find::Similar => "Similar Photos",
        }
    }
}

/// One group: its photos, what each one's tile says under its folder, and how many of them its
/// row shows, which Show More raises and a find of the same group keeps.
struct Group {
    items: Vec<Item>,
    details: Vec<String>,
    shown: Cell<usize>,
}

impl Group {
    /// How many photos the row shows, which the arrows reach.
    fn shown(&self) -> usize {
        self.items.len().min(self.shown.get())
    }
}

/// Alike as the rows lay them out, whatever their rows show.
impl PartialEq for Group {
    fn eq(&self, other: &Group) -> bool {
        self.items == other.items && self.details == other.details
    }
}

pub struct Groups {
    /// The tab's page, which holds the keyboard while the tab is in front.
    pub page: gtk::Box,
    find: Cell<Find>,
    banner: adw::Banner,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    scroller: gtk::ScrolledWindow,
    list: gtk::ListView,
    /// One entry a group, its index, for the list.
    store: gio::ListStore,
    groups: RefCell<Vec<Group>>,
    /// The rows bound, by the group each shows.
    rows: RefCell<HashMap<usize, Rc<Row>>>,
    /// The RAW+JPEG partners of each photo listed that has any, by its item, which a cull here
    /// reaches (`cull::with_partners`).
    partners: RefCell<HashMap<Item, Vec<Item>>>,
    /// The photo the keys act on, as its group and its place in it.
    active: Cell<(usize, usize)>,
    thumbs: Rc<Thumbs>,
    /// Counts the finds asked, so only the newest answer lands.
    ticket: Cell<u64>,
    /// The newest find's groups and the `fingerprint` of what it read them from, which a find
    /// that reads the same takes again rather than hashing or comparing the photos anew, as after
    /// a cull, which changes only sidecars.
    last: RefCell<Option<(u64, Arc<Found>)>>,
    /// The analysis pass's batches the window had heard of as the newest find was asked.
    heard: Cell<u64>,
    /// The newest count of the photos left to measure taken in (`analysis::newer`).
    counted: Cell<u64>,
    /// Whether the newest find is on its way, and whether the library changed since it was asked,
    /// so it looks again ([`Self::follow`]).
    running: Cell<bool>,
    again: Cell<bool>,
    /// The operation bar's hold while a find over groups shown reads the photos anew, which says it
    /// in place of the spinner's page.
    busy: RefCell<Option<Operation>>,
    /// How many finds were asked, and how many of them held the operation bar.
    #[cfg(feature = "bench")]
    looks: Cell<(u32, u32)>,
    window: Weak<Window>,
}

impl Groups {
    pub fn new(window: &Rc<Window>) -> Rc<Groups> {
        let thumbs = Thumbs::new(
            window,
            crate::grid::thumb_edge(window.window.scale_factor()),
        );
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .focusable(false)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let empty = adw::StatusPage::builder()
            .icon_name("edit-find-symbolic")
            .build();
        let busy = adw::StatusPage::builder()
            .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
            .title("Looking Through the Photos")
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("groups"));
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&busy, Some("busy"));
        let banner = analysis::banner();
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .focusable(true)
            .build();
        page.append(&banner);
        page.append(&stack);
        let groups = Rc::new(Groups {
            page,
            find: Cell::new(Find::Duplicates),
            banner,
            stack,
            empty,
            scroller,
            list,
            store,
            groups: RefCell::default(),
            rows: RefCell::default(),
            partners: RefCell::default(),
            active: Cell::new((0, 0)),
            thumbs,
            ticket: Cell::new(0),
            last: RefCell::default(),
            heard: Cell::new(0),
            counted: Cell::new(0),
            running: Cell::new(false),
            again: Cell::new(false),
            busy: RefCell::default(),
            #[cfg(feature = "bench")]
            looks: Cell::default(),
            window: Rc::downgrade(window),
        });
        groups.list.set_factory(Some(&groups.factory()));
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&groups);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(groups) if groups.key(key, state) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        groups.page.add_controller(keys);
        let thumbs = groups.thumbs.clone();
        groups.page.connect_scale_factor_notify(move |page| {
            thumbs.set_edge(crate::grid::thumb_edge(page.scale_factor()));
        });
        groups
    }

    /// The rows' factory: each row lays out the tiles of the group it is bound to, made as it
    /// needs them and kept for the next group.
    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let weak = Rc::downgrade(self);
        let setup = move |list_item: &gtk::ListItem| {
            list_item.set_focusable(false);
            list_item.set_activatable(false);
            let row = Rc::new(row(&weak));
            list_item.set_child(Some(&row.root));
            row
        };
        let weak = Rc::downgrade(self);
        let bind = move |list_item: &gtk::ListItem, row: &Rc<Row>| {
            if let Some(groups) = weak.upgrade() {
                groups.bind(row, list_item.position() as usize);
            }
        };
        let weak = Rc::downgrade(self);
        let unbind = move |_: &gtk::ListItem, row: &Rc<Row>| {
            if let Some(groups) = weak.upgrade() {
                groups.unbind(row);
            }
        };
        crate::grid::list_factory(setup, bind, unbind)
    }

    /// Lay `row` out for group `at`.
    fn bind(self: &Rc<Self>, row: &Rc<Row>, at: usize) {
        self.unbind(row);
        let groups = self.groups.borrow();
        let Some(group) = groups.get(at) else {
            return;
        };
        let n = group.items.len();
        row.group.set(Some(at));
        row.title.set_label(&format!("{n} Photos"));
        let shown_n = group.shown();
        let mut shown = row.shown.borrow_mut();
        while shown.len() < shown_n {
            let tile = Tile::new();
            let child = gtk::FlowBoxChild::builder()
                .child(&tile.root)
                .focusable(false)
                .build();
            let (weak, place) = (Rc::downgrade(self), shown.len());
            let click = gtk::GestureClick::new();
            let group = row.group.clone();
            // A double-click opens the photo in the loupe, as Enter does.
            click.connect_pressed(move |_, n, _, _| {
                if let (Some(groups), Some(at)) = (weak.upgrade(), group.get()) {
                    groups.set_active((at, place));
                    groups.page.grab_focus();
                    if n == 2 {
                        groups.open_active();
                    }
                }
            });
            tile.root.add_controller(click);
            // A right click makes the tile the active one and opens its photo's menu.
            let (weak, group) = (Rc::downgrade(self), row.group.clone());
            crate::menu::on_right_click(&tile.root, move |root, at| {
                if let (Some(groups), Some(row)) = (weak.upgrade(), group.get()) {
                    groups.set_active((row, place));
                    crate::menu::popup(root, &crate::menu::photo_menu(), Some(at));
                }
            });
            row.tiles.append(&child);
            shown.push(tile);
        }
        for (place, tile) in shown.iter().enumerate() {
            let child = tile.root.parent();
            match group.items.get(place).filter(|_| place < shown_n) {
                Some(item) => {
                    tile.bind(item, &group.details[place], &[], &self.thumbs);
                    tile.set_active(self.active.get() == (at, place));
                }
                None => tile.unbind(&self.thumbs),
            }
            if let Some(child) = child {
                child.set_visible(place < shown_n);
            }
        }
        let more = (n - shown_n).min(SHOWN);
        row.more.set_label(&format!("Show {more} More"));
        row.more.set_visible(more > 0);
        self.rows.borrow_mut().insert(at, row.clone());
    }

    fn unbind(&self, row: &Row) {
        // Only its own entry, as a row bound to the group since may hold it already.
        if let Some(at) = row.group.take() {
            let mut rows = self.rows.borrow_mut();
            if rows.get(&at).is_some_and(|r| std::ptr::eq(r.as_ref(), row)) {
                rows.remove(&at);
            }
        }
        for tile in row.shown.borrow().iter() {
            tile.unbind(&self.thumbs);
        }
    }

    /// List `find`'s groups afresh, saying so while they are on their way.
    pub fn start(self: &Rc<Self>, find: Find) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(library) = window.library() else {
            return;
        };
        // The other find's groups go, so none keeps its row under that find's heading.
        if self.find.replace(find) != find {
            self.store.remove_all();
            self.groups.take();
            self.last.take();
        }
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        self.running.set(true);
        self.again.set(false);
        #[cfg(feature = "bench")]
        self.looks.set((self.looks.get().0 + 1, self.looks.get().1));
        self.heard.set(window.batches.get());
        let asked = window.grid().map_or(0, |g| g.ticket());
        let shown = self.store.n_items() > 0;
        if !shown {
            self.stack.set_visible_child_name("busy");
        }
        // The operation bar only for a find that has something to read.
        self.busy.take();
        let (reads, reading) = futures_channel::oneshot::channel();
        let (weak, bar) = (Rc::downgrade(self), window.busy.clone());
        glib::spawn_future_local(async move {
            let read = reading.await.is_ok() && shown;
            let running = |g: &Rc<Groups>| read && g.running.get() && g.ticket.get() == ticket;
            if let Some(groups) = weak.upgrade().filter(running) {
                groups.busy.replace(Some(bar.start()));
                #[cfg(feature = "bench")]
                groups
                    .looks
                    .set((groups.looks.get().0, groups.looks.get().1 + 1));
            }
        });
        let distance = window.shell.config.borrow().similar_distance;
        // Similar photos also move with the distance and with each batch the analysis pass measures.
        let salt = (find == Find::Similar).then_some((distance, self.heard.get()));
        let last = self.last.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = off_thread("find", move || -> colibri_api::Result<_> {
                let photos = library.photos_under("", &Query::default())?;
                let read = fingerprint(&photos, salt);
                let groups = match last {
                    Some((was, groups)) if was == read => groups,
                    _ => {
                        let _ = reads.send(());
                        Arc::new(match find {
                            Find::Duplicates => (library.duplicates()?.into_iter())
                                .map(|g| g.into_iter().map(|rel| (rel, None)).collect())
                                .collect(),
                            Find::Similar => (library.similar(distance)?.into_iter())
                                .map(|g| g.into_iter().map(|a| (a.rel, Some(a.distance))).collect())
                                .collect(),
                        })
                    }
                };
                let listed: Vec<String> = groups.iter().flatten().map(|(r, _)| r.clone()).collect();
                let partners = crate::cull::partners(&listed, &photos);
                let shown = with_photos(&groups, photos);
                Ok((read, groups, shown, partners))
            });
            let found = found.await;
            let Some(groups) = weak.upgrade().filter(|g| g.ticket.get() == ticket) else {
                return;
            };
            let Some(window) = groups.window.upgrade() else {
                return;
            };
            groups.running.set(false);
            groups.busy.take();
            match found {
                Some(Ok((read, found, shown, partners))) => {
                    groups.last.replace(Some((read, found)));
                    groups.show(&window, shown, partners, asked);
                }
                Some(Err(e)) => window.toast(&format!("Cannot look through the library: {e}")),
                None => {}
            }
            groups.follow();
        });
        if find == Find::Similar {
            window.count_unanalysed();
        } else {
            self.banner.set_revealed(false);
        }
    }

    /// Show `found`, each photo the one item the window has for it (`Window::shared`), so an edit
    /// shows in every view and a cull here writes what the grid's edits left. A photo held already
    /// takes in what the find read, unless a write landed after the grid's query `asked`, and the
    /// rows from the first group that changed on are laid out again, the active photo kept. A
    /// group keeps the photos Show More brought into its row while it holds any of them, and the
    /// listed photos' `partners` are kept for a cull here.
    fn show(
        &self,
        window: &Window,
        found: Vec<Vec<(Photo, Option<u32>)>>,
        partners: HashMap<String, Vec<Photo>>,
        asked: u64,
    ) {
        let mut shared = window.shared();
        let mut listed = HashMap::new();
        let more: HashMap<Item, usize> = (self.groups.borrow().iter())
            .filter(|g| g.shown.get() > SHOWN)
            .flat_map(|g| g.items.iter().map(|i| (i.clone(), g.shown.get())))
            .collect();
        let groups: Vec<Group> = (found.into_iter())
            .map(|group| {
                let (items, details): (Vec<Item>, Vec<String>) = (group.into_iter())
                    .map(|(photo, distance)| {
                        let details = details(&photo, distance);
                        let rel = photo.rel.clone();
                        let (item, changed) = window.item_of(&shared, photo, asked);
                        if changed {
                            self.thumbs.want(&item);
                        }
                        listed.insert(rel, item.clone());
                        (item, details)
                    })
                    .unzip();
                let shown = items.iter().filter_map(|i| more.get(i)).max();
                Group {
                    items,
                    details,
                    shown: Cell::new(shown.map_or(SHOWN, |&n| n)),
                }
            })
            .collect();
        // A partner listed too is the one item of its photo.
        shared.extend(
            groups
                .iter()
                .flat_map(|g| g.items.iter().map(|i| (i.rel(), i.clone()))),
        );
        let partners = (partners.into_iter())
            .filter_map(|(rel, photos)| {
                let items = photos
                    .into_iter()
                    .map(|p| window.item_of(&shared, p, asked).0);
                Some((listed.get(&rel)?.clone(), items.collect()))
            })
            .collect();
        self.partners.replace(partners);
        let n = groups.len();
        let active = self.active_item().and_then(|item| {
            (groups.iter().enumerate()).find_map(|(at, g)| {
                let place = g.items.iter().position(|i| *i == item)?;
                (place < g.shown()).then_some((at, place))
            })
        });
        let was = self.active.replace(active.unwrap_or((0, 0)));
        let old = self.groups.replace(groups);
        let head = (old.iter().zip(self.groups.borrow().iter()))
            .take_while(|(a, b)| a == b)
            .count();
        if head < old.len().max(n) {
            let entries: Vec<glib::BoxedAnyObject> =
                (head..n).map(glib::BoxedAnyObject::new).collect();
            self.store
                .splice(head as u32, self.store.n_items() - head as u32, &entries);
        }
        if was != self.active.get() {
            self.outline(was, false);
            self.outline(self.active.get(), true);
        }
        self.empty.set_title(match self.find.get() {
            Find::Duplicates => "No Duplicates",
            Find::Similar => "No Similar Photos",
        });
        self.stack
            .set_visible_child_name(if n == 0 { "empty" } else { "groups" });
        window.sync_info();
        // Compare opened from here steps through its group as listed now.
        let compare = window.compare.borrow().clone();
        if let Some((compare, shown)) =
            compare.and_then(|c| Some((c.clone(), c.opened_from(Front::Groups)?)))
        {
            let group = (self.groups.borrow().iter())
                .find(|g| shown.iter().any(|i| g.items.contains(i)))
                .map(|g| g.items.clone());
            compare.step_through(group.unwrap_or_default());
        }
    }

    /// Look again, as the library changed, once [`Self::follow`] may.
    pub fn refresh(self: &Rc<Self>) {
        self.again.set(true);
        self.follow();
    }

    /// Look again where the library changed since the newest find, once that has landed, so a run
    /// of news costs one find at a time, and while the tab or compare opened from it is in front of
    /// a pane, as each find lists every photo of the library.
    pub fn follow(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let compare = window.compare.borrow().clone();
        let compared = || compare.is_some_and(|c| c.page.is_mapped() && c.from() == Front::Groups);
        let open = self.page.parent().is_some();
        let front = open && (self.page.is_mapped() || compared());
        if self.again.get() && !self.running.get() && front {
            self.start(self.find.get());
        }
    }

    /// Say how many photos the analysis pass has yet to measure, as the count `nth` found, and
    /// look again once it is done with a batch the find did not see, the window having heard of
    /// `heard` batches, since only measured photos have a pHash to group by.
    pub fn analysing(self: &Rc<Self>, left: usize, heard: u64, nth: u64) {
        if !analysis::newer(&self.counted, nth)
            || self.find.get() != Find::Similar
            || self.page.parent().is_none()
        {
            return;
        }
        analysis::show_left(&self.banner, left);
        if analysis::ended(left, self.heard.get(), heard) {
            self.refresh();
        }
    }

    /// Every photo of the groups and their partners, which the grid takes as its items as it
    /// lists them.
    pub fn items(&self) -> Vec<Item> {
        let partners = self.partners.borrow();
        (self.groups.borrow().iter())
            .flat_map(|g| g.items.iter().cloned())
            .chain(partners.values().flatten().cloned())
            .collect()
    }

    /// The RAW+JPEG partners of `items` among the photos listed.
    pub fn partners(&self, items: &[Item]) -> Vec<Item> {
        let partners = self.partners.borrow();
        (items.iter())
            .flat_map(|i| partners.get(i).into_iter().flatten().cloned())
            .collect()
    }

    /// Every photo of the group `item` lies in, which compare steps through from here.
    pub fn group_of(&self, item: &Item) -> Vec<Item> {
        let groups = self.groups.borrow();
        let group = groups.iter().find(|g| g.items.contains(item));
        group.map_or_else(Vec::new, |g| g.items.clone())
    }

    /// Give the tab the keyboard again, `select` the active photo where its row shows it, as
    /// compare opened from here goes back.
    pub fn back(self: &Rc<Self>, select: Option<&Item>) {
        let at = select.and_then(|item| {
            (self.groups.borrow().iter().enumerate()).find_map(|(at, g)| {
                Some((at, g.items[..g.shown()].iter().position(|i| i == item)?))
            })
        });
        if let Some(at) = at {
            self.set_active(at);
        }
        self.page.grab_focus();
    }

    /// The photo the culling keys act on.
    pub fn active_item(&self) -> Option<Item> {
        let (at, place) = self.active.get();
        self.groups.borrow().get(at)?.items.get(place).cloned()
    }

    /// Where the menu Menu or Shift+F10 asks for opens: on the active photo's tile, while its row
    /// is laid out.
    pub fn menu_anchor(&self) -> Option<crate::menu::Anchor> {
        let (at, place) = self.active.get();
        let rows = self.rows.borrow();
        let tile = rows.get(&at)?.shown.borrow().get(place)?.root.clone();
        Some((tile.upcast(), None))
    }

    /// Make `place` in group `at` the photo the keys act on, scrolled into view.
    fn set_active(self: &Rc<Self>, (at, place): (usize, usize)) {
        let old = self.active.replace((at, place));
        self.outline(old, false);
        match self.outline((at, place), true) {
            Some(tile) => self.reveal(&tile),
            // Not laid out: its row is brought up, and bound with the outline.
            None => self
                .list
                .scroll_to(at as u32, gtk::ListScrollFlags::NONE, None),
        }
        if let Some(window) = self.window.upgrade() {
            window.sync_info();
        }
    }

    /// Outline the tile of `place` in group `at` as the active one, or not, where its row is
    /// laid out, and answer it.
    fn outline(&self, (at, place): (usize, usize), on: bool) -> Option<Rc<Tile>> {
        let tile = self
            .rows
            .borrow()
            .get(&at)?
            .shown
            .borrow()
            .get(place)
            .cloned()?;
        tile.set_active(on);
        Some(tile)
    }

    /// Open the active photo itself in the loupe, as the Folders pane opens a photo.
    fn open_active(&self) {
        if let (Some(window), Some(item)) = (self.window.upgrade(), self.active_item()) {
            window.pick_photo(&item.rel(), true);
        }
    }

    /// Scroll so `tile` shows whole, as a group's row may be taller than the view.
    fn reveal(&self, tile: &Tile) {
        let Some(bounds) = tile.root.compute_bounds(&self.scroller) else {
            return;
        };
        let adjustment = self.scroller.vadjustment();
        let (top, bottom) = (
            f64::from(bounds.y()),
            f64::from(bounds.y() + bounds.height()),
        );
        if top < 0.0 {
            adjustment.set_value(adjustment.value() + top);
        } else if bottom > adjustment.page_size() {
            adjustment.set_value(adjustment.value() + bottom - adjustment.page_size());
        }
    }

    /// Reject every photo of group `at` but its best (`all_but_best`) through the culling's
    /// writes, so the toast says so with Undo.
    fn keep_best(&self, at: usize) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let rest = self.groups.borrow().get(at).map(|g| all_but_best(&g.items));
        if let Some(rest) = rest {
            cull::apply(&window, &rest, Edit::Flag(Flag::Reject), true);
        }
    }

    /// Show the next [`SHOWN`] photos of group `at` in its row, which the arrows then reach.
    fn show_more(self: &Rc<Self>, at: usize) {
        if let Some(group) = self.groups.borrow().get(at) {
            group.shown.set(group.shown.get() + SHOWN);
        }
        let row = self.rows.borrow().get(&at).cloned();
        if let Some(row) = row {
            self.bind(&row, at);
        }
    }

    /// What a key does in the tab: Left and Right step through the photos, Up and Down move to
    /// the group before or after, Enter opens the photo in the loupe, `C` compares it with the
    /// rest of its group, `B` keeps the group's best, Escape goes back to the grid, and the
    /// culling keys cull the photo.
    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let sizes: Vec<usize> = self.groups.borrow().iter().map(Group::shown).collect();
        let Some(&last) = sizes.last() else {
            if key == Key::Escape {
                window.grid_with(None);
                return true;
            }
            return false;
        };
        let (at, place) = self.active.get();
        match key {
            Key::Left | Key::KP_Left if place > 0 => self.set_active((at, place - 1)),
            Key::Left | Key::KP_Left if at > 0 => self.set_active((at - 1, sizes[at - 1] - 1)),
            Key::Right | Key::KP_Right if place + 1 < sizes[at] => {
                self.set_active((at, place + 1));
            }
            Key::Right | Key::KP_Right if at + 1 < sizes.len() => self.set_active((at + 1, 0)),
            Key::Up | Key::KP_Up if at > 0 => {
                self.set_active((at - 1, place.min(sizes[at - 1] - 1)));
            }
            Key::Down | Key::KP_Down if at + 1 < sizes.len() => {
                self.set_active((at + 1, place.min(sizes[at + 1] - 1)));
            }
            Key::Home if cull::alone(state) => self.set_active((0, 0)),
            Key::End if cull::alone(state) => self.set_active((sizes.len() - 1, last - 1)),
            Key::Left | Key::KP_Left | Key::Right | Key::KP_Right => {}
            Key::Up | Key::KP_Up | Key::Down | Key::KP_Down => {}
            Key::b | Key::B if cull::alone(state) => self.keep_best(at),
            Key::c | Key::C if cull::alone(state) => crate::compare::open(&window),
            Key::Return | Key::KP_Enter | Key::ISO_Enter => self.open_active(),
            Key::Escape => window.grid_with(None),
            _ => {
                let items: Vec<Item> = self.active_item().into_iter().collect();
                return cull::key(&window, &items, key, state);
            }
        }
        true
    }

    /// Let go of the groups and their tiles, as the tab closes.
    pub fn clear(&self) {
        self.store.remove_all();
        self.groups.take();
        self.partners.take();
        self.last.take();
        self.ticket.set(self.ticket.get() + 1);
        self.running.set(false);
        self.busy.take();
        self.again.set(false);
    }

    /// How many finds were asked, and how many of them held the operation bar.
    #[cfg(feature = "bench")]
    pub fn looks(&self) -> (u32, u32) {
        self.looks.get()
    }

    /// The groups listed, each as its photos' paths, once the newest find has landed.
    #[cfg(feature = "bench")]
    pub fn listed(&self) -> Option<Vec<Vec<String>>> {
        let landed = !self.running.get();
        let groups = self.groups.borrow();
        landed.then(|| {
            (groups.iter())
                .map(|g| g.items.iter().map(Item::rel).collect())
                .collect()
        })
    }

    /// Make the listed photo at `rel` the active one, as a click does.
    #[cfg(feature = "bench")]
    pub fn activate(self: &Rc<Self>, rel: &str) {
        let at = (self.groups.borrow().iter().enumerate())
            .find_map(|(at, g)| Some((at, g.items.iter().position(|i| i.rel() == rel)?)));
        if let Some(at) = at {
            self.set_active(at);
        }
    }

    /// Press `key` alone in the tab.
    #[cfg(feature = "bench")]
    pub fn press(self: &Rc<Self>, key: gdk::Key) -> bool {
        self.key(key, gdk::ModifierType::empty())
    }

    /// Press the Show More button of group `at`'s row, while the row is laid out.
    #[cfg(feature = "bench")]
    pub fn more(&self, at: usize) -> bool {
        let row = self.rows.borrow().get(&at).cloned();
        row.filter(|r| r.more.is_visible())
            .map(|r| r.more.emit_clicked())
            .is_some()
    }

    /// Scroll to the end of the groups, for a picture of the last row's Show More.
    #[cfg(feature = "bench")]
    pub fn scroll_to_end(&self) {
        let adjustment = self.scroller.vadjustment();
        adjustment.set_value(adjustment.upper() - adjustment.page_size());
    }

    /// How many tiles group `at`'s row shows, while it is laid out.
    #[cfg(feature = "bench")]
    pub fn shown(&self, at: usize) -> Option<usize> {
        let row = self.rows.borrow().get(&at).cloned()?;
        let shown = row.shown.borrow();
        Some(
            shown
                .iter()
                .filter(|t| t.root.parent().is_some_and(|c| c.is_visible()))
                .count(),
        )
    }
}
