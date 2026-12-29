//! Survey: the selected photos side by side, each as large as the view lets them all be, as
//! Lightroom's Survey view lays them out, each over its name and badges.
//!
//! The arrows and a click move the active photo, outlined in the accent colour, which the culling
//! keys act on and the Info pane shows. `/` or a photo's close button drops it from the survey and
//! from the selection, Enter or a double-click opens it in the loupe, and a reject is dimmed. A
//! photo whose decode takes a moment shows a spinner in its place (`loading.rs`).
//!
//! Survey follows the grid's selection while it is in front and as it comes to the front, and
//! decodes only the photos it shows, each at the size its tile draws it.

use crate::badges::Badges;
use crate::decodes::{self, Decodes, Shown};
use crate::item::Item;
use crate::loading::{self, Wait};
use crate::loupe::keeping;
use crate::tile::set_class;
use crate::views::Front;
use crate::window::Window;
use crate::{cull, menu};
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use violetear_core::Flag;

/// The room between two tiles, in logical pixels.
const GAP: i32 = 12;
/// About what a tile's caption and padding take of its height, which its photo cannot use.
const CAPTION: f64 = 40.0;
/// The shape assumed of a photo whose file gives no size, width over height.
const ASPECT: f64 = 1.5;
/// What a tile's padding takes of its width, either side together.
const PADDING: i32 = 12;
/// The step a tile's decode grows by, in the display's pixels, so a tile that grows decodes its
/// photo again only past each step, as each decode reads the whole file.
const STEP: u32 = 256;

/// One photo of the survey: the photo with its close button over its caption, outlined while it
/// is the active one.
struct Tile {
    item: Item,
    root: gtk::Box,
    /// The photo and its caption, dimmed while the photo is rejected.
    content: gtk::Box,
    /// The photo with its close button, as large as the photo is drawn once it is decoded, which
    /// the outline goes around, and the place it will take until then.
    fitted: gtk::AspectFrame,
    picture: gtk::Picture,
    /// Over a photo that cannot be shown, with why as its tooltip.
    broken: gtk::Image,
    /// In the photo's place once its decode has taken a moment.
    spinner: adw::Spinner,
    badges: Badges,
    /// Redraws the caption as the photo changes.
    handler: glib::SignalHandlerId,
}

pub struct Survey {
    /// The tab's page, which holds the keyboard while survey is in front.
    pub page: Tiles,
    tiles: RefCell<Vec<Tile>>,
    decodes: Rc<Decodes>,
    /// The tiles' decodes on their way.
    wait: Wait,
    active: Cell<usize>,
    /// The grid's selection, heard while survey is open, with the handler.
    followed: RefCell<Option<(gtk::SelectionModel, glib::SignalHandlerId)>>,
    /// The grid's selection as survey last took it, so only a change of it is followed and a
    /// survey of compare's photos stays until the selection changes.
    seen: RefCell<Vec<Item>>,
    window: Weak<Window>,
}

impl Survey {
    pub fn new(window: &Rc<Window>) -> Rc<Survey> {
        let page: Tiles = glib::Object::new();
        page.set_focusable(true);
        let survey = Rc::new(Survey {
            page,
            tiles: RefCell::default(),
            decodes: Decodes::new(window),
            wait: Wait::default(),
            active: Cell::new(0),
            followed: RefCell::default(),
            seen: RefCell::default(),
            window: Rc::downgrade(window),
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(&survey);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(survey) if survey.key(key, state) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        survey.page.add_controller(keys);
        let click = gtk::GestureClick::new();
        click.connect_pressed(|gesture, _, _, _| {
            if let Some(page) = gesture.widget() {
                page.grab_focus();
            }
        });
        survey.page.add_controller(click);
        // Each tile's photo decoded at its size once the tiles are laid out, and again as they
        // grow, from an idle, as nothing may change while GTK allocates.
        let weak = Rc::downgrade(&survey);
        survey.page.imp().on_laid.replace(Some(Box::new(move || {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(survey) = weak.upgrade() {
                    survey.decode_tiles();
                }
            });
        })));
        let weak = Rc::downgrade(&survey);
        survey.decodes.on_landed(move |rel, _| {
            if let Some(survey) = weak.upgrade() {
                for tile in survey.tiles.borrow().iter().filter(|t| t.item.rel() == rel) {
                    survey.redraw(tile);
                }
            }
        });
        // A photo whose file changed on disk is decoded again.
        let weak = Rc::downgrade(&survey);
        survey.decodes.on_changed(move |item| {
            if let Some(survey) = weak.upgrade() {
                survey.decodes.forget(&item.rel());
                for tile in survey.tiles.borrow().iter().filter(|t| t.item == *item) {
                    survey.redraw(tile);
                }
                survey.start_wait();
                survey.decode_tiles();
            }
        });
        survey
    }

