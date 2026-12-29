//! The grid tab: the photos of the folder picked in the Folders pane, its subfolders' included,
//! that the search over them matches, as thumbnails in a `GtkGridView`.
//!
//! Its `gio::ListStore` of [`Item`]s is the list every view works from: the loupe steps through it
//! and the Info pane shows what is selected in it. A query runs on a worker and is merged into the
//! store by path, so an answer that changes a few photos changes only their rows, and the scroll,
//! the selection and the thumbnails of the rest stay as they were.
//!
//! A renamed photo keeps its item under its new name from the moment the rename lands, the
//! partners its closed stack hides and the photos the duplicates and quality tabs hold included,
//! and the index's answers still holding its old name, until the watcher's news of it, are taken
//! as its.
//!
//! A search by content is answered with the closest match first, and asked one at a time, as the
//! first loads a part of the model for a second or two while the photos before stay shown. It is
//! asked again as the analysis pass makes vectors. The plain words of a search are offered as one
//! (`offer.rs`).
//!
//! While the grid shows stacks a cell stands for a stack, its top's item marked with the count
//! (`stacks.rs`).
//!
//! While a walk over WebDAV reads the photos it has listed, a tinted cell after the photos holds
//! the place of each one the folder will show, kept in a store of its own after the grid's, so
//! the grid keeps its length as they land and no view ever steps onto one ([`Grid::hold_places`]).

mod cell;
pub mod frames;
mod offer;
mod stacks;
pub mod thumbs;

use crate::content::{self, State};
use crate::item::Item;
use crate::statusbar::Operation;
use crate::window::Window;
use crate::work::off_thread;
use crate::{cull, menu};
use adw::prelude::*;
use futures_channel::oneshot;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::{Rc, Weak};
use std::time::Duration;
use thumbs::Thumbs;
use violetear_api::Error;
use violetear_core::query::by_content;
use violetear_core::stack::Stack;
use violetear_core::{Coming, Exif, Kind, Meta, Photo, Query};

pub use cell::{css, edge as thumb_edge};
use offer::Offer;
use stacks::{Row, burst_gap};

/// The sizes of a cell's thumbnail in logical pixels that the grid's zoom steps through, a third
/// apart, 168 by default.
pub const SIZES: [u32; 6] = [96, 128, 168, 224, 296, 384];

/// Which of [`SIZES`] lies nearest `size`, as a pinch or a hand edit of the config may name any.
pub fn nearest(size: f64) -> usize {
    (0..SIZES.len())
        .min_by(|&a, &b| {
            let off = |i: usize| (f64::from(SIZES[i]) - size).abs();
            off(a).total_cmp(&off(b))
        })
        .unwrap_or(2)
}

/// The size `by` steps of [`SIZES`] from the one nearest `size`, held to the smallest and the
/// largest.
pub fn stepped(size: u32, by: i32) -> u32 {
    let at = nearest(f64::from(size)) as i32 + by;
    SIZES[at.clamp(0, SIZES.len() as i32 - 1) as usize]
}

/// How many columns of cells `size` logical pixels across a grid `width` wide may hold at most.
fn columns(width: f64, size: i32) -> u32 {
    (width / f64::from(size)).ceil().max(1.0) as u32
}

/// What waits for an answer of the grid's ([`Grid::once_answered`]).
type Then = Box<dyn FnOnce()>;

/// What a query asks for: the folder, the search over it and, while the grid shows stacks, the
/// gap that parts two bursts.
type Asked = (String, String, Option<Duration>);

pub struct Grid {
    /// The tab's page: the search bar over the photos, or a status page where there are none.
    pub page: gtk::Box,
    pub view: gtk::GridView,
    pub store: gio::ListStore,
    /// The places held for the photos still coming, after the store's under one selection, so a
    /// position in the store is one in the view.
    waiting: gio::ListStore,
    selection: gtk::MultiSelection,
    pub search: gtk::SearchEntry,
    /// Hidden until `Ctrl+F` or `Ctrl+Shift+F` shows it ([`Grid::find`]), as accent's find bar.
    bar: gtk::SearchBar,
    /// The query the hidden bar keeps for its next showing.
    kept: RefCell<String>,
    /// Offers the plain words of the search as one by content.
    offer: Offer,
    /// Shows a stack as one cell while active, `S`, the header's (`Window::stacks`).
    stacks: gtk::ToggleButton,
    stack: gtk::Stack,
    empty: adw::StatusPage,
    /// The empty page's way to Preferences, while a search by content finds it off.
    preferences: gtk::Button,
    thumbs: Rc<Thumbs>,
    /// The cells, which a zoom resizes at once.
    cells: Rc<cell::Cells>,
    /// The folder shown, `""` for the whole library.
    folder: RefCell<String>,
    /// Counts the queries asked, so only the newest answer lands.
    ticket: Cell<u64>,
    /// The newest answer, every photo a stack of its own while the grid shows no stacks, and the
    /// query it answered.
    answer: RefCell<Vec<Stack>>,
    answered: Cell<u64>,
    /// What the newest query asked for, and what the answer shown is to.
    asked: RefCell<Asked>,
    shown: RefCell<Asked>,
    /// Whether a search by content is on its way, and whether another was asked meanwhile, which
    /// waits for it.
    finding: Cell<bool>,
    again: Cell<bool>,
    /// Whether the answers wait to land, as `VIOLETEAR_BENCH_DELETE` holds one back.
    #[cfg(feature = "bench")]
    pub held: Cell<bool>,
    /// How many photos the analysis pass had yet to look at as the last search by content found
    /// none.
    unlooked: Cell<usize>,
    /// The operation bar's hold until a new search by content has landed.
    busy: RefCell<Option<Operation>>,
    /// The tops of the stacks shown open.
    opened: RefCell<HashSet<String>>,
    /// The top of the stack opened to show a photo it hid as the Folders pane picked it, which
    /// closes again as the next photo the pane picks lies outside it ([`Grid::reveal`]).
    revealed: RefCell<Option<String>>,
    /// The partners a closed stack hides under its top, by the top's item, which an edit of the
    /// top reaches too (`stacks.rs`).
    partners: RefCell<HashMap<Item, Vec<Item>>>,
    renamed: RefCell<Renamed>,
    /// What to do once the answer to the query numbered with it has landed, as the Folders pane
    /// picks a photo the grid did not list.
    then: RefCell<Option<(u64, Then)>>,
    /// Dropped as the next answer is laid out, which wakes who waits for it
    /// ([`Grid::next_answer`]).
    next: RefCell<Vec<oneshot::Sender<()>>>,
    window: Weak<Window>,
}

