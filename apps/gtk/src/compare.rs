//! Compare: two photos side by side, as Lightroom's Compare view has them, the select kept on the
//! left and a candidate on the right that steps through the rest of the selection, or of the
//! folder when one photo was selected, following the grid as it lists them again. Opened from the
//! duplicates or quality tab it steps through the active photo's group or the selected suspects
//! instead, follows the tab as it lists them again and goes back to it.
//!
//! Zoom and pan are linked between the sides until unlinked, so each side shows the same part of
//! its photo, as fractions of the photo's width and height, at the same zoom in file pixels. The
//! culling keys act on the active side, outlined in the accent colour, which a click, Shift+Left
//! or Shift+Right picks, and a right click picks it too and opens its photo's menu.

use crate::badges::Badges;
use crate::decodes::Decodes;
use crate::grid::Grid;
use crate::item::Item;
use crate::loupe::keeping;
use crate::tile::set_class;
use crate::viewer::Viewer;
use crate::views::Front;
use crate::window::Window;
use crate::{cull, fade, menu};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use violetear_core::Kind;

const SELECT: usize = 0;
const CANDIDATE: usize = 1;

/// One side: the photo over its caption, outlined while it is the active side.
struct Side {
    root: gtk::Box,
    viewer: Rc<Viewer>,
    badges: Badges,
    /// The photo shown and its handler that redraws the caption as the photo changes.
    followed: RefCell<Option<(Item, glib::SignalHandlerId)>>,
}

pub struct Compare {
    /// The tab's page, which holds the keyboard while compare is in front.
    pub page: gtk::Box,
    sides: [Side; 2],
    /// What is decoded, of the select, the candidate and the candidate's neighbours.
    decodes: Rc<Decodes>,
    link: gtk::ToggleButton,
    /// The photos the candidate steps through, the select among them.
    pool: RefCell<Vec<Item>>,
    /// The tab compare was opened from, which Escape goes back to: the duplicates or the quality
    /// tab, or the grid for the grid, the loupe and the rest.
    from: Cell<Front>,
    /// The grid's photos, heard while compare is open from the grid, and whether the pool is the
    /// grid's selection, which keeps only what the grid still lists, where it is the grid's
    /// photos.
    grid: RefCell<Option<(gio::ListStore, glib::SignalHandlerId)>>,
    selection: Cell<bool>,
    active: Cell<usize>,
    /// Set while one side follows the other, so the follower's moves are not followed back.
    syncing: Cell<bool>,
    window: Weak<Window>,
}

impl Compare {
    pub fn new(window: &Rc<Window>) -> Rc<Compare> {
        let decodes = Decodes::new(window);
        let sides = ["Select", "Candidate"].map(|role| Side::new(&decodes, role));
        let columns = gtk::Box::builder()
            .homogeneous(true)
            .spacing(6)
            .vexpand(true)
            .margin_start(6)
            .margin_end(6)
            .margin_top(6)
            .build();
        for side in &sides {
            columns.append(&side.root);
        }
        let link = gtk::ToggleButton::builder()
            .label("Link Zoom")
            .tooltip_text("Link Zoom (L)")
            .active(true)
            .build();
        let promote = gtk::Button::builder()
            .label("Make Select")
            .tooltip_text("Make Select (Up)")
            .build();
        let swap = gtk::Button::builder()
            .label("Swap")
            .tooltip_text("Swap (Down)")
            .build();
        let bar = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        // Flat, and never taking the keyboard, which stays with the photos.
        for button in [
            promote.upcast_ref::<gtk::Button>(),
            &swap,
            link.upcast_ref(),
        ] {
            button.add_css_class("flat");
            button.set_focus_on_click(false);
            bar.append(button);
        }
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .focusable(true)
            .build();
        page.append(&columns);
        page.append(&bar);
        let compare = Rc::new(Compare {
            page,
            sides,
            decodes,
            link,
            pool: RefCell::default(),
            from: Cell::new(Front::Grid),
            grid: RefCell::default(),
            selection: Cell::new(false),
            active: Cell::new(CANDIDATE),
            syncing: Cell::new(false),
            window: Rc::downgrade(window),
        });
        compare.connect(&promote, &swap);
        compare
    }