    /// Survey `items`, the first of them active.
    pub fn open(self: &Rc<Self>, items: Vec<Item>) {
        self.drop_tiles();
        self.lay(&items);
        self.set_active(0);
        let selected = self.window.upgrade().and_then(|w| w.grid());
        self.seen
            .replace(selected.map(|g| g.selected()).unwrap_or_default());
        self.follow_grid();
    }

    /// Show a tile for each of `items` in their order, keeping the tiles there are for them with
    /// what is decoded of them, and let go of the rest and their decodes.
    fn lay(self: &Rc<Self>, items: &[Item]) {
        let mut old = self.tiles.take();
        let tiles: Vec<Tile> = (items.iter())
            .map(|item| {
                let tile = match old.iter().position(|t| t.item == *item) {
                    Some(at) => old.remove(at),
                    None => {
                        let tile = self.tile(item);
                        self.redraw(&tile);
                        tile
                    }
                };
                // Put back in the order of `items`.
                tile.root.unparent();
                tile.root.set_parent(&self.page);
                tile
            })
            .collect();
        for tile in old {
            tile.item.disconnect(tile.handler);
            tile.root.unparent();
        }
        self.tiles.replace(tiles);
        self.decodes
            .keep_only(&items.iter().map(Item::rel).collect::<HashSet<_>>());
        self.start_wait();
        self.reshape();
    }

    /// What it holds of its photos, for the gone drill.
    #[cfg(feature = "bench")]
    pub fn decodes(&self) -> &Decodes {
        &self.decodes
    }

    /// Put a spinner on each tile whose photo is not decoded once that has taken a moment.
    fn start_wait(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.wait.start(move || {
            let Some(survey) = weak.upgrade() else {
                return;
            };
            for tile in survey.tiles.borrow().iter() {
                if survey.decodes.get(&tile.item.rel()).is_none() {
                    tile.spinner.set_visible(true);
                }
            }
        });
    }

    /// Hear the grid's selection, so survey shows it as it changes while survey is in front, as it
    /// does once survey comes to the front (`Window::front_changed`).
    fn follow_grid(self: &Rc<Self>) {
        self.unfollow();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let weak = Rc::downgrade(self);
        if let Some(selection) = window.grid().and_then(|g| g.view.model()) {
            let handler = selection.connect_selection_changed(move |_, _, _| {
                if let Some(survey) = weak.upgrade() {
                    survey.follow();
                }
            });
            self.followed.replace(Some((selection, handler)));
        }
    }

    fn unfollow(&self) {
        if let Some((selection, handler)) = self.followed.take() {
            selection.disconnect(handler);
        }
    }

    /// Show the grid's selection as it is now while survey is in front, where it changed since
    /// survey last took it, the active photo staying where it is still selected and one that is
    /// leaving as well. An empty selection leaves survey as it is.
    pub fn follow(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(grid) = window.grid().filter(|_| window.front() == Front::Survey) else {
            return;
        };
        let selected = grid.selected();
        if selected.is_empty() || *self.seen.borrow() == selected {
            return;
        }
        self.seen.replace(selected.clone());
        let active = self.active_item();
        let shown = keeping(&self.items(), selected, |item| window.is_leaving(item));
        self.lay(&shown);
        let at = active.and_then(|item| self.at(&item));
        self.set_active(at.unwrap_or(self.active.get().min(shown.len() - 1)));
    }

