//! The quality view: a tab of the photos the quality scan calls blurred or badly exposed, in the
//! grid's folder or the whole library, each with its reasons as chips.
//!
//! The scan rejects nothing itself. The suspects are selected as the grid's photos are, with the
//! pointer, Shift, Ctrl and `Ctrl+A` or Select All, the first one whenever a scan leaves none
//! selected, and Reject Selected, or `X`, rejects them through the culling's writes with Undo in
//! its toast. Enter or a double-click opens a suspect in the loupe, and `C` compares the selected
//! suspects, or the one selected with the rest. The scan runs again after
//! each burst of the library's news, keeping the selection. The thresholds are the config's
//! `[quality]` table.

use crate::analysis;
use crate::cull::{self, Edit};
use crate::grid::thumbs::Thumbs;
use crate::item::Item;
use crate::tile::Tile;
use crate::views::Front;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::quality::Reason;
use colibri_core::{Flag, Photo, Query};
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// Each suspect's reasons, by its item, so a rename keeps them, which the cells read as they bind.
type Reasons = Rc<RefCell<HashMap<Item, Vec<Reason>>>>;

/// The tiles bound, by their photo's item, whose chips a scan redraws where the reasons changed.
type Tiles = Rc<RefCell<HashMap<Item, Rc<Tile>>>>;

pub struct Quality {
    /// The tab's page: the scope and the actions over the suspects.
    pub page: gtk::Box,
    view: gtk::GridView,
    store: gio::ListStore,
    selection: gtk::MultiSelection,
    reasons: Reasons,
    tiles: Tiles,
    /// The RAW+JPEG partners of each suspect that has any, by its item, which a cull here reaches
    /// (`cull::with_partners`).
    partners: RefCell<HashMap<Item, Vec<Item>>>,
    thumbs: Rc<Thumbs>,
    /// The grid's folder or the whole library.
    scope: adw::ToggleGroup,
    reject: gtk::Button,
    banner: adw::Banner,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    /// The folder the scan looks in while the scope is the folder's.
    folder: RefCell<String>,
    /// Counts the scans asked, so only the newest answer lands.
    ticket: Cell<u64>,
    /// The analysis pass's batches the window had heard of as the newest scan was asked.
    heard: Cell<u64>,
    /// The newest count of the photos left to measure taken in (`analysis::newer`).
    counted: Cell<u64>,
    /// The scan whose answer is listed.
    #[cfg(feature = "bench")]
    landed: Cell<u64>,
    window: Weak<Window>,
}