impl Grid {
    pub fn new(window: &Rc<Window>) -> Rc<Grid> {
        let (store, waiting) = (gio::ListStore::new::<Item>(), gio::ListStore::new::<Item>());
        let both = gio::ListStore::new::<gio::ListModel>();
        both.append(&store);
        both.append(&waiting);
        let selection = gtk::MultiSelection::new(Some(gtk::FlattenListModel::new(Some(both))));
        let size = SIZES[nearest(f64::from(window.shell.config.borrow().grid_size))] as i32;
        let cells = cell::Cells::new(size);
        let thumbs = Thumbs::new(window, cell::edge_of(size, window.window.scale_factor()));
        let weak = Rc::downgrade(window);
        let open = move |item: &Item| {
            if let Some(grid) = weak.upgrade().and_then(|w| w.grid()) {
                grid.toggle_stacks(std::slice::from_ref(item));
            }
        };
        let weak = Rc::downgrade(window);
        let menu = move |item: &Item, cell: &gtk::Widget, at| {
            if let Some(grid) = weak.upgrade().and_then(|w| w.grid()) {
                grid.menu(item, cell, at);
            }
        };
        let factory = cell::factory(&thumbs, &cells, open, menu);
        // A held place is no photo, so a click neither selects nor opens it.
        factory.connect_bind(|_, obj| {
            if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
                let photo = (list_item.item().and_downcast::<Item>()).is_some_and(|i| !held(&i));
                list_item.set_selectable(photo);
                list_item.set_activatable(photo);
            }
        });
        let view = gtk::GridView::builder()
            .model(&selection)
            .factory(&factory)
            .enable_rubberband(true)
            .css_classes(["violetear-grid"])
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        // GTK keeps the cells of about thirty rows of `max-columns` each around the view, so the
        // columns are held to what fits the width, where a wide maximum would bind thousands.
        // The width changes as GTK lays the grid out, which drops the resize a new maximum asks
        // for meanwhile, so the maximum is set from an idle and the grid laid out again then.
        // Held weakly, as the view holds the adjustment, which would keep the grid of every
        // library opened before alive.
        let (fitted, sized) = (view.downgrade(), cells.clone());
        scroller
            .hadjustment()
            .connect_page_size_notify(move |width| {
                let columns = columns(width.page_size(), sized.size());
                let fitted = fitted.clone();
                glib::idle_add_local_once(move || {
                    if let Some(fitted) = fitted.upgrade() {
                        fitted.set_max_columns(columns);
                    }
                });
            });
        let preferences = gtk::Button::builder()
            .label("Preferences")
            .action_name("win.preferences")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let empty = adw::StatusPage::builder()
            .icon_name("folder-pictures-symbolic")
            .child(&preferences)
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("photos"));
        stack.add_named(&empty, Some("empty"));
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search photos, as rating:>=3 tag:beach")
            .hexpand(true)
            .build();
        let offer = Offer::new();
        let entry = gtk::Box::new(gtk::Orientation::Vertical, 0);
        entry.append(&search);
        entry.append(&offer.root);
        let clamp = adw::Clamp::builder()
            .maximum_size(560)
            .child(&entry)
            .hexpand(true)
            .build();
        // No `connect_entry`, as GTK empties a connected entry as its bar hides, where this bar
        // keeps its query, and on the view's background as the header over it is.
        let bar = gtk::SearchBar::builder()
            .child(&clamp)
            .show_close_button(true)
            .css_classes(["violetear-flat"])
            .build();
        // Its close button stays beside the entry as the offer comes under it.
        let within = bar
            .first_child()
            .and_then(|revealer| revealer.first_child());
        if let Some(close) = within.and_then(|within| within.last_child()) {
            close.set_valign(gtk::Align::Start);
            close.set_margin_top(4);
        }
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&bar);
        page.append(&stack);
        let grid = Rc::new(Grid {
            page,
            view,
            store,
            waiting,
            selection,
            search,
            bar,
            kept: RefCell::default(),
            offer,
            stacks: window.stacks.clone(),
            stack,
            empty,
            preferences,
            thumbs,
            cells,
            folder: RefCell::default(),
            ticket: Cell::new(0),
            answer: RefCell::default(),
            answered: Cell::new(0),
            asked: RefCell::default(),
            shown: RefCell::default(),
            finding: Cell::new(false),
            again: Cell::new(false),
            #[cfg(feature = "bench")]
            held: Cell::new(false),
            unlooked: Cell::new(0),
            busy: RefCell::default(),
            opened: RefCell::default(),
            revealed: RefCell::default(),
            partners: RefCell::default(),
            renamed: RefCell::default(),
            then: RefCell::default(),
            next: RefCell::default(),
            window: Rc::downgrade(window),
        });
        grid.connect(window, &scroller);
        grid
    }

    /// Show the cells' thumbnails `size` logical pixels across, at once with the thumbnails they
    /// hold, asking the cache for its next size where a cell outgrows the one it holds, and lay
    /// the columns out for it.
    pub fn set_size(&self, size: i32) {
        if size == self.cells.size() {
            return;
        }
        let shown = self.cells.resize(size);
        let edge = cell::edge_of(size, self.view.scale_factor());
        self.thumbs.set_edge(edge);
        for item in &shown {
            self.thumbs.want(item);
        }
        if let Some(width) = self.view.hadjustment().map(|a| a.page_size()) {
            self.view.set_max_columns(columns(width, size));
        }
    }

    /// How many logical pixels across a cell's thumbnail is, and how wide a cell draws it, for the
    /// resize drill.
    #[cfg(feature = "bench")]
    pub fn size(&self) -> (i32, Option<i32>) {
        (self.cells.size(), self.cells.drawn())
    }

    /// How many of the cells GTK keeps bound hold an image's thumbnail, and how many of those hold
    /// one as large as the cell's edge, or as the image, as the resize drill watches a zoom
    /// sharpen them.
    #[cfg(feature = "bench")]
    pub fn sharp(&self) -> (usize, usize) {
        let edge = cell::edge_of(self.cells.size(), self.view.scale_factor());
        let images = (self.items()).filter(|i| i.is_shown() && i.photo().kind == Kind::Image);
        let held: Vec<bool> = images
            .filter_map(|item| {
                let texture = item.thumbnail()?;
                let own = (item.photo().exif).width.max(item.photo().exif.height);
                let long = texture.width().max(texture.height()) as u32;
                Some(long >= if own == 0 { edge } else { edge.min(own) })
            })
            .collect();
        (held.len(), held.iter().filter(|&&sharp| sharp).count())
    }

    fn connect(self: &Rc<Self>, window: &Rc<Window>, scroller: &gtk::ScrolledWindow) {
        let weak = Rc::downgrade(window);
        self.view.connect_activate(move |_, position| {
            if let Some(window) = weak.upgrade() {
                window.open_loupe(position);
            }
        });
        let weak = Rc::downgrade(window);
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(window) = weak.upgrade() {
                window.sync_info();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(window);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(window) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // Escape hides the search bar from the photos too, as accent's find bar.
            if key == gdk::Key::Escape
                && let Some(grid) = window.grid().filter(|g| g.bar.is_search_mode())
            {
                grid.bar.set_search_mode(false);
                return glib::Propagation::Stop;
            }
            let stacked = window.grid().is_some_and(|g| g.stack_key(key, state));
            if stacked || window.view_key(key, state) {
                return glib::Propagation::Stop;
            }
            if let Some(by) = zoom_key(key, state) {
                window.zoom_grid(by);
                return glib::Propagation::Stop;
            }
            let selected = window.grid().map(|g| g.selected()).unwrap_or_default();
            match cull::key(&window, &selected, key, state) {
                true => glib::Propagation::Stop,
                false => glib::Propagation::Proceed,
            }
        });
        self.view.add_controller(keys);

        let grid = Rc::downgrade(self);
        self.search.connect_search_changed(move |search| {
            if let Some(grid) = grid.upgrade() {
                grid.refresh();
                if let Some(window) = grid.window.upgrade() {
                    window.searched(&search.text());
                }
            }
        });
        let grid = Rc::downgrade(self);
        self.search.connect_changed(move |_| {
            if let Some(grid) = grid.upgrade() {
                grid.sync_offer();
            }
        });
        // The keyboard goes to the photos, as Enter in the entry hands it, whose page takes the
        // empty one's place for it until the answer lands.
        let grid = Rc::downgrade(self);
        self.offer.button.connect_clicked(move |_| {
            let Some(grid) = grid.upgrade() else {
                return;
            };
            if let Some((_, search)) = by_content(&grid.search.text()) {
                grid.stack.set_visible_child_name("photos");
                grid.view.grab_focus();
                grid.set_search(&search);
            }
        });
        // A key pressed as the bar slides in reaches the entry, which GTK hands no key until the
        // slide's second frame shows it, as accent's find bar does.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(|keys, _, _, _| to_unmapped_focus(keys));
        self.bar.add_controller(keys);
        // Escape on the offer under the entry hides the bar as in the entry.
        let keys = gtk::EventControllerKey::new();
        let grid = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match (key, grid.upgrade()) {
            (gdk::Key::Escape, Some(grid)) => {
                grid.bar.set_search_mode(false);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.offer.button.add_controller(keys);
        // Escape hides the bar and Enter keeps it, both handing the keyboard to the photos.
        let grid = Rc::downgrade(self);
        self.search.connect_stop_search(move |_| {
            if let Some(grid) = grid.upgrade() {
                grid.bar.set_search_mode(false);
            }
        });
        // The hidden bar's query waits aside, so the entry, and every view reading it, holds no
        // search, as accent's find bar keeps its query and lets go of its matches.
        let grid = Rc::downgrade(self);
        self.bar.connect_search_mode_enabled_notify(move |bar| {
            let Some(grid) = grid.upgrade() else {
                return;
            };
            if bar.is_search_mode() {
                grid.search.set_text(&grid.kept.take());
            } else {
                grid.kept.replace(grid.search.text().into());
                grid.search.set_text("");
                grid.view.grab_focus();
            }
        });
        let grid = Rc::downgrade(self);
        self.search.connect_activate(move |_| {
            if let Some(grid) = grid.upgrade() {
                grid.view.grab_focus();
            }
        });
        let (thumbs, cells) = (self.thumbs.clone(), self.cells.clone());
        self.view.connect_scale_factor_notify(move |view| {
            thumbs.set_edge(cell::edge_of(cells.size(), view.scale_factor()));
        });
        // Ctrl+scroll and a pinch step the cells' size, as `Ctrl+plus` and `Ctrl+minus` do.
        let weak = Rc::downgrade(window);
        crate::zoom::zoom_on_wheel(scroller, move |out| {
            if let Some(window) = weak.upgrade() {
                window.zoom_grid(if out { -1 } else { 1 });
            }
        });
        let (weak, cells) = (Rc::downgrade(window), self.cells.clone());
        crate::zoom::zoom_on_pinch(
            scroller,
            move || f64::from(cells.size()),
            move |size, _| {
                if let Some(window) = weak.upgrade() {
                    window.size_grid(SIZES[nearest(size)]);
                }
            },
        );
    }

    /// Show the search bar with the query it kept, all of it selected and holding the keyboard, as
    /// `Ctrl+F` does.
    pub fn find(&self) {
        self.show_search();
        self.search.grab_focus();
        self.search.select_region(0, -1);
    }

    /// Show the search bar with the query it kept, leaving the keyboard where it is.
    pub fn show_search(&self) {
        self.bar.set_search_mode(true);
    }

    /// Put `search` in place of the one typed, before that goes, as an entry empty in between has
    /// GTK search for nothing at once, which would show the whole folder until the answer lands.
    pub fn set_search(&self, search: &str) {
        self.search.insert_text(search, &mut 0);
        self.search.delete_text(search.chars().count() as i32, -1);
        self.search.set_position(-1);
    }

    /// Empty the search and hide its bar, leaving the keyboard where it is, as a folder picked
    /// after a smart album does.
    pub fn drop_search(&self) {
        let focus = self.view.root().and_then(|root| root.focus());
        self.search.set_text("");
        self.bar.set_search_mode(false);
        if let Some(focus) = focus {
            focus.grab_focus();
        }
    }

    /// Show the photos of `folder` and those below it, `""` for the whole library.
    pub fn set_folder(self: &Rc<Self>, folder: &str) {
        if self.folder.replace(folder.to_string()) != folder {
            self.refresh();
        }
    }

    pub fn folder(&self) -> String {
        self.folder.borrow().clone()
    }

    /// Offer the plain words of the search as one by content while the library can be searched so.
    pub fn sync_offer(&self) {
        let state = self.window.upgrade().map(|w| content::state(&w));
        let on = matches!(state, Some(State::Opening | State::On));
        self.offer.set(on.then(|| self.search.text()).as_deref());
    }

    /// Ask the library for the folder's photos that the search matches, as stacks while the grid
    /// shows them, on a worker, and merge the newest answer into the store. One search by content
    /// runs at a time, as those typed while the first loads the model would each hold a worker.
    pub fn refresh(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(library) = window.library() else {
            return;
        };
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let gap = self
            .stacked()
            .then(|| burst_gap(window.shell.config.borrow().burst_gap_s));
        let asked = (self.folder(), self.search.text().to_string(), gap);
        self.asked.replace(asked.clone());
        let (folder, query) = (asked.0.clone(), Query::parse(&asked.1));
        let shows = content::shows(&query);
        if shows {
            let state = content::state(&window);
            if !matches!(state, State::Opening | State::On) {
                return self.land(&window, ticket, asked, Vec::new(), &Coming::default());
            }
            if *self.shown.borrow() != asked && self.busy.borrow().is_none() {
                self.busy.replace(Some(window.busy.start()));
                // An empty page speaks of the search before.
                self.stack.set_visible_child_name("photos");
            }
            // The window looks again once the model is open.
            if state == State::Opening {
                return;
            }
            if self.finding.replace(true) {
                return self.again.set(true);
            }
        } else {
            self.again.set(false);
            self.busy.take();
        }
        let grid = Rc::downgrade(self);
        let renamed = self.renamed.borrow().names();
        glib::spawn_future_local(async move {
            let found = off_thread("query", move || {
                // Before the photos too, so one the index knows by its new name by now, or that is
                // gone, is missing from them for good.
                let known = library.photos_at(&renamed)?;
                let mut gone = renamed;
                gone.retain(|rel| library.local().is_some() && library.is_gone(rel));
                // Before the photos, so each photo still coming is in the one or the other.
                let coming = library.coming();
                let stacks = match gap {
                    Some(gap) => library.stacks_under(&folder, &query, gap),
                    None => (library.photos_under(&folder, &query)).map(|photos| {
                        photos
                            .into_iter()
                            .map(|p| Stack { photos: vec![p] })
                            .collect()
                    }),
                };
                let stacks = stacks?;
                // As the pass tells of them only from its first batch on.
                let unlooked = match library.local().filter(|_| shows && stacks.is_empty()) {
                    Some(library) => library.unlooked()?,
                    None => 0,
                };
                Ok((stacks, coming, unlooked, (known, gone)))
            })
            .await;
            let Some(grid) = grid.upgrade() else {
                return;
            };
            #[cfg(feature = "bench")]
            while grid.held.get() {
                glib::timeout_future(Duration::from_millis(5)).await;
            }
            // Another library's grid has taken its place.
            let window = grid.window.upgrade();
            let Some(window) = window.filter(|w| w.grid().is_some_and(|g| Rc::ptr_eq(&g, &grid)))
            else {
                return;
            };
            let mut again = false;
            if shows {
                grid.finding.set(false);
                again = grid.again.take();
            }
            // The same search by content asked again meanwhile, as vectors land, waits for this
            // answer, which is shown until then.
            if grid.ticket.get() == ticket || shows && *grid.asked.borrow() == asked {
                match found {
                    Some(Ok((stacks, coming, unlooked, (known, gone)))) => {
                        grid.renamed
                            .borrow_mut()
                            .heard(&known, |rel| gone.contains(rel));
                        grid.unlooked.set(unlooked);
                        grid.land(&window, ticket, asked, stacks, &coming);
                    }
                    // It went off since it was asked.
                    Some(Err(Error::Core(violetear_core::Error::ContentOff)))
                        if content::state(&window) != State::On =>
                    {
                        again = true;
                    }
                    Some(Err(e)) => {
                        grid.busy.take();
                        window.toast(&format!("Cannot list the photos: {e}"));
                    }
                    None => drop(grid.busy.take()),
                }
            }
            if again {
                grid.refresh();
            }
        });
    }

    /// Show `stacks`, the answer to the query `ticket`, which `asked` for them, with a place held
    /// for each of `coming`.
    fn land(
        &self,
        window: &Window,
        ticket: u64,
        asked: Asked,
        stacks: Vec<Stack>,
        coming: &Coming,
    ) {
        // GTK keeps the cell at the top of the view in place as cells land above it, which would
        // follow a held place down the grid as photos land.
        let top = self.waiting.n_items() > 0
            && (self.view.vadjustment()).is_some_and(|a| a.value() <= 0.0);
        let ranks = |asked: &Asked| content::ranks(&Query::parse(&asked.1));
        let closest = ranks(&asked);
        let was = self.shown.replace(asked);
        let other = (&was.0, &was.1) != (&self.shown.borrow().0, &self.shown.borrow().1);
        stacks::follow_tops(&mut self.opened.borrow_mut(), &stacks);
        let revealed = self.revealed.take();
        (self.revealed).replace(revealed.map(|rel| stacks::top_of(&stacks, &rel).unwrap_or(rel)));
        self.answer.replace(stacks);
        self.answered.set(ticket);
        self.busy.take();
        let keyboard = self.has_keyboard();
        self.lay_out(!other);
        self.hold_places(window, coming);
        window.fill_loading(coming);
        if top && self.view.model().is_some_and(|m| m.n_items() > 0) {
            self.view.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
        // What a new search by content finds is read from its closest match on, and the listing
        // after it, in another order, from the photo it left selected, with the keyboard where the
        // photos have it.
        let focus = match keyboard {
            true => gtk::ListScrollFlags::FOCUS,
            false => gtk::ListScrollFlags::NONE,
        };
        if other && closest && self.store.n_items() == 0 {
            // The offer's press gave the photos the keyboard, and there are none.
            if keyboard {
                self.search.grab_focus();
            }
        } else if other && closest {
            let first = focus | gtk::ListScrollFlags::SELECT;
            self.view.scroll_to(0, first, None);
        } else if other
            && ranks(&was)
            && let Some(at) = self
                .selected()
                .first()
                .and_then(|item| self.store.find(item))
        {
            self.view.scroll_to(at, focus, None);
        }
    }

    /// Whether the photos have the keyboard. Asked of the window, as GTK leaves the view its
    /// `FOCUS_WITHIN` once the empty page has taken its place.
    fn has_keyboard(&self) -> bool {
        let focus = self.view.root().and_then(|root| root.focus());
        focus.is_some_and(|f| f == self.view || f.is_ancestor(&self.view))
    }

    /// Hold a tinted cell after the photos for each of `coming` the folder will show and the
    /// answer does not yet, while nothing is searched, which no photo still coming can match.
    fn hold_places(&self, window: &Window, coming: &Coming) {
        let n = match self.search.text().trim().is_empty() && !coming.photos.is_empty() {
            true => {
                let answer = self.answer.borrow();
                let shown = (answer.iter().flat_map(|s| &s.photos)).map(|p| p.rel.as_str());
                let hidden = window.hidden();
                waiting(&coming.photos, &self.folder(), &hidden, &shown.collect())
            }
            false => 0,
        };
        let had = self.waiting.n_items() as usize;
        let places: Vec<Item> = (had..n).map(|_| place()).collect();
        self.waiting
            .splice(n.min(had) as u32, had.saturating_sub(n) as u32, &places);
    }

    /// The number of the last query asked.
    pub fn ticket(&self) -> u64 {
        self.ticket.get()
    }

    /// Bring the store to `rows`, from the answer to query `ticket`, keeping each photo that
    /// stays as the same item, so its row, selection and thumbnail stay, and splicing only the
    /// runs that changed.
    /// A photo renamed since is found under its old name until the index has caught up
    /// ([`Renamed::take`]), and while that knows it by neither it stays after the photo it stood
    /// after, where the store lists the `same` folder and search as before. Answers the items the
    /// rows did not name, by path, which the partners of a stack it closed take (`stacks.rs`), and
    /// those they did, by the path the answer gives.
    fn merge(
        &self,
        rows: Vec<Row>,
        ticket: u64,
        same: bool,
    ) -> (HashMap<String, Item>, HashMap<String, Item>) {
        let Some(window) = self.window.upgrade() else {
            return Default::default();
        };
        let old: Vec<Item> = self.items().collect();
        // A partner a closed stack hid keeps its item as the stack opens, and one it shows as it
        // closes, and a photo another view holds is its item, so the window has one item a photo.
        let hidden: Vec<Item> = self.partners.borrow().values().flatten().cloned().collect();
        let held = window.held();
        let mut by_rel: HashMap<String, Item> = (held.iter().chain(&old).chain(&hidden))
            .map(|i| (i.rel(), i.clone()))
            .collect();
        let mut renamed = self.renamed.borrow_mut();
        let mut items = Vec::with_capacity(rows.len());
        let mut placed = HashSet::new();
        let mut answered = HashMap::with_capacity(rows.len());
        for (photo, stack, open) in rows {
            let rel = photo.rel.clone();
            let item = match renamed.take(&photo, &mut by_rel) {
                Some((item, false)) => item,
                Some((item, true)) => {
                    if item.update(photo, ticket) {
                        self.thumbs.want(&item);
                    }
                    item
                }
                // A photo the grid let go of and finds again keeps its badge.
                None => window.item(photo),
            };
            // Set apart from the photo, which `Item::update` may leave as it was.
            if item.stack() != stack {
                item.set_stack(stack);
            }
            if item.open() != open {
                item.set_open(open);
            }
            answered.insert(rel, item.clone());
            // An answer between the two halves of a rename may hold both of its names.
            if placed.insert(item.clone()) {
                items.push(item);
            }
        }
        if same {
            let stays = |item: &Item| !placed.contains(item) && renamed.waits(item);
            items = crate::loupe::keeping(&old, items, stays);
        }
        drop(renamed);
        let unselected = self.selection.selection().is_empty();
        let gone = splice(&self.store, &self.selection, &old, &items);
        for loupe in window.loupes.borrow().iter() {
            loupe.relisted(&old, &items);
        }
        // The first photo is picked as an answer leaves none selected, so the culling keys always
        // have one, unless the photos that stay had none, as `Ctrl+Shift+A` leaves them.
        let left_unselected = unselected && gone < old.len();
        if !items.is_empty() && !left_unselected && self.selection.selection().is_empty() {
            self.selection.select_item(0, true);
        }
        self.show_empty(items.is_empty());
        // A selected photo the answer left out leaves the selection with no word of it.
        window.sync_info();
        by_rel.retain(|_, item| !placed.contains(item));
        (by_rel, answered)
    }

    /// Run what waited for the answer to query `ticket`, once it is laid out.
    fn landed(&self, ticket: u64) {
        self.next.take();
        let due = (self.then.borrow().as_ref()).is_some_and(|(asked, _)| ticket >= *asked);
        if let Some((_, then)) = self.then.take().filter(|_| due) {
            then();
        }
    }

    /// Run `then` once the answer to the newest query asked has landed, or now where it has.
    pub fn once_answered(&self, then: impl FnOnce() + 'static) {
        match self.settled() {
            true => then(),
            false => {
                self.then.replace(Some((self.ticket.get(), Box::new(then))));
            }
        }
    }

    /// Wait until the grid lays an answer out again, whatever that changes.
    pub fn next_answer(&self) -> impl Future<Output = ()> + use<> {
        let (tx, rx) = oneshot::channel();
        self.next.borrow_mut().push(tx);
        async move {
            let _ = rx.await;
        }
    }

    /// The photos the store shows, those its closed stacks hide and those the other views hold.
    fn known(&self) -> impl Iterator<Item = Item> + '_ {
        let hidden: Vec<Item> = self.partners.borrow().values().flatten().cloned().collect();
        let held = self.window.upgrade().map(|w| w.held()).unwrap_or_default();
        self.items().chain(hidden).chain(held)
    }

    /// Take the new names in the index's answers as those of the photos `moves` are to rename, each
    /// `(from, to)` relative to the library, until [`Self::rename_ran`].
    pub fn rename_asked(&self, moves: &[(String, String)]) {
        self.renamed.borrow_mut().ask(self.known(), moves);
    }

    /// The run of `moves` is over, landed or failed.
    pub fn rename_ran(&self, moves: &[(String, String)]) {
        let mut renamed = self.renamed.borrow_mut();
        for (_, to) in moves {
            renamed.coming.remove(to);
        }
    }

    /// Give the photos `moves` renames their new names at once. Their old names in the index's
    /// answers are taken as theirs until it answers with the new ones.
    pub fn rename(&self, moves: &[(String, String)]) {
        self.renamed.borrow_mut().rename(self.known(), moves);
    }

    /// Wait no more for the renamed photos among `gone`, which are deleted.
    pub fn gone(&self, gone: &HashSet<String>) {
        (self.renamed.borrow_mut()).heard(&[], |rel| gone.contains(rel));
    }

    /// The item renamed away from the name an answer gives `photo`, while the file there is still
    /// its, as a tab's scan before the watcher's news of the rename finds it.
    pub fn renamed_item(&self, photo: &Photo) -> Option<Item> {
        self.renamed.borrow().get(photo)
    }

    /// The name the photo renamed away from `old` has now, until an answer of the index names it so.
    pub fn renamed_from(&self, old: &str) -> Option<String> {
        self.renamed.borrow().away.get(old).map(Item::rel)
    }

    /// The status page in place of the photos while there are none, saying why, but while a
    /// library is opening, whose photos are still on their way.
    fn show_empty(&self, empty: bool) {
        let opening = (self.window.upgrade()).is_some_and(|w| w.loading.borrow().is_some());
        let empty = empty && !opening;
        if empty {
            let searched = !self.shown.borrow().1.trim().is_empty();
            self.empty.set_icon_name(Some(match searched {
                true => "edit-find-symbolic",
                false => "folder-pictures-symbolic",
            }));
            let (title, description) = self.why_empty();
            self.empty.set_title(title);
            self.empty.set_description(Some(&description));
        }
        self.stack
            .set_visible_child_name(if empty { "empty" } else { "photos" });
    }

    /// The empty page's title and what it says of why there are no photos, a search by content
    /// that it is off, which the page's button leads out of, or has photos left to look at.
    fn why_empty(&self) -> (&'static str, String) {
        let (folder, search, _) = &*self.shown.borrow();
        let window = self.window.upgrade();
        let window = window.filter(|_| content::shows(&Query::parse(search)));
        let state = window.as_ref().map(|w| content::state(w));
        self.preferences.set_visible(state == Some(State::Off));
        let left = (window.as_ref()).map_or(0, |w| w.unlooked().max(self.unlooked.get()));
        let (title, why) = match (state, left) {
            (Some(State::Off), _) => ("Search by Content Is Off", ""),
            (Some(State::Never), _) => {
                let library = window.and_then(|w| w.library());
                let why = library.and_then(|l| l.unoffered("win.search-content"));
                ("No Search by Content", why.unwrap_or_default())
            }
            (Some(State::Unattached), _) => {
                let why = window.and_then(|w| content::unattached(&w));
                let why = glib::markup_escape_text(&why.unwrap_or_default());
                return ("No Search by Content", why.into());
            }
            (Some(State::Downloading), _) => {
                ("No Results Yet", "The search model is still downloading")
            }
            (Some(_), 1..) => return ("No Results Yet", crate::analysis::said(left)),
            _ if search.trim().is_empty() => ("No Photos", ""),
            _ if folder.is_empty() => ("No Results", ""),
            _ => ("No Results in This Folder", ""),
        };
        (title, why.to_string())
    }

    pub fn items(&self) -> impl Iterator<Item = Item> + '_ {
        (0..self.store.n_items()).filter_map(|i| self.store.item(i).and_downcast::<Item>())
    }

    /// The selected photos, in the grid's order, the places held for photos still coming aside,
    /// which a rubber band may take.
    pub fn selected(&self) -> Vec<Item> {
        let mut selected = selected(&self.selection);
        selected.retain(|item| !held(item));
        selected
    }

    /// Select `item` alone, scrolled to and holding the keyboard, as the loupe hands back.
    pub fn select(&self, item: &Item) {
        if let Some(at) = self.store.find(item) {
            let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
            self.view.scroll_to(at, flags, None);
        }
    }

    /// The item of the photo at `rel`, the closed stack that hides it opened where one does, as
    /// a row of the Folders pane picks it. A stack opened so before closes again, unless `rel`
    /// lies in it.
    pub fn reveal(&self, rel: &str) -> Option<Item> {
        let top = stacks::top_of(&self.answer.borrow(), rel);
        if let Some(was) = self.revealed.take() {
            if top.as_ref() == Some(&was) {
                self.revealed.replace(Some(was));
            } else if self.opened.borrow_mut().remove(&was) {
                self.lay_out(true);
            }
        }
        let find = || self.items().find(|i| i.photo().rel == rel);
        if let Some(item) = find() {
            return Some(item);
        }
        let top = top?;
        if !self.opened.borrow_mut().insert(top.clone()) {
            return None;
        }
        self.revealed.replace(Some(top));
        self.lay_out(true);
        find()
    }

    /// Select `item` alone, scrolled to, leaving the keyboard where it is, as a row of the
    /// Folders pane picks it.
    pub fn pick(&self, item: &Item) {
        if let Some(at) = self.store.find(item) {
            self.view.scroll_to(at, gtk::ListScrollFlags::SELECT, None);
        }
    }

    /// Where the menu Menu or Shift+F10 asks for opens: at the photo with the keyboard, while the
    /// photos have it.
    pub fn menu_anchor(&self) -> Option<menu::Anchor> {
        menu::anchor_in(&self.page, &self.view)
    }

    /// Open the menu of `item`, right-clicked at `at` in its `cell`: of the selection where the
    /// photo is part of it, else of the photo alone, selected as a click would.
    fn menu(&self, item: &Item, cell: &gtk::Widget, at: (f64, f64)) {
        if held(item) {
            return;
        }
        let selected = (self.store.find(item)).is_some_and(|i| self.selection.is_selected(i));
        if !selected {
            self.select(item);
        }
        let at = menu::translate(cell, self.page.upcast_ref(), at);
        menu::popup(&self.page, &menu::photo_menu(), Some(at));
    }

    /// Select `items` alone, the first scrolled to, as a cluster of the map selects its photos.
    pub fn select_items(&self, items: &[Item]) {
        let selected = gtk::Bitset::new_empty();
        for at in items.iter().filter_map(|item| self.store.find(item)) {
            selected.add(at);
        }
        let all = gtk::Bitset::new_range(0, self.store.n_items());
        self.selection.set_selection(&selected, &all);
        if !selected.is_empty() {
            self.view
                .scroll_to(selected.minimum(), gtk::ListScrollFlags::NONE, None);
        }
    }

    /// Take `item` out of the selection, as survey drops it.
    pub fn deselect(&self, item: &Item) {
        if let Some(at) = self.store.find(item) {
            self.selection.unselect_item(at);
        }
    }

    /// Select the first `n` photos alone, as `VIOLETEAR_BENCH_RENAME` does.
    #[cfg(feature = "bench")]
    pub fn select_first(&self, n: u32) {
        self.selection.select_range(0, n, true);
    }

    /// Select the first `n` photos that are images alone, which decode where the generated
    /// library's RAW and video placeholders do not, as the compare and survey drills do.
    #[cfg(feature = "bench")]
    pub fn select_images(&self, n: usize) {
        let images = self.items().enumerate();
        let images = images.filter(|(_, item)| item.photo().kind == violetear_core::Kind::Image);
        self.selection.unselect_all();
        for (at, _) in images.take(n) {
            self.selection.select_item(at as u32, false);
        }
    }

    /// Whether the search bar shows.
    #[cfg(feature = "bench")]
    pub fn searching(&self) -> bool {
        self.bar.is_search_mode()
    }

    /// The search bar's offer, for `VIOLETEAR_BENCH_SHOWS`.
    #[cfg(feature = "bench")]
    pub fn offered(&self) -> &gtk::Button {
        &self.offer.button
    }

    /// The empty page's title and whether it has a button, `None` while photos show.
    #[cfg(feature = "bench")]
    pub fn empty(&self) -> Option<(String, bool)> {
        let empty = self.stack.visible_child_name().as_deref() == Some("empty");
        empty.then(|| (self.empty.title().into(), self.preferences.is_visible()))
    }

    /// Whether the photos shown are those of a search by content, the closest first.
    #[cfg(feature = "bench")]
    pub fn closest(&self) -> bool {
        content::ranks(&Query::parse(&self.shown.borrow().1)) && self.store.n_items() > 0
    }

    /// Whether the photos shown answer `search`.
    #[cfg(feature = "bench")]
    pub fn answers(&self, search: &str) -> bool {
        self.settled() && self.shown.borrow().1 == search
    }

    /// How many places are held for photos still coming, and whether the page says the grid is
    /// empty, for `VIOLETEAR_BENCH_DAV_LOADING`.
    #[cfg(feature = "bench")]
    pub fn places(&self) -> (u32, bool) {
        let empty = self.stack.visible_child_name().as_deref() == Some("empty");
        (self.waiting.n_items(), empty)
    }

    /// Whether the newest query asked has landed in the store.
    pub fn settled(&self) -> bool {
        self.answered.get() == self.ticket.get()
    }

    /// How many renamed photos the index has yet to answer with under their new names.
    #[cfg(feature = "bench")]
    pub fn renaming(&self) -> usize {
        self.renamed.borrow().away.len()
    }

    /// How many batches of thumbnails went with a cell off screen while one on screen waited.
    #[cfg(feature = "bench")]
    pub fn late(&self) -> usize {
        self.thumbs.late.get()
    }

    /// The photos of the batch of thumbnails on its way, and those batches dropped as their cells
    /// let them go.
    #[cfg(feature = "bench")]
    pub fn dropping(&self) -> [Vec<Item>; 2] {
        self.thumbs.dropping()
    }

    /// Whether the cells on screen are painted with their thumbnails, and how many have one.
    #[cfg(feature = "bench")]
    pub fn painted(&self) -> Option<usize> {
        self.thumbs.settled(self.items())
    }

    /// How many columns the cells are laid out in, told by where they stand, and how many cells
    /// fit the grid's width, as the resize drill compares them.
    #[cfg(feature = "bench")]
    pub fn columns(&self) -> (usize, i32) {
        let (mut columns, mut cell) = (HashSet::new(), 1);
        let mut child = self.view.first_child();
        while let Some(widget) = child {
            // A cell GTK holds for reuse keeps where it last stood, unmapped.
            let at = (widget.is_mapped())
                .then(|| widget.compute_point(&self.view, &gtk::graphene::Point::zero()))
                .flatten();
            if let Some(at) = at {
                columns.insert(at.x().round() as i32);
            }
            cell = cell.max(widget.measure(gtk::Orientation::Horizontal, -1).0);
            child = widget.next_sibling();
        }
        (columns.len(), self.view.width() / cell)
    }

    /// The cells GTK maps, those on screen and next to it alone of the thirty rows it keeps bound,
    /// each as whether it lies on screen and whether it shows its thumbnail or the broken-image
    /// sign, as the grid drill watches a jump load.
    #[cfg(feature = "bench")]
    pub fn cells(&self) -> Vec<(bool, bool)> {
        let mut cells = Vec::new();
        let mut child = self.view.first_child();
        while let Some(widget) = child {
            // The list item's widget, round the cell, round its card, round the card's box, round
            // its frame, round its picture with the broken-image sign after it.
            let card = widget.first_child().and_then(|cell| cell.first_child());
            let body = card.and_then(|card| card.first_child());
            let picture = (body.and_then(|c| c.first_child()))
                .and_then(|frame| frame.first_child())
                .and_downcast::<gtk::Picture>();
            let bounds = widget
                .is_mapped()
                .then(|| widget.compute_bounds(&self.view));
            if let (Some(picture), Some(Some(at))) = (picture, bounds) {
                let shown = at.y() + at.height() > 0.0 && at.y() < self.view.height() as f32;
                let broken = picture.next_sibling().is_some_and(|b| b.is_visible());
                cells.push((shown, picture.paintable().is_some() || broken));
            }
            child = widget.next_sibling();
        }
        cells
    }
}