    /// A tile for `item`, with its handlers.
    fn tile(self: &Rc<Self>, item: &Item) -> Tile {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Drop From Survey (/)")
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(6)
            .margin_end(6)
            .focusable(false)
            .css_classes(["osd", "circular"])
            .build();
        let broken = gtk::Image::builder()
            .icon_name("image-missing-symbolic")
            .pixel_size(48)
            .visible(false)
            .css_classes(["dimmed"])
            .build();
        let spinner = loading::spinner();
        spinner.set_visible(false);
        let photo = gtk::Overlay::builder().child(&picture).build();
        photo.add_overlay(&close);
        let fitted = gtk::AspectFrame::builder()
            .obey_child(false)
            .child(&photo)
            .css_classes(["violetear-photo"])
            .build();
        let frame = gtk::Overlay::builder()
            .child(&fitted)
            .hexpand(true)
            .vexpand(true)
            .build();
        frame.add_overlay(&broken);
        frame.add_overlay(&spinner);
        let badges = Badges::new(true);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        content.append(&frame);
        content.append(&badges.strip);
        let root = gtk::Box::builder().css_classes(["violetear-tile"]).build();
        root.append(&content);

        let click = gtk::GestureClick::new();
        let (weak, it) = (Rc::downgrade(self), item.clone());
        click.connect_pressed(move |_, presses, _, _| {
            if let Some(survey) = weak.upgrade() {
                survey.pressed(&it, presses);
            }
        });
        root.add_controller(click);
        // A right click makes the tile the active one and opens its photo's menu.
        let (weak, it) = (Rc::downgrade(self), item.clone());
        menu::on_right_click(&root, move |root, at| {
            if let Some(survey) = weak.upgrade()
                && let Some(i) = survey.at(&it)
            {
                survey.set_active(i);
                menu::popup(root, &menu::photo_menu(), Some(at));
            }
        });
        let (weak, it) = (Rc::downgrade(self), item.clone());
        close.connect_clicked(move |_| {
            if let Some(survey) = weak.upgrade()
                && let Some(at) = survey.at(&it)
            {
                survey.drop_at(at);
            }
        });
        let weak = Rc::downgrade(self);
        let handler = item.connect_revision_notify(move |item| {
            if let Some(survey) = weak.upgrade() {
                for tile in survey.tiles.borrow().iter().filter(|t| t.item == *item) {
                    survey.redraw(tile);
                }
            }
        });
        Tile {
            item: item.clone(),
            root,
            content,
            fitted,
            picture,
            broken,
            spinner,
            badges,
            handler,
        }
    }

    /// Show the tile's photo once it is decoded, or the broken-image sign where it cannot be, its
    /// caption, and its dimming as a reject. The photo's frame takes the photo's size once it is
    /// decoded, centred, as a photo is never drawn larger than it is laid out ([`decodes::laid`]), and
    /// the room the photo will take until then, by the shape its file gives.
    fn redraw(&self, tile: &Tile) {
        let photo = tile.item.photo();
        tile.badges.show(&photo);
        set_class(
            &tile.content,
            "violetear-rejected",
            photo.meta.flag == Flag::Reject,
        );
        let (picture, why) = match self.decodes.get(&photo.rel) {
            Some(Shown::Photo { texture, .. }) => (Some(decodes::laid(&tile.item, &texture)), None),
            Some(Shown::Failed(why)) => (None, Some(why)),
            None => (None, None),
        };
        if picture.is_some() || why.is_some() {
            tile.spinner.set_visible(false);
        }
        let ratio = match &picture {
            Some(picture) => picture.intrinsic_aspect_ratio(),
            None => {
                decodes::upright(&photo.exif).map_or(ASPECT, |(w, h)| f64::from(w) / f64::from(h))
            }
        };
        tile.fitted.set_ratio(ratio as f32);
        let align = match picture {
            Some(_) => gtk::Align::Center,
            None => gtk::Align::Fill,
        };
        tile.fitted.set_halign(align);
        tile.fitted.set_valign(align);
        tile.picture.set_paintable(picture.as_ref());
        tile.broken.set_visible(why.is_some());
        tile.broken.set_tooltip_text(why.as_deref());
    }