impl Quality {
    pub fn new(window: &Rc<Window>) -> Rc<Quality> {
        let thumbs = Thumbs::new(
            window,
            crate::grid::thumb_edge(window.window.scale_factor()),
        );
        let store = gio::ListStore::new::<Item>();
        let selection = gtk::MultiSelection::new(Some(store.clone()));
        let reasons = Reasons::default();
        let tiles = Tiles::default();
        let weak = Rc::downgrade(window);
        let menu = move |item: &Item, tile: &gtk::Widget, at| {
            if let Some(quality) = weak.upgrade().and_then(|w| w.quality.borrow().clone()) {
                quality.menu(item, tile, at);
            }
        };
        let view = gtk::GridView::builder()
            .model(&selection)
            .factory(&factory(&thumbs, &reasons, &tiles, menu))
            .enable_rubberband(true)
            .max_columns(12)
            .css_classes(["colibri-quality"])
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let scope = adw::ToggleGroup::builder()
            .valign(gtk::Align::Center)
            .css_classes(["round"])
            .build();
        for (name, label) in [("folder", "This Folder"), ("library", "Whole Library")] {
            scope.add(adw::Toggle::builder().name(name).label(label).build());
        }
        scope.set_active_name(Some("library"));
        let all = gtk::Button::builder()
            .label("Select All")
            .tooltip_text("Select All (Ctrl+A)")
            .build();
        let reject = gtk::Button::builder()
            .label("Reject Selected")
            .tooltip_text("Reject the Selected Photos (X)")
            .css_classes(["destructive-action"])
            .build();
        let bar = gtk::Box::builder()
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        let spacer = gtk::Box::builder().hexpand(true).build();
        bar.append(&scope);
        bar.append(&spacer);
        bar.append(&all);
        bar.append(&reject);
        let empty = adw::StatusPage::builder()
            .icon_name("emblem-ok-symbolic")
            .title("No Blurred or Badly Exposed Photos")
            .build();
        let busy = adw::StatusPage::builder()
            .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
            .title("Looking Through the Photos")
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("suspects"));
        stack.add_named(&empty, Some("empty"));
        stack.add_named(&busy, Some("busy"));
        let banner = analysis::banner();
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&bar);
        page.append(&banner);
        page.append(&stack);
        let quality = Rc::new(Quality {
            page,
            view,
            store,
            selection,
            reasons,
            tiles,
            partners: RefCell::default(),
            thumbs,
            scope,
            reject,
            banner,
            stack,
            empty,
            folder: RefCell::default(),
            ticket: Cell::new(0),
            heard: Cell::new(0),
            counted: Cell::new(0),
            #[cfg(feature = "bench")]
            landed: Cell::new(0),
            window: Rc::downgrade(window),
        });
        quality.connect(&all);
        quality
    }

    /// Where the menu Menu or Shift+F10 asks for opens: at the suspect with the keyboard, while
    /// the suspects have it.
    pub fn menu_anchor(&self) -> Option<crate::menu::Anchor> {
        crate::menu::anchor_in(&self.page, &self.view)
    }

    /// Open the menu of `item`, right-clicked at `at` in its `tile`: of the selection where the
    /// photo is part of it, else of the photo alone, selected as a click would.
    fn menu(&self, item: &Item, tile: &gtk::Widget, at: (f64, f64)) {
        let Some(position) = self.store.find(item) else {
            return;
        };
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let at = crate::menu::translate(tile, self.page.upcast_ref(), at);
        crate::menu::popup(&self.page, &crate::menu::photo_menu(), Some(at));
    }

    fn connect(self: &Rc<Self>, all: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.scope.connect_active_name_notify(move |_| {
            if let Some(quality) = weak.upgrade() {
                quality.scan();
            }
        });
        let selection = self.selection.clone();
        all.connect_clicked(move |_| {
            selection.select_all();
        });
        let weak = Rc::downgrade(self);
        self.reject.connect_clicked(move |_| {
            if let Some(quality) = weak.upgrade() {
                quality.reject_selected();
            }
        });
        // Enter or a double-click opens the suspect itself in the loupe, as the Folders pane opens
        // a photo.
        let weak = Rc::downgrade(self);
        self.view.connect_activate(move |_, position| {
            let Some(quality) = weak.upgrade() else {
                return;
            };
            let item = quality.store.item(position).and_downcast::<Item>();
            if let (Some(window), Some(item)) = (quality.window.upgrade(), item) {
                window.pick_photo(&item.rel(), true);
            }
        });
        let weak = self.window.clone();
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(window) = weak.upgrade() {
                window.sync_info();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(quality) if quality.key(key, state) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.view.add_controller(keys);
        let thumbs = self.thumbs.clone();
        self.view.connect_scale_factor_notify(move |view| {
            thumbs.set_edge(crate::grid::thumb_edge(view.scale_factor()));
        });
    }

    /// What a key does on the suspects: Escape goes back to the grid, `C` compares them, and the
    /// culling keys cull the selection.
    fn key(&self, key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
        use gtk::gdk::Key;
        let Some(window) = self.window.upgrade() else {
            return false;
        };
        match key {
            Key::Escape => window.grid_with(None),
            Key::c | Key::C if cull::alone(state) => crate::compare::open(&window),
            _ => return cull::key(&window, &self.selected(), key, state),
        }
        true
    }

    /// Scan the grid's folder, or the whole library as the scope says.
    pub fn open(self: &Rc<Self>, folder: &str) {
        self.folder.replace(folder.to_string());
        let named = folder.rsplit('/').next().unwrap_or(folder);
        if let Some(toggle) = self.scope.toggle_by_name("folder") {
            // The grid shows the whole library, which the other toggle names.
            toggle.set_enabled(!folder.is_empty());
            match folder.is_empty() {
                true => toggle.set_label(Some("This Folder")),
                false => toggle.set_label(Some(&format!("In {named}"))),
            }
            toggle.set_tooltip(&format!("Only the photos in {named} and its folders"));
        }
        if folder.is_empty() {
            self.scope.set_active_name(Some("library"));
        }
        self.scan();
    }

    /// Ask the library for the suspects in the scope on a worker, and list the newest answer.
    fn scan(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(library) = window.library() else {
            return;
        };
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        self.heard.set(window.batches.get());
        let asked = window.grid().map_or(0, |g| g.ticket());
        if self.store.n_items() == 0 {
            self.stack.set_visible_child_name("busy");
        }
        let folder = match self.scope.active_name().as_deref() {
            Some("folder") => self.folder.borrow().clone(),
            _ => String::new(),
        };
        let limits = window.shell.config.borrow().quality;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = off_thread("quality", move || -> colibri_api::Result<_> {
                let suspects = library.quality_suspects(&folder, &Query::default(), &limits)?;
                // Their partners lie in their own folders.
                let listed: Vec<String> = suspects.iter().map(|s| s.photo.rel.clone()).collect();
                let folders: HashSet<&str> = (listed.iter())
                    .map(|rel| rel.rsplit_once('/').map_or("", |(folder, _)| folder))
                    .collect();
                let mut photos = Vec::new();
                for folder in folders {
                    photos.extend(library.photos(folder, &Query::default())?);
                }
                let partners = crate::cull::partners(&listed, &photos);
                Ok((suspects, partners))
            });
            let found = found.await;
            let Some(quality) = weak.upgrade().filter(|q| q.ticket.get() == ticket) else {
                return;
            };
            let Some(window) = quality.window.upgrade() else {
                return;
            };
            match found {
                Some(Ok((suspects, partners))) => quality.show(&window, suspects, partners, asked),
                Some(Err(e)) => window.toast(&format!("Cannot look for blurred photos: {e}")),
                None => {}
            }
            #[cfg(feature = "bench")]
            quality.landed.set(ticket);
        });
        window.count_unanalysed();
    }

    /// List `suspects`, each photo the one item the window has for it (`Window::shared`), so an
    /// edit shows in every view and a cull here writes what the grid's edits left. A photo held
    /// already takes in what the scan read, unless a write landed after the grid's query `asked`,
    /// and only the runs that changed are spliced, keeping the selection. The suspects' `partners`
    /// are kept for a cull here.
    fn show(
        &self,
        window: &Window,
        suspects: Vec<colibri_core::quality::Suspect>,
        partners: HashMap<String, Vec<Photo>>,
        asked: u64,
    ) {
        let old = self.suspects();
        let mut shared = window.shared();
        let mut reasons = HashMap::new();
        let mut listed = HashMap::new();
        let items: Vec<Item> = (suspects.into_iter())
            .map(|suspect| {
                let rel = suspect.photo.rel.clone();
                let (item, changed) = window.item_of(&shared, suspect.photo, asked);
                if changed {
                    self.thumbs.want(&item);
                }
                reasons.insert(item.clone(), suspect.reasons);
                listed.insert(rel, item.clone());
                item
            })
            .collect();
        // A partner listed too is the one item of its photo.
        shared.extend(items.iter().map(|i| (i.rel(), i.clone())));
        let partners = (partners.into_iter())
            .filter_map(|(rel, photos)| {
                let items = photos
                    .into_iter()
                    .map(|p| window.item_of(&shared, p, asked).0);
                Some((listed.get(&rel)?.clone(), items.collect()))
            })
            .collect();
        self.partners.replace(partners);
        // A suspect that stays bound keeps its tile, whose chips follow its reasons here.
        let old_reasons = self.reasons.replace(reasons);
        let tiles = self.tiles.borrow();
        for (item, why) in self.reasons.borrow().iter() {
            if let Some(tile) = tiles
                .get(item)
                .filter(|_| old_reasons.get(item) != Some(why))
            {
                tile.set_chips(&chips(why));
            }
        }
        drop(tiles);
        crate::grid::splice(&self.store, &self.selection, &old, &items);
        // The first suspect is picked whenever none is, as in the grid, so the Menu key and the
        // culling keys always have one.
        if !items.is_empty() && self.selection.selection().is_empty() {
            self.selection.select_item(0, true);
        }
        self.empty
            .set_description(Some(match self.scope.active_name().as_deref() {
                Some("folder") => {
                    "Every measured photo in this folder looks sharp and well exposed"
                }
                _ => "Every measured photo in the library looks sharp and well exposed",
            }));
        self.stack.set_visible_child_name(match items.is_empty() {
            true => "empty",
            false => "suspects",
        });
        window.sync_info();
        // Compare opened from here keeps what is still listed.
        let compare = window.compare.borrow().clone();
        if let Some(compare) = compare.filter(|c| c.opened_from(Front::Quality).is_some()) {
            let listed: HashSet<&Item> = items.iter().collect();
            compare.step_through(
                compare
                    .pool()
                    .into_iter()
                    .filter(|i| listed.contains(i))
                    .collect(),
            );
        }
    }

    /// Scan again, as the library changed, while the tab is open.
    pub fn refresh(self: &Rc<Self>) {
        if self.page.parent().is_some() {
            self.scan();
        }
    }

    /// Say how many photos the analysis pass has yet to measure, as the count `nth` found, and
    /// scan again once it is done with a batch the scan did not see, the window having heard of
    /// `heard` batches.
    pub fn analysing(self: &Rc<Self>, left: usize, heard: u64, nth: u64) {
        if !analysis::newer(&self.counted, nth) || self.page.parent().is_none() {
            return;
        }
        analysis::show_left(&self.banner, left);
        if analysis::ended(left, self.heard.get(), heard) {
            self.scan();
        }
    }

    /// Every suspect listed and their partners, which the grid takes as its items as it lists
    /// them.
    pub fn items(&self) -> Vec<Item> {
        let mut items = self.suspects();
        items.extend(self.partners.borrow().values().flatten().cloned());
        items
    }

    /// The RAW+JPEG partners of `items` among the suspects listed.
    pub fn partners(&self, items: &[Item]) -> Vec<Item> {
        let partners = self.partners.borrow();
        (items.iter())
            .flat_map(|i| partners.get(i).into_iter().flatten().cloned())
            .collect()
    }

    /// Every suspect listed, in its order.
    fn suspects(&self) -> Vec<Item> {
        (0..self.store.n_items())
            .filter_map(|i| self.store.item(i).and_downcast::<Item>())
            .collect()
    }

    /// The photos compare steps through from here: the selected suspects where two or more are,
    /// else every suspect, as compare from the grid takes its selection or its folder.
    pub fn pool(&self) -> Vec<Item> {
        let selected = self.selected();
        match selected.len() > 1 {
            true => selected,
            false => self.suspects(),
        }
    }

    /// The suspects selected, which the Info pane shows and the culling keys act on.
    pub fn selected(&self) -> Vec<Item> {
        crate::grid::selected(&self.selection)
    }

    /// Reject the selected suspects, saying so in a toast with Undo.
    fn reject_selected(&self) {
        let (Some(window), selected) = (self.window.upgrade(), self.selected()) else {
            return;
        };
        if selected.is_empty() {
            return window.toast("Select the photos to reject");
        }
        cull::apply(&window, &selected, Edit::Flag(Flag::Reject), true);
    }

    /// Give the suspects the keyboard, as the tab comes to the front, after the idle that gives
    /// it to the page's first control.
    pub fn focus(&self) {
        let view = self.view.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.grab_focus();
            }
        });
    }

    /// Let go of the suspects, as the tab closes.
    pub fn clear(&self) {
        self.store.remove_all();
        self.reasons.borrow_mut().clear();
        self.partners.take();
        self.ticket.set(self.ticket.get() + 1);
    }

    /// How many scans have been asked.
    #[cfg(feature = "bench")]
    pub fn asked(&self) -> u64 {
        self.ticket.get()
    }

    /// Activate the suspect at `position`, as Enter or a double-click does.
    #[cfg(feature = "bench")]
    pub fn activate(&self, position: u32) {
        self.view.emit_by_name::<()>("activate", &[&position]);
    }

    /// Press `key` alone on the suspects.
    #[cfg(feature = "bench")]
    pub fn press(&self, key: gtk::gdk::Key) -> bool {
        self.key(key, gtk::gdk::ModifierType::empty())
    }

    /// Select every suspect, as Select All does.
    #[cfg(feature = "bench")]
    pub fn select_all(&self) {
        self.selection.select_all();
    }

    /// Select every suspect and reject them, as Select All and Reject Selected do.
    #[cfg(feature = "bench")]
    pub fn reject_all(&self) {
        self.selection.select_all();
        self.reject_selected();
    }

    /// The suspects listed, each as its path and its reasons, once the newest scan has landed.
    #[cfg(feature = "bench")]
    pub fn listed(&self) -> Option<Vec<(String, Vec<Reason>)>> {
        let landed = self.landed.get() == self.ticket.get();
        let reasons = self.reasons.borrow();
        landed.then(|| {
            (0..self.store.n_items())
                .filter_map(|i| self.store.item(i).and_downcast::<Item>())
                .map(|item| {
                    let why = reasons.get(&item).cloned().unwrap_or_default();
                    (item.rel(), why)
                })
                .collect()
        })
    }
}