/// Hand the key `keys` holds to the widget with the keyboard where that is not on screen yet, to
/// which GTK sends no key: the search entry as the bar slides in, whose revealer shows it only
/// from its second frame on. GTK runs no key binding on a widget that is not mapped either
/// (`gtkshortcutcontroller.c`), and the entry takes BackSpace, Delete, the arrows and `Ctrl+V` by
/// its bindings, so a key its text leaves goes to them here ([`run_binding`]).
fn to_unmapped_focus(keys: &gtk::EventControllerKey) -> glib::Propagation {
    let Some(bar) = keys.widget() else {
        return glib::Propagation::Proceed;
    };
    let focus = bar.root().and_then(|root| root.focus());
    match focus.filter(|focus| !focus.is_mapped()) {
        Some(focus) => {
            if !keys.forward(&focus)
                && let Some(event) = keys.current_event()
            {
                run_binding(&focus, &bar, &event);
            }
            glib::Propagation::Stop
        }
        None => glib::Propagation::Proceed,
    }
}

/// Run the key binding `event` triggers on `widget` or on an ancestor below `bar`, the entry's own
/// `GtkText` and the entry round it, as their shortcut controllers would were they on screen.
fn run_binding(widget: &gtk::Widget, bar: &gtk::Widget, event: &gdk::Event) {
    let mut at = Some(widget.clone());
    while let Some(widget) = at.filter(|w| w != bar) {
        let controllers = widget.observe_controllers();
        // Each list says it holds plain objects, which is what they are iterated as.
        for controller in controllers.iter::<glib::Object>().flatten() {
            let Ok(shortcuts) = controller.downcast::<gtk::ShortcutController>() else {
                continue;
            };
            let shortcuts = shortcuts.iter::<glib::Object>().flatten();
            for shortcut in shortcuts.filter_map(|s| s.downcast::<gtk::Shortcut>().ok()) {
                let triggered = (shortcut.trigger())
                    .is_some_and(|t| t.trigger(event, false) == gdk::KeyMatch::Exact);
                let flags = gtk::ShortcutActionFlags::EXCLUSIVE;
                let arguments = shortcut.arguments();
                if triggered
                    && (shortcut.action())
                        .is_some_and(|action| action.activate(flags, &widget, arguments.as_ref()))
                {
                    return;
                }
            }
        }
        at = widget.parent();
    }
}