    /// Decode each tile's photo at the size its tile draws it, unless it is held that large.
    fn decode_tiles(self: &Rc<Self>) {
        let (_, _, w, h) = self.page.imp().laid.get();
        let scale = self.page.scale_factor();
        for tile in self.tiles.borrow().iter() {
            let photo = tile.item.photo();
            let aspect = decodes::upright(&photo.exif).map(|(w, h)| f64::from(w) / f64::from(h));
            let edge = tile_edge((w, h), aspect.unwrap_or(ASPECT), scale);
            self.decodes.decode(&tile.item, edge);
        }
    }

    /// Lay the tiles out for the shape of the photos they hold.
    fn reshape(&self) {
        let tiles = self.tiles.borrow();
        let aspects: Vec<f64> = tiles
            .iter()
            .filter_map(|t| decodes::upright(&t.item.photo().exif))
            .map(|(w, h)| f64::from(w) / f64::from(h))
            .collect();
        let aspect = match aspects.is_empty() {
            true => ASPECT,
            false => aspects.iter().sum::<f64>() / aspects.len() as f64,
        };
        self.page.imp().aspect.set(aspect);
        self.page.queue_allocate();
    }

    /// The photos the tiles show.
    pub fn items(&self) -> Vec<Item> {
        self.tiles.borrow().iter().map(|t| t.item.clone()).collect()
    }

    /// Whether a tile shows the photo at `rel`.
    pub fn holds(&self, rel: &str) -> bool {
        self.tiles
            .borrow()
            .iter()
            .any(|t| t.item.photo().rel == rel)
    }

    fn at(&self, item: &Item) -> Option<usize> {
        self.tiles.borrow().iter().position(|t| t.item == *item)
    }

    /// The photo the culling keys act on, the active tile's.
    pub fn active_item(&self) -> Option<Item> {
        let tiles = self.tiles.borrow();
        tiles.get(self.active.get()).map(|t| t.item.clone())
    }

    /// Where the menu Menu or Shift+F10 asks for opens: on the active tile.
    pub fn menu_anchor(&self) -> Option<menu::Anchor> {
        let tiles = self.tiles.borrow();
        let tile = tiles.get(self.active.get())?;
        Some((tile.root.clone().upcast(), None))
    }

    /// Make tile `at` the one the culling keys act on and the Info pane shows.
    fn set_active(&self, at: usize) {
        self.active.set(at);
        for (i, tile) in self.tiles.borrow().iter().enumerate() {
            set_class(&tile.root, "violetear-active", i == at);
        }
        if let Some(window) = self.window.upgrade() {
            window.sync_info();
        }
    }

    /// A click on `item`'s tile makes it the active one, and a double-click opens it in the
    /// loupe.
    fn pressed(&self, item: &Item, presses: i32) {
        let Some(at) = self.at(item) else {
            return;
        };
        self.set_active(at);
        self.page.grab_focus();
        if presses == 2 {
            self.open_loupe(at);
        }
    }