/// The cells' factory: a tile with the suspect's reasons as chips, kept in `tiles` while bound,
/// `menu` opening a photo's menu on a right click at a point of its tile.
fn factory(
    thumbs: &Rc<Thumbs>,
    reasons: &Reasons,
    tiles: &Tiles,
    menu: impl Fn(&Item, &gtk::Widget, (f64, f64)) + 'static,
) -> gtk::SignalListItemFactory {
    let menu = Rc::new(menu);
    let setup = move |list_item: &gtk::ListItem| {
        let tile = Tile::new();
        let (weak, menu) = (Rc::downgrade(&tile), menu.clone());
        crate::menu::on_right_click(&tile.root, move |root, at| {
            if let Some(item) = weak.upgrade().and_then(|t| t.item()) {
                menu(&item, root, at);
            }
        });
        list_item.set_child(Some(&tile.root));
        tile
    };
    let (thumbs_bound, reasons, bound) = (thumbs.clone(), reasons.clone(), tiles.clone());
    let bind = move |list_item: &gtk::ListItem, tile: &Rc<Tile>| {
        let Some(item) = list_item.item().and_downcast::<Item>() else {
            return;
        };
        let why = reasons.borrow().get(&item).cloned().unwrap_or_default();
        tile.bind(&item, "", &chips(&why), &thumbs_bound);
        bound.borrow_mut().insert(item, tile.clone());
    };
    let (thumbs, tiles) = (thumbs.clone(), tiles.clone());
    let unbind = move |_: &gtk::ListItem, tile: &Rc<Tile>| {
        if let Some(item) = tile.item() {
            let mut tiles = tiles.borrow_mut();
            if tiles.get(&item).is_some_and(|t| Rc::ptr_eq(t, tile)) {
                tiles.remove(&item);
            }
        }
        tile.unbind(&thumbs);
    };
    crate::grid::list_factory(setup, bind, unbind)
}

/// What a suspect's chips say for `reasons`.
fn chips(reasons: &[Reason]) -> Vec<&'static str> {
    (reasons.iter())
        .map(|reason| match reason {
            Reason::Blurred => "Blurred",
            Reason::Overexposed => "Overexposed",
            Reason::Underexposed => "Underexposed",
        })
        .collect()
}