/// The photos on their way to a new name and those renamed since the index last answered with it,
/// whose files its answers may give either name or, as it reads them again, none.
#[derive(Default)]
struct Renamed {
    /// Those whose run is still on its way, by the name each is to have.
    coming: HashMap<String, Item>,
    /// Those renamed, by the name each had before.
    away: HashMap<String, Item>,
}

impl Renamed {
    /// Wait for `items`, the grid's, under the names `moves` are to give them, each `(from, to)`.
    fn ask(&mut self, items: impl Iterator<Item = Item>, moves: &[(String, String)]) {
        let by_rel: HashMap<String, Item> = items.map(|i| (i.rel(), i)).collect();
        for (from, to) in moves {
            if let Some(item) = by_rel.get(from) {
                self.coming.insert(to.clone(), item.clone());
            }
        }
    }

    /// Give `items`, the grid's, the new names `moves` give them, each `(from, to)`, and wait for
    /// each under its old name.
    fn rename(&mut self, items: impl Iterator<Item = Item>, moves: &[(String, String)]) {
        // Looked up by the names before any of the renames, so a swap renames each item once.
        let by_rel: HashMap<String, Item> = items.map(|i| (i.rel(), i)).collect();
        for (from, to) in moves {
            if let Some(item) = by_rel.get(from) {
                item.set_rel(to);
                // An undo before the watcher's news leaves no name it waited under before.
                self.away.retain(|_, held| held != item);
                self.away.insert(from.clone(), item.clone());
            }
        }
    }