    /// Open tile `at`'s photo in the loupe, while the grid still lists it.
    fn open_loupe(&self, at: usize) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let item = self.tiles.borrow().get(at).map(|t| t.item.clone());
        let position = item.and_then(|item| window.grid()?.store.find(&item));
        if let Some(position) = position {
            window.open_loupe(position);
        }
    }

    /// Drop tile `at` from the survey and its photo from the grid's selection, and close the tab
    /// once none is left, the grid taking its place where it is in front.
    fn drop_at(&self, at: usize) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let tile = self.tiles.borrow_mut().remove(at);
        tile.item.disconnect(tile.handler);
        tile.root.unparent();
        let rels = self.tiles.borrow().iter().map(|t| t.item.rel()).collect();
        self.decodes.keep_only(&rels);
        let left = self.tiles.borrow().len();
        if left == 0 {
            let front = window.front() == Front::Survey;
            if self.page.parent().is_some() {
                window.close_tab(&self.page);
            }
            if front {
                window.grid_with(None);
            }
        } else {
            self.reshape();
            self.set_active(at.min(left - 1));
        }
        // After the active tile has moved on, as the grid's news of it asks for the current photo,
        // and as followed already, so the rest of the survey stays.
        self.seen.borrow_mut().retain(|item| *item != tile.item);
        if let Some(grid) = window.grid() {
            grid.deselect(&tile.item);
        }
    }

    /// What a key does in survey: the arrows move the active tile, Enter opens it in the loupe,
    /// `/` drops it, Escape goes back to the grid, and the culling keys cull its photo, moving on
    /// to the next tile with Auto Advance.
    fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        let (n, at) = (self.tiles.borrow().len(), self.active.get());
        if n == 0 {
            return false;
        }
        let columns = self.page.imp().laid.get().1.max(1);
        let last_row = (n - 1) / columns;
        match key {
            Key::Left | Key::KP_Left => self.set_active(at.saturating_sub(1)),
            Key::Right | Key::KP_Right => self.set_active((at + 1).min(n - 1)),
            Key::Up | Key::KP_Up if at >= columns => self.set_active(at - columns),
            Key::Down | Key::KP_Down if at / columns < last_row => {
                self.set_active((at + columns).min(n - 1));
            }
            Key::Up | Key::KP_Up | Key::Down | Key::KP_Down => {}
            Key::Return | Key::KP_Enter | Key::ISO_Enter => self.open_loupe(at),
            Key::slash | Key::KP_Divide if cull::alone(state) => self.drop_at(at),
            Key::Escape => window.grid_with(None),
            _ => {
                let items: Vec<Item> = self.active_item().into_iter().collect();
                if !cull::key(&window, &items, key, state) {
                    return false;
                }
                if window.shell.config.borrow().auto_advance {
                    self.set_active((at + 1).min(n - 1));
                }
            }
        }
        true
    }

    /// Keep what is decoded for the photos `moves` renames, each `(from, to)`, under their new
    /// names.
    pub fn renamed(&self, moves: &[(String, String)]) {
        self.decodes.renamed(moves);
    }

    /// Drop the tiles of the photos at `rels`, which are gone, as `/` drops one.
    pub fn gone(&self, rels: &HashSet<String>) {
        loop {
            let at = (self.tiles.borrow().iter()).position(|t| rels.contains(&t.item.rel()));
            let Some(at) = at else {
                break;
            };
            self.drop_at(at);
        }
    }

    fn drop_tiles(&self) {
        for tile in self.tiles.take() {
            tile.item.disconnect(tile.handler);
            tile.root.unparent();
        }
    }

    /// Let go of the tiles and what is decoded of them, and stop following the grid, as the tab
    /// closes.
    pub fn clear(&self) {
        self.wait.done();
        self.unfollow();
        self.drop_tiles();
        self.decodes.clear();
    }

    /// Press `key` alone in survey, as `VIOLETEAR_BENCH_SURVEY` does.
    #[cfg(feature = "bench")]
    pub fn press(&self, key: gdk::Key) -> bool {
        self.key(key, gdk::ModifierType::empty())
    }

    /// The rows and columns and a tile's size as last laid out, and how many tiles have their
    /// photo, of how many.
    #[cfg(feature = "bench")]
    pub fn laid(&self) -> ((usize, usize, i32, i32), usize, usize) {
        let tiles = self.tiles.borrow();
        let painted = tiles.iter().filter(|t| t.picture.paintable().is_some());
        (self.page.imp().laid.get(), painted.count(), tiles.len())
    }

    /// The longest side of the photos the tiles show, for `VIOLETEAR_BENCH_SURVEY`.
    #[cfg(feature = "bench")]
    pub fn longest(&self) -> u32 {
        let tiles = self.tiles.borrow();
        let sides = tiles.iter().filter_map(|t| t.picture.paintable());
        let sides = sides.map(|p| p.intrinsic_width().max(p.intrinsic_height()) as u32);
        sides.max().unwrap_or(0)
    }

    /// The size each tile's photo is drawn at, for `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn drawn(&self) -> Vec<(i32, i32)> {
        let tiles = self.tiles.borrow();
        let frames = tiles.iter().filter_map(|t| t.fitted.child());
        frames.map(|f| (f.width(), f.height())).collect()
    }

    /// The tiles, the active one, how many photos are held decoded, and of the tiles painted how
    /// many have the outline's frame as large as the photo is drawn, for
    /// `VIOLETEAR_BENCH_SURVEY_FOLLOW`.
    #[cfg(feature = "bench")]
    pub fn state(&self) -> (Vec<Item>, usize, usize, usize) {
        let tiles = self.tiles.borrow();
        let hugged = tiles.iter().filter(|tile| {
            let (Some(photo), Some(texture)) = (tile.fitted.child(), tile.picture.paintable())
            else {
                return false;
            };
            let (w, h) = (f64::from(photo.width()), f64::from(photo.height()));
            let (tw, th) = (
                f64::from(texture.intrinsic_width()),
                f64::from(texture.intrinsic_height()),
            );
            // Drawn fitted and never enlarged, as `ContentFit::ScaleDown` draws it.
            let scale = (w / tw).min(h / th).min(1.0);
            (w - tw * scale).abs() <= 1.0 && (h - th * scale).abs() <= 1.0
        });
        (
            self.items(),
            self.active.get(),
            self.decodes.held(),
            hugged.count(),
        )
    }
}