    fn connect(self: &Rc<Self>, promote: &gtk::Button, swap: &gtk::Button) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(compare) if compare.key(key, state) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.page.add_controller(keys);
        for (i, side) in self.sides.iter().enumerate() {
            // A click picks the side and gives compare the keyboard, and a right click opens its
            // photo's menu as well.
            let click = gtk::GestureClick::new();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |_, _, _, _| {
                if let Some(compare) = weak.upgrade() {
                    compare.set_active(i);
                    compare.page.grab_focus();
                }
            });
            side.root.add_controller(click);
            let weak = Rc::downgrade(self);
            menu::on_right_click(&side.root, move |root, at| {
                if let Some(compare) = weak.upgrade() {
                    compare.set_active(i);
                    compare.page.grab_focus();
                    menu::popup(root, &menu::photo_menu(), Some(at));
                }
            });
            let weak = Rc::downgrade(self);
            side.viewer.on_zoom(move |zoom, at| {
                if let Some(compare) = weak.upgrade() {
                    compare.zoom(i, zoom, at);
                }
            });
            let weak = Rc::downgrade(self);
            side.viewer.on_zoomed(move || {
                if let Some(window) = weak.upgrade().and_then(|c| c.window.upgrade()) {
                    window.sync_front();
                }
            });
            let weak = Rc::downgrade(self);
            side.viewer.on_panned(move || {
                if let Some(compare) = weak.upgrade() {
                    compare.follow(i);
                }
            });
            // Its photos show as their files are, edited or not, while a video lands as a thumbnail
            // of its frame, in no size that is known before.
            side.viewer
                .on_stand_in(|item| item.photo().kind != Kind::Video);
            let weak = Rc::downgrade(self);
            side.viewer.on_shown(move || {
                if let Some(compare) = weak.upgrade() {
                    compare.relink(i);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.decodes.on_landed(move |rel, whole| {
            if let Some(compare) = weak.upgrade() {
                for side in &compare.sides {
                    side.viewer.landed(rel, whole);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.decodes.on_changed(move |item| {
            if let Some(compare) = weak.upgrade() {
                compare.reload(item);
            }
        });
        // Linking again brings the other side to the active one.
        let weak = Rc::downgrade(self);
        self.link.connect_toggled(move |_| {
            if let Some(compare) = weak.upgrade() {
                compare.relink(1 - compare.active.get());
            }
        });
        let weak = Rc::downgrade(self);
        promote.connect_clicked(move |_| {
            if let Some(compare) = weak.upgrade() {
                compare.promote();
            }
        });
        let weak = Rc::downgrade(self);
        swap.connect_clicked(move |_| {
            if let Some(compare) = weak.upgrade() {
                compare.swap();
            }
        });
    }

    /// Compare `select` with `candidate`, the candidate stepping through `pool`, with the
    /// candidate the active side, opened from the tab `from`.
    pub fn open(self: &Rc<Self>, pool: Vec<Item>, select: &Item, candidate: &Item, from: Front) {
        self.unfollow_grid();
        self.pool.replace(pool);
        self.from.set(from);
        // Fitted, whatever the last comparison was zoomed to.
        for side in &self.sides {
            side.viewer.clear();
        }
        self.show(select, candidate);
        self.set_active(CANDIDATE);
    }

    fn item(&self, side: usize) -> Option<Item> {
        self.sides[side].viewer.item()
    }

    /// The select and the candidate.
    pub fn shown(&self) -> Vec<Item> {
        [SELECT, CANDIDATE]
            .into_iter()
            .filter_map(|side| self.item(side))
            .collect()
    }

    /// The photo the culling keys act on, the active side's.
    pub fn active_item(&self) -> Option<Item> {
        self.item(self.active.get())
    }

    /// Where the menu Menu or Shift+F10 asks for opens: on the active side.
    pub fn menu_anchor(&self) -> menu::Anchor {
        (self.sides[self.active.get()].root.clone().upcast(), None)
    }

    /// Put `select` and `candidate` up, each fitted, or at the zoom and the centre the sides were
    /// at while they are linked, and decode the candidate's neighbours ahead.
    fn show(self: &Rc<Self>, select: &Item, candidate: &Item) {
        let linked = self.link.is_active();
        let view = self.sides[self.active.get()].viewer.view();
        self.quietly(|| {
            for (i, item) in [select, candidate].into_iter().enumerate() {
                if self.item(i).as_ref() != Some(item) {
                    self.sides[i].show(item, self, i);
                }
            }
            for side in self.sides.iter().filter(|_| linked) {
                side.viewer.set_view(view);
            }
        });
        self.ahead();
        if let Some(window) = self.window.upgrade() {
            window.sync_info();
            // The library's news left out a photo of the pool that no side showed.
            window.refresh_unlisted();
        }
    }

    /// What it holds of its photos, for the gone drill.
    #[cfg(feature = "bench")]
    pub fn decodes(&self) -> &Decodes {
        &self.decodes
    }

    /// Decode `item`, whose file changed on disk, again, and show it at the zoom it has where a
    /// side shows it.
    fn reload(&self, item: &Item) {
        self.decodes.forget(&item.rel());
        self.quietly(|| {
            for side in &self.sides {
                if side.viewer.item().as_ref() == Some(item) {
                    side.viewer.show_at(item, side.viewer.view());
                }
            }
        });
        self.ahead();
    }

    /// Decode the photos either side of the candidate ahead, and let go of the rest.
    fn ahead(&self) {
        let (Some(select), Some(candidate)) = (self.item(SELECT), self.item(CANDIDATE)) else {
            return;
        };
        let near: Vec<Item> = {
            let pool = self.pool.borrow();
            [true, false]
                .into_iter()
                .filter_map(|forward| beside(&pool, &candidate, &select, forward))
                .collect()
        };
        let mut keep: HashSet<String> = near.iter().map(Item::rel).collect();
        keep.extend([select.rel(), candidate.rel()]);
        self.decodes.keep_only(&keep);
        for item in &near {
            self.decodes
                .decode(item, self.sides[CANDIDATE].viewer.edge());
        }
    }

    /// Step the candidate to the next photo of the pool, or the one before it, passing over the
    /// select and staying at the pool's ends.
    fn step(self: &Rc<Self>, forward: bool) {
        let (Some(select), Some(candidate)) = (self.item(SELECT), self.item(CANDIDATE)) else {
            return;
        };
        let next = beside(&self.pool.borrow(), &candidate, &select, forward);
        if let (Some(next), Some(window)) = (next, self.window.upgrade()) {
            fade::hide(&window);
            self.show(&select, &next);
        }
    }

    /// Make the candidate the select and the photo after it the candidate, or the one before it at
    /// the pool's end, as Lightroom's Up arrow does.
    fn promote(self: &Rc<Self>) {
        let Some(candidate) = self.item(CANDIDATE) else {
            return;
        };
        let next = {
            let pool = self.pool.borrow();
            beside(&pool, &candidate, &candidate, true)
                .or_else(|| beside(&pool, &candidate, &candidate, false))
        };
        if let Some(next) = next {
            self.show(&candidate, &next);
        }
    }

    /// Swap the select and the candidate, as Lightroom's Down arrow does.
    fn swap(self: &Rc<Self>) {
        if let (Some(select), Some(candidate)) = (self.item(SELECT), self.item(CANDIDATE)) {
            self.show(&candidate, &select);
        }
    }

    /// Make `side` the one the culling keys act on and the Info pane shows.
    fn set_active(&self, side: usize) {
        self.active.set(side);
        for (i, s) in self.sides.iter().enumerate() {
            set_class(&s.root, "violetear-active", i == side);
        }
        if let Some(window) = self.window.upgrade() {
            window.sync_info();
        }
    }

    /// What a key does in compare: Left and Right step the candidate, Shift+Left and Shift+Right
    /// make the left or the right side the active one, Up makes the candidate the select, Down
    /// swaps the two, `L` links and unlinks the zoom, Escape goes back to the tab compare was
    /// opened from, `+`, `-`, `Ctrl+0` and `Ctrl+1` zoom, and the culling keys cull the active
    /// side's photo, stepping the candidate on after a cull of it with Auto Advance. Tab moves the
    /// keyboard on as everywhere.
    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let active = self.active.get();
        match key {
            Key::Left | Key::KP_Left if shift => self.set_active(SELECT),
            Key::Right | Key::KP_Right if shift => self.set_active(CANDIDATE),
            Key::Left | Key::KP_Left => self.step(false),
            Key::Right | Key::KP_Right => self.step(true),
            Key::Up | Key::KP_Up => self.promote(),
            Key::Down | Key::KP_Down => self.swap(),
            Key::Escape => self.back(&window, self.from.get(), self.item(SELECT).as_ref()),
            Key::plus | Key::equal | Key::KP_Add => self.step_zoom(false),
            Key::minus | Key::KP_Subtract => self.step_zoom(true),
            Key::_0 | Key::KP_0 if ctrl => self.zoom(active, None, None),
            Key::_1 | Key::KP_1 if ctrl => self.zoom(active, Some(1.0), None),
            Key::l | Key::L if cull::alone(state) => self.link.set_active(!self.link.is_active()),
            _ => {
                let items: Vec<Item> = self.item(active).into_iter().collect();
                if !cull::key(&window, &items, key, state) {
                    return false;
                }
                if active == CANDIDATE && window.shell.config.borrow().auto_advance {
                    self.step(true);
                }
            }
        }
        true
    }

    fn step_zoom(&self, out: bool) {
        let active = self.active.get();
        if let Some(zoom) = self.sides[active].viewer.stepped(out) {
            self.zoom(active, Some(zoom), None);
        }
    }

    /// The zoom of the active side's photo, `None` within while fitted, and `None` while no
    /// photo is shown there.
    pub fn active_zoom(&self) -> Option<Option<f64>> {
        self.sides[self.active.get()].viewer.zoom()
    }

    /// Draw the active side's photo at `zoom`, or fitted with `None`, as `Ctrl+1` and `Ctrl+0`
    /// do.
    pub fn set_zoom(&self, zoom: Option<f64>) {
        self.zoom(self.active.get(), zoom, None);
    }

    /// Draw `side`'s photo at `zoom`, or fitted with `None`, keeping what is under `at` where it
    /// is, and the other side's at the same zoom and centre while they are linked. Each side holds
    /// the zoom asked for to its own floor, so a zoom out fits a photo that fits only below a tenth
    /// beside one held at a tenth.
    fn zoom(&self, side: usize, zoom: Option<f64>, at: Option<(f64, f64)>) {
        self.quietly(|| {
            let this = &self.sides[side].viewer;
            this.set_zoom(zoom, at);
            if self.link.is_active() {
                self.sides[1 - side].viewer.set_view((zoom, this.centre()));
            }
        });
    }

    /// Bring the other side to the centre `side` has panned to, while they are linked.
    fn follow(&self, side: usize) {
        if self.syncing.get() || !self.link.is_active() {
            return;
        }
        self.quietly(|| {
            let centre = self.sides[side].viewer.centre();
            self.sides[1 - side].viewer.set_centre(centre);
        });
    }

    /// Bring `side` to the other side's zoom and centre, while they are linked.
    fn relink(&self, side: usize) {
        if self.syncing.get() || !self.link.is_active() {
            return;
        }
        self.quietly(|| {
            let view = self.sides[1 - side].viewer.view();
            self.sides[side].viewer.set_view(view);
        });
    }

    /// Run `change` with the sides' own moves not followed.
    fn quietly(&self, change: impl FnOnce()) {
        let was = self.syncing.replace(true);
        change();
        self.syncing.set(was);
    }

    /// Keep what is decoded for the photos `moves` renames, each `(from, to)`, under their new
    /// names.
    pub fn renamed(&self, moves: &[(String, String)]) {
        self.decodes.renamed(moves);
    }

    /// Go back to the tab `from`, which compare was opened from, with `select` its active or
    /// selected photo, or to the grid where that tab is closed.
    fn back(&self, window: &Rc<Window>, from: Front, select: Option<&Item>) {
        let open = |page: &gtk::Widget| page.parent().is_some();
        let groups = window.groups.borrow().clone();
        let quality = window.quality.borrow().clone();
        let groups = groups.filter(|g| from == Front::Groups && open(g.page.upcast_ref()));
        let quality = quality.filter(|q| from == Front::Quality && open(q.page.upcast_ref()));
        if let Some(groups) = groups {
            window.bring_child(&groups.page);
            groups.back(select);
        } else if let Some(quality) = quality {
            window.bring_child(&quality.page);
            quality.focus();
        } else {
            window.grid_with(select);
        }
    }

    /// The select and the candidate, while compare is open from the tab `from`, which then has it
    /// [`step_through`](Self::step_through) its photos as it lists them again.
    pub fn opened_from(&self, from: Front) -> Option<[Item; 2]> {
        let open = self.from.get() == from && self.page.parent().is_some();
        open.then_some([self.item(SELECT)?, self.item(CANDIDATE)?])
    }

    /// The tab compare was opened from.
    pub fn from(&self) -> Front {
        self.from.get()
    }

    /// The photos the candidate steps through.
    pub fn pool(&self) -> Vec<Item> {
        self.pool.borrow().clone()
    }

    /// Whether the candidate steps through the photo at `rel`, or a side shows it.
    pub fn holds(&self, rel: &str) -> bool {
        self.pool.borrow().iter().any(|i| i.photo().rel == rel)
    }

    /// Drop the photos at `rels`, which are gone, from the pool, as [`step_on`](Self::step_on) does.
    pub fn gone(self: &Rc<Self>, rels: &HashSet<String>) {
        let pool: Vec<Item> = (self.pool.borrow().iter())
            .filter(|i| !rels.contains(&i.rel()))
            .cloned()
            .collect();
        self.step_on(pool);
    }

    /// Step through `pool` from now on, as the view compare was opened from lists it, and with it a
    /// photo that is leaving and the one compared with that, until it is known to be gone.
    pub fn step_through(self: &Rc<Self>, pool: Vec<Item>) {
        let shown = self.shown();
        let leaving = |i: &Item| self.window.upgrade().is_some_and(|w| w.is_leaving(i));
        let held = shown.iter().any(leaving);
        let stays = |i: &Item| leaving(i) || held && shown.contains(i);
        let pool = keeping(&self.pool.borrow(), pool, stays);
        self.step_on(pool);
    }

    /// Step through `pool`, a candidate no longer in it stepped on as Right steps it and a select no
    /// longer in it followed by the candidate as Up does, and close the tab once no second photo is
    /// left, going back to the one compare was opened from where compare is in front.
    fn step_on(self: &Rc<Self>, pool: Vec<Item>) {
        let (Some(select), Some(candidate)) = (self.item(SELECT), self.item(CANDIDATE)) else {
            return;
        };
        if *self.pool.borrow() == pool {
            return;
        }
        let old = self.pool.take();
        // The photo of the pool nearest after `from`, else before it, but `skip`.
        let near = |from: &Item, skip: &Item| {
            let at = old.iter().position(|i| i == from)?;
            (old[at + 1..].iter().chain(old[..at].iter().rev()))
                .find(|i| *i != skip && pool.contains(i))
                .cloned()
        };
        let sides = match (pool.contains(&select), pool.contains(&candidate)) {
            (true, true) => Some((select, candidate)),
            (true, false) => near(&candidate, &select).map(|next| (select, next)),
            (false, true) => near(&candidate, &candidate).map(|next| (candidate, next)),
            (false, false) => None,
        };
        self.pool.replace(pool);
        match (sides, self.window.upgrade()) {
            (Some((select, candidate)), _) => self.show(&select, &candidate),
            (None, Some(window)) => {
                // Read first, as closing the tab clears it.
                let (from, front) = (self.from.get(), window.front() == Front::Compare);
                if self.page.parent().is_some() {
                    window.close_tab(&self.page);
                }
                if front {
                    self.back(&window, from, None);
                }
            }
            (None, None) => {}
        }
    }

    /// Step through the photos of `grid` as it lists them again, or with `selection` through
    /// those of the pool it still lists.
    fn follow_grid(self: &Rc<Self>, grid: &Grid, selection: bool) {
        self.selection.set(selection);
        let (weak, due) = (Rc::downgrade(self), Rc::new(Cell::new(false)));
        let id = grid.store.connect_items_changed(move |_, _, _, _| {
            // Once the answer's changes are all in, as it lands in several.
            if due.replace(true) {
                return;
            }
            let (weak, due) = (weak.clone(), due.clone());
            glib::idle_add_local_once(move || {
                due.set(false);
                if let Some(compare) = weak.upgrade() {
                    compare.grid_changed();
                }
            });
        });
        self.grid.replace(Some((grid.store.clone(), id)));
    }

    fn unfollow_grid(&self) {
        if let Some((store, id)) = self.grid.take() {
            store.disconnect(id);
        }
    }

    /// Step through the grid's photos as it lists them now, unless they hold neither side, as
    /// after a side's Open showed another folder, which leaves compare as it is.
    fn grid_changed(self: &Rc<Self>) {
        let grid = self.window.upgrade().and_then(|w| w.grid());
        let Some(grid) = grid.filter(|_| self.page.parent().is_some()) else {
            return;
        };
        let listed: Vec<Item> = grid.items().collect();
        let pool = match self.selection.get() {
            true => {
                let listed: HashSet<&Item> = listed.iter().collect();
                (self.pool().into_iter())
                    .filter(|i| listed.contains(i))
                    .collect()
            }
            false => listed,
        };
        if self.shown().iter().any(|i| pool.contains(i)) {
            self.step_through(pool);
        }
    }

    /// Let go of the photos and what is decoded of them, as the tab closes.
    pub fn clear(&self) {
        self.unfollow_grid();
        self.decodes.clear();
        for side in &self.sides {
            side.viewer.clear();
            if let Some((item, handler)) = side.followed.take() {
                item.disconnect(handler);
            }
        }
        self.pool.take();
        self.from.set(Front::Grid);
    }

    /// Press `key` with `state` in compare, as `VIOLETEAR_BENCH_COMPARE` does.
    #[cfg(feature = "bench")]
    pub fn press(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        self.key(key, state)
    }

    /// The zoom each side's photo is drawn at and its centre, select first.
    #[cfg(feature = "bench")]
    pub fn sides(&self) -> [(Option<f64>, crate::viewer::Centre); 2] {
        [SELECT, CANDIDATE].map(|i| {
            let viewer = &self.sides[i].viewer;
            (viewer.zoom_now(), viewer.centre())
        })
    }

    /// The views of the select and the candidate, for `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn viewers(&self) -> [&Viewer; 2] {
        [SELECT, CANDIDATE].map(|i| &*self.sides[i].viewer)
    }

    /// The size of a side's view, which both share.
    #[cfg(feature = "bench")]
    pub fn room(&self) -> (f64, f64) {
        self.sides[SELECT].viewer.room()
    }

    /// The paths of the photos the candidate steps through.
    #[cfg(feature = "bench")]
    pub fn pool_rels(&self) -> Vec<String> {
        self.pool.borrow().iter().map(Item::rel).collect()
    }

    /// The select's side and its photo, which `VIOLETEAR_BENCH_MENU` right-clicks.
    #[cfg(feature = "bench")]
    pub fn select_side(&self) -> (gtk::Box, Option<Item>) {
        (self.sides[SELECT].root.clone(), self.item(SELECT))
    }

    /// Move side `i`'s photo by `dx`, `dy`, the select's being 0, as a drag would.
    #[cfg(feature = "bench")]
    pub fn pan(&self, i: usize, dx: f64, dy: f64) {
        self.sides[i].viewer.pan(dx, dy);
    }
}

impl Side {
    fn new(decodes: &Rc<Decodes>, role: &str) -> Side {
        let viewer = Viewer::new(decodes);
        viewer.page.set_vexpand(true);
        let badges = Badges::new(true);
        let role = gtk::Label::builder()
            .label(role)
            .css_classes(["caption-heading", "dimmed"])
            .build();
        badges.strip.prepend(&role);
        badges.strip.set_margin_start(6);
        badges.strip.set_margin_end(6);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["violetear-side"])
            .build();
        root.append(&viewer.page);
        root.append(&badges.strip);
        Side {
            root,
            viewer,
            badges,
            followed: RefCell::default(),
        }
    }

    /// Show `item` with its caption, redrawn as it changes, as side `i` of `compare`.
    fn show(&self, item: &Item, compare: &Rc<Compare>, i: usize) {
        self.viewer.show(item);
        self.badges.show(&item.photo());
        if let Some((old, handler)) = self.followed.take() {
            old.disconnect(handler);
        }
        let weak = Rc::downgrade(compare);
        let handler = item.connect_revision_notify(move |item| {
            if let Some(compare) = weak.upgrade() {
                compare.sides[i].badges.show(&item.photo());
            }
        });
        self.followed.replace(Some((item.clone(), handler)));
    }
}

/// The photo of `pool` after `from`, or before it without `forward`, passing over `skip`.
fn beside<T: PartialEq + Clone>(pool: &[T], from: &T, skip: &T, forward: bool) -> Option<T> {
    let at = pool.iter().position(|i| i == from)?;
    match forward {
        true => pool[at + 1..].iter().find(|i| *i != skip),
        false => pool[..at].iter().rev().find(|i| *i != skip),
    }
    .cloned()
}

/// Compare the current photo, the select, with the rest of the duplicates or similar group it
/// lies in where that tab is in front, with the rest of the selected suspects where the quality
/// tab is, and else with the rest of the grid's selection where it holds two or more photos, the
/// select among them, or with the one after it in the grid, or before it at the grid's end.
pub fn open(window: &Rc<Window>) {
    let (Some(grid), Some(compare)) = (window.grid(), window.compare.borrow().clone()) else {
        return;
    };
    let Some(select) = window.current().into_iter().next() else {
        return;
    };
    let from = window.front();
    let groups = window
        .groups
        .borrow()
        .clone()
        .filter(|_| from == Front::Groups);
    let quality = window
        .quality
        .borrow()
        .clone()
        .filter(|_| from == Front::Quality);
    let (pool, from, selection) = match (groups, quality) {
        (Some(groups), _) => (groups.group_of(&select), Front::Groups, false),
        (_, Some(quality)) => (quality.pool(), Front::Quality, false),
        _ => {
            let selected = grid.selected();
            let selection = selected.len() > 1 && selected.contains(&select);
            let pool = match selection {
                true => selected,
                false => grid.items().collect(),
            };
            (pool, Front::Grid, selection)
        }
    };
    let candidate =
        beside(&pool, &select, &select, true).or_else(|| beside(&pool, &select, &select, false));
    let Some(candidate) = candidate else {
        return window.toast("Compare needs a second photo");
    };
    window.note_opened(&select.rel());
    compare.open(pool, &select, &candidate, from);
    if from == Front::Grid {
        compare.follow_grid(&grid, selection);
    }
    window.bring_up(&compare.page, "view-dual-symbolic", "Compare");
}

/// How many photos compare steps through from the view in front, which `win.compare` needs two
/// of: the active photo's group in the duplicates, the suspects compare takes in the quality tab
/// and the grid's photos elsewhere, as [`open`] picks them.
pub fn pool_len(window: &Window) -> usize {
    match window.front() {
        Front::Groups => {
            let (groups, active) = (window.groups.borrow().clone(), window.current());
            (groups.zip(active.first())).map_or(0, |(g, item)| g.group_of(item).len())
        }
        Front::Quality => (window.quality.borrow().as_ref()).map_or(0, |q| q.pool().len()),
        _ => window.grid().map_or(0, |g| g.store.n_items() as usize),
    }
}

/// The outline of the active side, drawn inside it, so picking a side moves nothing.
pub fn css() -> &'static str {
    ".violetear-side { padding: 4px; border-radius: 10px; \
       outline: 2px solid transparent; outline-offset: -2px; } \
     .violetear-side.violetear-active { outline-color: var(--accent-color); }"
}

#[cfg(test)]
mod tests {
    use super::beside;

    #[test]
    fn the_candidate_steps_over_the_select_and_stops_at_the_ends() {
        let pool = ["a", "b", "c", "d"];
        assert_eq!(beside(&pool, &"b", &"a", true), Some("c"));
        assert_eq!(
            beside(&pool, &"b", &"a", false),
            None,
            "only the select before"
        );
        assert_eq!(beside(&pool, &"b", &"c", true), Some("d"));
        assert_eq!(beside(&pool, &"d", &"a", true), None);
        assert_eq!(beside(&pool, &"x", &"a", true), None, "not in the pool");
    }
}