    /// The item an answer's `photo` is, and whether the answer is news of it. That is the item
    /// [`Self::get`] finds, else the item `by_rel` gives that name, which has then caught up with its
    /// rename. The file tells a swap's answers before the watcher's news and after it apart.
    fn take(&mut self, photo: &Photo, by_rel: &mut HashMap<String, Item>) -> Option<(Item, bool)> {
        if let Some(item) = self.get(photo) {
            return Some((item, false));
        }
        let item = by_rel.remove(&photo.rel)?;
        self.away.retain(|_, held| *held != item);
        Some((item, true))
    }

    /// The item renamed away from `photo`'s name, or on its way to it, while the file there is its
    /// file.
    fn get(&self, photo: &Photo) -> Option<Item> {
        [&self.away, &self.coming]
            .into_iter()
            .filter_map(|by_rel| by_rel.get(&photo.rel))
            .find(|item| same_file(item, photo))
            .cloned()
    }

    /// Whether `item` is on its way to a new name, or has one the index has yet to answer with.
    fn waits(&self, item: &Item) -> bool {
        let mut held = self.away.values().chain(self.coming.values());
        held.any(|held| held == item)
    }

    /// The new names the index has yet to answer with.
    fn names(&self) -> Vec<String> {
        self.away.values().map(Item::rel).collect()
    }