/// Survey the grid's selection, where it holds two or more photos, as `N` does.
pub fn open(window: &Rc<Window>) {
    if let Some(grid) = window.grid() {
        open_on(window, grid.selected());
    }
}

/// Survey `items`, where they are two or more.
pub fn open_on(window: &Rc<Window>, items: Vec<Item>) {
    let Some(survey) = window.survey.borrow().clone() else {
        return;
    };
    if items.len() < 2 {
        return window.toast("Select two or more photos to survey");
    }
    survey.open(items);
    window.bring_up(&survey.page, "view-app-grid-symbolic", "Survey");
}

/// The rows and the columns that show `n` photos of shape `aspect`, width over height, largest in
/// a view `width` × `height`, and a tile's width and height there. Of two layouts that show them
/// as large, the one with fewer columns wins.
pub fn layout(n: usize, width: i32, height: i32, aspect: f64) -> (usize, usize, i32, i32) {
    let tile = |columns: usize| {
        // One row even for no photos, as an empty survey is still laid out until its tab goes.
        let rows = n.div_ceil(columns).max(1);
        let w = (width - GAP * (columns as i32 - 1)) / columns as i32;
        let h = (height - GAP * (rows as i32 - 1)) / rows as i32;
        (rows, columns, w, h)
    };
    let photo = |&(_, _, w, h): &(usize, usize, i32, i32)| {
        f64::from(w).min((f64::from(h) - CAPTION) * aspect)
    };
    (1..=n.max(1))
        .map(tile)
        .reduce(|best, next| match photo(&next) > photo(&best) {
            true => next,
            false => best,
        })
        .unwrap_or((1, 1, width, height))
}

/// The longest side a photo of shape `aspect` takes in a tile `w` × `h`, within its padding and
/// over its caption, in the display's pixels at `scale`, rounded up to a whole [`STEP`].
fn tile_edge((w, h): (i32, i32), aspect: f64, scale: i32) -> u32 {
    let (room_w, room_h) = (
        f64::from(w - PADDING).max(1.0),
        (f64::from(h) - CAPTION).max(1.0),
    );
    let long = match room_w / room_h > aspect {
        true => (room_h * aspect).max(room_h),
        false => room_w.max(room_w / aspect),
    };
    let pixels = (long * f64::from(scale.max(1))).ceil() as u32;
    pixels.div_ceil(STEP).max(1) * STEP
}

/// Where tile `i` of `n` goes in rows of `columns` tiles of `size`, in a view `width` wide, the
/// last row centred.
fn place(i: usize, n: usize, columns: usize, (w, h): (i32, i32), width: i32) -> (i32, i32) {
    let (row, column) = (i / columns, i % columns);
    let in_row = (n - row * columns).min(columns) as i32;
    let left = (width - in_row * w - (in_row - 1) * GAP) / 2;
    (left + column as i32 * (w + GAP), row as i32 * (h + GAP))
}