    /// Stop waiting for the photos the index has under their new names, `known` being its rows
    /// there, and for those `gone` from there.
    fn heard(&mut self, known: &[Photo], gone: impl Fn(&String) -> bool) {
        let known: HashMap<&str, &Photo> = known.iter().map(|p| (p.rel.as_str(), p)).collect();
        self.away.retain(|_, item| {
            let rel = item.rel();
            let there = known.get(rel.as_str()).is_some_and(|p| same_file(item, p));
            !there && !gone(&rel)
        });
    }

    /// Stop waiting for the photos an answer left out, `placed` being its items, as the grid lets
    /// go of them.
    fn left(&mut self, placed: &HashSet<Item>) {
        self.away.retain(|_, item| placed.contains(item));
    }
}

/// Whether `photo` is the file of `item` by size and mtime, which a rename keeps.
fn same_file(item: &Item, photo: &Photo) -> bool {
    let had = item.photo();
    (had.size, had.mtime_ns) == (photo.size, photo.mtime_ns)
}

/// The items `selection` has selected, in its order.
pub fn selected(selection: &gtk::MultiSelection) -> Vec<Item> {
    let set = selection.selection();
    (0..set.size())
        .filter_map(|n| selection.item(set.nth(n as u32)).and_downcast::<Item>())
        .collect()
}

/// A place held for a photo still coming: an item of no photo, its thumbnail marked asked for so
/// its cell stays tinted.
fn place() -> Item {
    let item = Item::new(Photo {
        rel: String::new(),
        kind: Kind::Image,
        size: 0,
        mtime_ns: 0,
        exif: Exif::default(),
        meta: Meta::default(),
    });
    item.ask(true);
    item
}

/// Whether `item` is a place held for a photo still coming, as no photo's path is empty.
fn held(item: &Item) -> bool {
    item.rel().is_empty()
}

/// How many of `coming` the grid of `folder` will show and does not yet: those below it, but in a
/// folder of `hidden` below it, as its listing leaves them out (`Query::hiding`), and not `shown`.
fn waiting(coming: &[String], folder: &str, hidden: &[String], shown: &HashSet<&str>) -> usize {
    let below = |rel: &str, dir: &str| {
        dir.is_empty()
            || rel
                .strip_prefix(dir)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    let hidden: Vec<&String> = (hidden.iter())
        .filter(|h| below(h, folder) && h.as_str() != folder)
        .collect();
    (coming.iter())
        .filter(|rel| below(rel, folder) && !shown.contains(rel.as_str()))
        .filter(|rel| !hidden.iter().any(|h| below(rel, h)))
        .count()
}

/// The most runs an answer is spliced in, past which it goes in as the one span round them all,
/// as the photos of a walk landing all over the folder would each tell GTK of a change.
const MAX_RUNS: usize = 64;

/// The runs where `old` and `new` differ, each as its start in `new`, the rows it removes and the
/// rows it adds, so splicing them in order brings `old` to `new` and leaves the rows between them
/// alone. `None` where a row both hold has moved, or past [`MAX_RUNS`].
pub fn changed_runs<T: Eq + Hash>(old: &[T], new: &[T]) -> Option<Vec<(usize, usize, usize)>> {
    let (in_old, in_new): (HashSet<&T>, HashSet<&T>) = (old.iter().collect(), new.iter().collect());
    let (mut i, mut j, mut runs) = (0, 0, Vec::new());
    loop {
        while i < old.len() && j < new.len() && old[i] == new[j] {
            (i, j) = (i + 1, j + 1);
        }
        let (from, at) = (i, j);
        while i < old.len() && !in_new.contains(&old[i]) {
            i += 1;
        }
        while j < new.len() && !in_old.contains(&new[j]) {
            j += 1;
        }
        if (i, j) == (from, at) {
            // Both ended, or rows both hold stand in another order.
            return (i == old.len() && j == new.len()).then_some(runs);
        }
        runs.push((at, i - from, j - at));
        if runs.len() > MAX_RUNS {
            return None;
        }
    }
}

/// Bring `store` from `old` to `new`, splicing each run of changes on its own so the rows between
/// them stay as they are, and keeping each photo of a run that stays selected in `selection`.
/// Answers how many rows went.
pub fn splice(
    store: &gio::ListStore,
    selection: &gtk::MultiSelection,
    old: &[Item],
    new: &[Item],
) -> usize {
    let runs =
        changed_runs(old, new).unwrap_or_else(|| changed_span(old, new).into_iter().collect());
    let mut gone = 0;
    for (at, removed, added) in runs {
        gone += removed;
        let set = selection.selection();
        let selected: HashSet<Item> = (at..at + removed)
            .filter(|&i| set.contains(i as u32))
            .filter_map(|i| store.item(i as u32).and_downcast())
            .collect();
        store.splice(at as u32, removed as u32, &new[at..at + added]);
        for (i, item) in new[at..at + added].iter().enumerate() {
            if selected.contains(item) {
                selection.select_item((at + i) as u32, false);
            }
        }
    }
    gone
}

/// The span where `old` and `new` differ, as its start, the rows it removes and the rows it adds,
/// after accent's: equal heads and tails are kept, and with them their rows. `None` where they
/// are equal.
pub fn changed_span<T: PartialEq>(old: &[T], new: &[T]) -> Option<(usize, usize, usize)> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = (old[head..].iter().rev())
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    match (old.len() - head - tail, new.len() - head - tail) {
        (0, 0) => None,
        (removed, added) => Some((head, removed, added)),
    }
}