mod imp {
    use super::*;

    /// The tiles' container, which lays them out at each allocation, so the rows and the columns
    /// follow the view's size.
    #[derive(Default)]
    pub struct Tiles {
        /// The photos' shape, width over height, that the layout fits.
        pub aspect: Cell<f64>,
        /// The rows and columns and a tile's size, as last laid out.
        pub laid: Cell<(usize, usize, i32, i32)>,
        /// Told after each layout, so the tiles' photos are decoded at their size.
        pub on_laid: RefCell<Option<Box<dyn Fn()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tiles {
        const NAME: &'static str = "VioletearTiles";
        type Type = super::Tiles;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Tiles {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Tiles {
        /// As small as its largest tile can be, since it shrinks the rest to what fits.
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let children = std::iter::successors(self.obj().first_child(), |c| c.next_sibling());
            let least = children.map(|c| c.measure(orientation, -1).0).max();
            (least.unwrap_or(0), least.unwrap_or(0), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let children: Vec<gtk::Widget> =
                std::iter::successors(self.obj().first_child(), |c| c.next_sibling()).collect();
            let laid @ (_, columns, w, h) =
                layout(children.len(), width, height, self.aspect.get());
            self.laid.set(laid);
            for (i, child) in children.iter().enumerate() {
                let (x, y) = place(i, children.len(), columns, (w, h), width);
                // Never less than the tile asks for, which GTK refuses.
                let least_w = child.measure(gtk::Orientation::Horizontal, -1).0;
                let least_h = child.measure(gtk::Orientation::Vertical, w.max(least_w)).0;
                child.size_allocate(
                    &gtk::Allocation::new(x, y, w.max(least_w), h.max(least_h)),
                    -1,
                );
            }
            if let Some(laid) = self.on_laid.borrow().as_ref() {
                laid();
            }
        }
    }
}

glib::wrapper! {
    pub struct Tiles(ObjectSubclass<imp::Tiles>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The outline around the active tile's photo, kept clear of the photo and drawn within the
/// tile's padding, so moving it moves nothing.
pub fn css() -> &'static str {
    ".violetear-tile { padding: 6px; } \
     .violetear-tile .violetear-photo { outline: 2px solid transparent; outline-offset: 2px; } \
     .violetear-tile.violetear-active .violetear-photo { outline-color: var(--accent-color); }"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_shows_the_photos_largest() {
        let rows_columns = |n| {
            let (rows, columns, _, _) = layout(n, 1200, 800, 1.5);
            (rows, columns)
        };
        assert_eq!(rows_columns(2), (1, 2));
        assert_eq!(rows_columns(4), (2, 2));
        assert_eq!(rows_columns(6), (2, 3));
        assert_eq!(rows_columns(9), (3, 3));
        assert_eq!(layout(2, 400, 1200, 1.5).0, 2, "a tall view stacks them");
        assert_eq!(layout(1, 1200, 800, 1.5), (1, 1, 1200, 800));
        assert_eq!(layout(0, 1200, 800, 1.5), (1, 1, 1200, 800), "none left");
    }

    #[test]
    fn a_tile_decodes_its_photo_at_the_size_it_draws_it() {
        // A landscape across the width of a wide tile, a portrait up its height.
        assert_eq!(tile_edge((612, 440), 1.5, 1), 768);
        assert_eq!(tile_edge((612, 440), 2.0 / 3.0, 1), 512);
        assert_eq!(tile_edge((612, 440), 1.5, 2), 1280, "twice the pixels");
        assert_eq!(tile_edge((60, 60), 1.5, 1), 256, "never below a step");
    }

    #[test]
    fn the_last_row_is_centred() {
        // Five in rows of three: the last row's two sit between the columns above.
        assert_eq!(place(0, 5, 3, (100, 100), 324), (0, 0));
        assert_eq!(place(3, 5, 3, (100, 100), 324), (56, 112));
        assert_eq!(place(4, 5, 3, (100, 100), 324), (168, 112));
    }
}