/// A list's factory, keeping the widgets `setup` makes for each list item, which `bind` and
/// `unbind` get with it, taken out of the map first so they are free to reach it again.
pub fn list_factory<W: 'static>(
    setup: impl Fn(&gtk::ListItem) -> Rc<W> + 'static,
    bind: impl Fn(&gtk::ListItem, &Rc<W>) + 'static,
    unbind: impl Fn(&gtk::ListItem, &Rc<W>) + 'static,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let made: Rc<RefCell<HashMap<gtk::ListItem, Rc<W>>>> = Rc::default();
    let kept = made.clone();
    factory.connect_setup(move |_, obj| {
        if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
            kept.borrow_mut()
                .insert(list_item.clone(), setup(list_item));
        }
    });
    let kept = made.clone();
    let of = move |obj: &glib::Object| {
        let list_item = obj.downcast_ref::<gtk::ListItem>()?.clone();
        let widgets = kept.borrow().get(&list_item).cloned()?;
        Some((list_item, widgets))
    };
    let of_bound = of.clone();
    factory.connect_bind(move |_, obj| {
        if let Some((list_item, widgets)) = of_bound(obj) {
            bind(&list_item, &widgets);
        }
    });
    factory.connect_unbind(move |_, obj| {
        if let Some((list_item, widgets)) = of(obj) {
            unbind(&list_item, &widgets);
        }
    });
    factory.connect_teardown(move |_, obj| {
        if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
            made.borrow_mut().remove(list_item);
        }
    });
    factory
}

/// How many steps `Ctrl+plus` or `Ctrl+minus` zooms the cells by, `None` for any other key.
fn zoom_key(key: gdk::Key, state: gdk::ModifierType) -> Option<i32> {
    if !state.contains(gdk::ModifierType::CONTROL_MASK) {
        return None;
    }
    match key {
        gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => Some(1),
        gdk::Key::minus | gdk::Key::KP_Subtract => Some(-1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violetear_core::Kind;

    #[test]
    fn a_zoom_steps_through_the_sizes_and_stops_at_their_ends() {
        assert_eq!(stepped(168, 1), 224);
        assert_eq!(stepped(168, -1), 128);
        assert_eq!(stepped(384, 1), 384);
        assert_eq!(stepped(96, -1), 96);
        assert_eq!(
            stepped(180, 1),
            224,
            "a hand edit steps from the size nearest it"
        );
        assert_eq!(SIZES[nearest(252.0)], 224, "as a pinch lands between two");
    }

    #[test]
    fn a_swap_waits_under_the_old_names_until_the_files_there_change() {
        let photo = |rel: &str, size: u64| Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size,
            mtime_ns: size as i64,
            exif: Default::default(),
            meta: Default::default(),
        };
        let (a, b) = (Item::new(photo("p1", 1)), Item::new(photo("p2", 2)));
        let swap = [("p1", "p2"), ("p2", "p1")].map(|(f, t)| (f.to_string(), t.to_string()));
        let mut renamed = Renamed::default();
        renamed.rename([a.clone(), b.clone()].into_iter(), &swap);
        assert_eq!((a.rel(), b.rel()), ("p2".to_string(), "p1".to_string()));
        let by_rel = || HashMap::from([(a.rel(), a.clone()), (b.rel(), b.clone())]);

        // Before the watcher's news the index holds each file under its old name.
        let mut before = by_rel();
        assert_eq!(
            renamed.take(&photo("p1", 1), &mut before),
            Some((a.clone(), false))
        );
        assert_eq!(
            renamed.take(&photo("p2", 2), &mut before),
            Some((b.clone(), false))
        );
        // After it each name holds the other file, which the item of that name has caught up with.
        let mut after = by_rel();
        assert_eq!(
            renamed.take(&photo("p1", 2), &mut after),
            Some((b.clone(), true))
        );
        assert_eq!(
            renamed.take(&photo("p2", 1), &mut after),
            Some((a.clone(), true))
        );
        assert!(renamed.away.is_empty());

        // A photo that leaves the grid before the news is waited for no more.
        renamed.rename([a.clone(), b.clone()].into_iter(), &swap);
        renamed.left(&HashSet::from([a.clone()]));
        assert_eq!(renamed.away, HashMap::from([("p2".to_string(), a.clone())]));
        // Nor is one the index has under its new name, where another's file says nothing.
        renamed.heard(&[photo("p1", 2)], |_| false);
        assert!(renamed.waits(&a));
        renamed.heard(&[photo("p1", 1)], |_| false);
        assert!(!renamed.waits(&a));
    }

    #[test]
    fn a_photo_on_its_way_to_a_new_name_is_known_by_it() {
        let photo = |rel: &str| Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Default::default(),
        };
        let item = Item::new(photo("old"));
        let mut renamed = Renamed::default();
        renamed.ask(
            [item.clone()].into_iter(),
            &[("old".to_string(), "new".to_string())],
        );
        let mut by_rel = HashMap::from([(item.rel(), item.clone())]);
        let took = renamed.take(&photo("new"), &mut by_rel);
        assert_eq!(took, Some((item.clone(), false)));
        assert_eq!(item.rel(), "old", "until its run has landed");
        assert!(renamed.waits(&item));
        let taken = Photo {
            size: 2,
            ..photo("new")
        };
        assert_eq!(renamed.take(&taken, &mut by_rel), None, "another's file");
    }

    #[test]
    fn a_place_is_held_for_each_photo_coming_that_the_folder_will_show() {
        let coming =
            ["a/1.jpg", "a/b/2.jpg", "a/hid/3.jpg", "c/4.jpg", "a/5.jpg"].map(String::from);
        let hidden = ["a/hid".to_string()];
        let shown = HashSet::from(["a/5.jpg"]);
        assert_eq!(waiting(&coming, "a", &hidden, &shown), 2, "1 and 2");
        assert_eq!(waiting(&coming, "", &hidden, &shown), 3, "1, 2 and 4");
        assert_eq!(
            waiting(&coming, "a/hid", &hidden, &shown),
            1,
            "a hidden folder's own"
        );
        assert_eq!(waiting(&coming, "a/b", &[], &HashSet::new()), 1);
    }

    #[test]
    fn only_the_span_that_changed_is_spliced() {
        let old = ["a", "b", "c", "d"];
        assert_eq!(changed_span(&old, &["a", "b", "c", "d"]), None);
        assert_eq!(changed_span(&old, &["a", "x", "c", "d"]), Some((1, 1, 1)));
        assert_eq!(changed_span(&old, &["a", "b", "d"]), Some((2, 1, 0)));
        assert_eq!(
            changed_span(&old, &["a", "b", "c", "d", "e"]),
            Some((4, 0, 1))
        );
        assert_eq!(changed_span(&[], &["a"]), Some((0, 0, 1)));
    }

    #[test]
    fn changes_far_apart_are_spliced_apart() {
        let old = ["a", "b", "c", "d", "e"];
        assert_eq!(changed_runs(&old, &old), Some(vec![]));
        // The first photo gone and one come after the last, each a run of its own.
        assert_eq!(
            changed_runs(&old, &["b", "c", "d", "e", "f"]),
            Some(vec![(0, 1, 0), (4, 0, 1)])
        );
        // One taking another's place, at the second run's start in the new rows.
        assert_eq!(
            changed_runs(&old, &["a", "x", "c", "y", "z", "e"]),
            Some(vec![(1, 1, 1), (3, 1, 2)])
        );
        // A photo moved leaves it to the one span round every change.
        assert_eq!(changed_runs(&old, &["a", "d", "b", "c", "e"]), None);
    }
}
