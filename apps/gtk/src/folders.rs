//! The Folders pane: the library's folders as a tree under a root row named after the library,
//! each with its photos after its folders in GNOME Files' natural order, after accent's Files
//! tree. Picking a folder shows its photos, and those of the folders below it, in the grid, and
//! picking a photo shows it in the view in front. A click picks its row on its release, the row
//! picked already included, and opens or closes a folder, as in accent's tree, but for the root
//! row, which never closes.
//!
//! Each folder's rows are a `gio::ListStore` of their own, its folders spliced as the folders
//! change and its photos as each listing of them lands, growing a chunk a turn of the main loop,
//! so a row that stays keeps its expansion and its selection. A folder's photos are listed off
//! the index on a worker each time it is opened and after each burst of the library's news while
//! it is open, so only the folders open cost a query, and a rename reaches the rows at once. The
//! selection follows the photo of the loupe and the folder of the grid while either is in front.
//! A row's menu, by a right click, the Menu key or Shift+F10, opens a terminal or the file manager
//! in a folder or hides it from the grid, a hidden folder's row dimmed, and is the photo menu on a
//! photo, which it picks first. A photo a walk over WebDAV has listed and not yet read has its row
//! already, dimmed until its photo lands, so its folder's rows keep their places as the walk goes
//! on.

use crate::grid::{changed_runs, changed_span};
use crate::source::Source;
use crate::window::Window;
use crate::{badges, menu};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;
use violetear_core::order::natural;
use violetear_core::{Kind, Query};

/// The most photos a listing that only adds rows puts into a folder's rows in one turn of the main
/// loop, since GTK makes the widgets of the rows around the view as they come, so a folder of
/// thousands never holds it for long.
const CHUNK: usize = 25;

pub struct Folders {
    /// The pane: the tree, or a status page while no library is open.
    pub root: gtk::Stack,
    view: gtk::ListView,
    state: Rc<State>,
}

/// What the rows are made from, shared with the factory.
#[derive(Default)]
struct State {
    /// The library's name, the root row's label.
    name: RefCell<String>,
    /// Every folder of the library, which tells a folder's row from a photo's, as no photo has a
    /// folder's path.
    folders: RefCell<HashSet<String>>,
    /// Each folder's folders, by the folder's path, as the rows show them.
    children: RefCell<HashMap<String, Vec<String>>>,
    /// The photos of each folder listed so far, in their natural order (`order::natural`), after
    /// its folders in its rows.
    photos: RefCell<HashMap<String, Vec<String>>>,
    /// The photos renamed a moment ago, whose new names a listing before the watcher's news lacks.
    renamed: RefCell<Renamed>,
    /// The number of the newest listing asked of each folder, so only that one lands.
    asked: RefCell<HashMap<String, u64>>,
    tickets: Cell<u64>,
    /// The store of each folder's rows the tree has asked for.
    stores: RefCell<HashMap<String, gio::ListStore>>,
    /// Set while the selection follows the view in front, which picks nothing.
    following: Cell<bool>,
    /// The folders hidden from the grid, whose rows are dimmed.
    hidden: RefCell<HashSet<String>>,
    /// The photos of the folders listed that the library's walk has yet to bring, whose rows are
    /// dimmed until they land.
    waiting: RefCell<HashSet<String>>,
    /// The rows the factory made, by their list item.
    rows: Rc<RefCell<HashMap<gtk::ListItem, Row>>>,
    window: RefCell<Weak<Window>>,
}

impl State {
    fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().upgrade()
    }

    fn is_folder(&self, rel: &str) -> bool {
        rel.is_empty() || self.folders.borrow().contains(rel)
    }

    /// Whether `rel` is a photo still coming, whose row holds its place and does nothing yet, as
    /// the index does not hold the photo.
    fn waits(&self, rel: &str) -> bool {
        self.waiting.borrow().contains(rel)
    }

    /// Show the folder `rel` in the grid, or the photo `rel` in the view in front, as picking
    /// its row does.
    fn pick(&self, rel: &str) {
        let Some(window) = self.window().filter(|_| !self.waits(rel)) else {
            return;
        };
        match self.is_folder(rel) {
            true => window.pick_folder(rel),
            false => window.pick_photo(rel, false),
        }
    }

    /// Open or close the folder of `row` in `view`, select the row and pick it, as a click does
    /// on its release, a row picked already included. The root row never closes, so a click
    /// only picks it.
    fn click(&self, view: &gtk::ListView, row: &gtk::TreeListRow, rel: &str) {
        if self.is_folder(rel) && !rel.is_empty() {
            row.set_expanded(!row.is_expanded());
        }
        if let Some(selection) = view.model().and_downcast::<gtk::SingleSelection>() {
            self.following.set(true);
            selection.set_selected(row.position());
            self.following.set(false);
        }
        self.pick(rel);
    }

    /// The menu of the row of `rel`: Open in Terminal, Open in Files in a library here, and Hide
    /// from Grid or Show in Grid on a folder, the root's aside, and the photo menu on a photo.
    fn menu(&self, rel: &str) -> gio::Menu {
        if !self.is_folder(rel) {
            return menu::photo_menu();
        }
        let menu = gio::Menu::new();
        let open = gio::MenuItem::new(Some("Open in Terminal"), None);
        open.set_action_and_target_value(Some("win.terminal-here"), Some(&rel.to_variant()));
        menu.append_item(&open);
        let here = (self.window())
            .and_then(|w| w.library())
            .is_some_and(|l| l.local().is_some());
        if here {
            let files = gio::MenuItem::new(Some("Open in Files"), None);
            files.set_action_and_target_value(Some("win.files-here"), Some(&rel.to_variant()));
            menu.append_item(&files);
        }
        if !rel.is_empty() {
            let hide = match self.hidden.borrow().contains(rel) {
                true => "Show in Grid",
                false => "Hide from Grid",
            };
            let hide = gio::MenuItem::new(Some(hide), None);
            hide.set_action_and_target_value(Some("win.hide-folder"), Some(&rel.to_variant()));
            menu.append_item(&hide);
        }
        menu
    }

    /// Dim the row `shown` while its folder is hidden from the grid or its photo still coming.
    fn dim(&self, shown: &Row) {
        let rel = shown.rel.borrow();
        let hidden = self.hidden.borrow().contains(&*rel) || self.waits(&rel);
        if let Some(row) = shown.expander.child() {
            match hidden {
                true => row.add_css_class("dimmed"),
                false => row.remove_css_class("dimmed"),
            }
        }
    }

    /// The rows of the folder `rel` as the tree lists them, made at its first asking.
    fn store(&self, rel: &str) -> gio::ListStore {
        let mut stores = self.stores.borrow_mut();
        let store = stores.entry(rel.to_string()).or_insert_with(|| {
            let store = gio::ListStore::new::<gtk::StringObject>();
            let (children, photos) = (self.children.borrow(), self.photos.borrow());
            let rows: Vec<gtk::StringObject> = (listed(&children, rel).iter())
                .chain(listed(&photos, rel))
                .map(|rel| gtk::StringObject::new(rel))
                .collect();
            store.splice(0, 0, &rows);
            store
        });
        store.clone()
    }

    /// Where `rel` stands among the rows of the folder `parent`, its folders first.
    fn position(&self, parent: &str, rel: &str) -> Option<u32> {
        let children = self.children.borrow();
        let folders = listed(&children, parent);
        if let Some(at) = folders.iter().position(|f| f == rel) {
            return Some(at as u32);
        }
        let photos = self.photos.borrow();
        let at = (listed(&photos, parent).binary_search_by(|p| natural(p, rel))).ok()?;
        Some((folders.len() + at) as u32)
    }

    /// List the photos of the folder `rel` on a worker, those the library's walk has yet to bring
    /// among them, and splice them into its rows as they land, unless a newer listing was asked
    /// meanwhile or another library opened.
    fn list(self: &Rc<Self>, rel: &str) {
        let Some(window) = self.window().filter(|w| w.library().is_some()) else {
            return;
        };
        let ticket = self.ask(rel);
        let (state, folder, asked) = (Rc::downgrade(self), rel.to_string(), rel.to_string());
        let list = move |library: &Source| {
            // Before the photos, so each photo still coming is in the one or the other.
            let coming = library.coming().photos;
            library.photos(&asked, &Query::default()).map(|photos| {
                let mut rels: Vec<String> = photos.into_iter().map(|p| p.rel).collect();
                let listed: HashSet<&str> = rels.iter().map(String::as_str).collect();
                let waiting: Vec<String> = (coming.into_iter())
                    .filter(|rel| parent_of(rel) == asked && !listed.contains(rel.as_str()))
                    .collect();
                rels.extend(waiting.iter().cloned());
                rels.sort_unstable_by(|a, b| natural(a, b));
                (rels, waiting)
            })
        };
        window.ask_library("tree", list, move |window, listed| {
            let Some(state) = state.upgrade() else {
                return;
            };
            if state.asked.borrow().get(&folder) != Some(&ticket) {
                return;
            }
            match listed {
                Ok((mut rels, waiting)) => {
                    state.renamed.borrow().name(&mut rels);
                    state.wait_for(&folder, waiting);
                    state.fill(folder, rels, ticket)
                }
                Err(e) => window.toast(&format!("Cannot list the photos: {e}")),
            }
        });
    }

    /// Take `waiting` as the photos of the folder `folder` still coming, and dim the rows again.
    fn wait_for(&self, folder: &str, waiting: Vec<String>) {
        let mut all = self.waiting.borrow_mut();
        if waiting.is_empty() && !all.iter().any(|rel| parent_of(rel) == folder) {
            return;
        }
        all.retain(|rel| parent_of(rel) != folder);
        all.extend(waiting);
        drop(all);
        for shown in self.rows.borrow().values() {
            self.dim(shown);
        }
    }

    /// Number a new listing of the folder `rel`, so one asked before it never lands.
    fn ask(&self, rel: &str) -> u64 {
        let ticket = self.tickets.get() + 1;
        self.tickets.set(ticket);
        self.asked.borrow_mut().insert(rel.to_string(), ticket);
        ticket
    }

    /// Splice `rels`, the photos of the folder `folder`, into its rows, the first step at once and
    /// each next one at idle priority, so frames paint between them, as long as `ticket` is the
    /// newest listing asked of it and the library stays open.
    fn fill(self: &Rc<Self>, folder: String, rels: Vec<String>, ticket: u64) {
        let Some(nth) = self.window().map(|w| w.opened.get()) else {
            return;
        };
        let state = Rc::downgrade(self);
        // Whether rows are left to come once the next chunk is in.
        let more = move || {
            let Some(state) = state.upgrade() else {
                return false;
            };
            let Some(window) = state.window().filter(|w| w.opened.get() == nth) else {
                return false;
            };
            state.asked.borrow().get(&folder) == Some(&ticket)
                && !window.folders.set_photos(&folder, &rels)
        };
        if more() {
            glib::spawn_future_local(async move {
                loop {
                    glib::timeout_future_with_priority(
                        glib::Priority::DEFAULT_IDLE,
                        Duration::ZERO,
                    )
                    .await;
                    if !more() {
                        break;
                    }
                }
            });
        }
    }
}

impl Folders {
    pub fn new() -> Folders {
        let state = Rc::new(State::default());
        let view = gtk::ListView::builder()
            .factory(&factory(&state))
            .css_classes(["navigation-sidebar"])
            .build();
        let none = adw::StatusPage::builder()
            .icon_name("folder-symbolic")
            .title("No Library Open")
            .build();
        none.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&none, Some("none"));
        root.add_named(
            &gtk::ScrolledWindow::builder()
                .child(&view)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            Some("tree"),
        );
        let keys = gtk::EventControllerKey::new();
        let (menu_of, host) = (state.clone(), root.downgrade());
        keys.connect_key_pressed(move |keys, key, _, state| {
            let (Some(host), Some(view)) = (host.upgrade(), keys.widget()) else {
                return glib::Propagation::Proceed;
            };
            let selected = view.downcast_ref::<gtk::ListView>().and_then(|view| {
                rel_of(
                    view.model()
                        .and_downcast::<gtk::SingleSelection>()?
                        .selected_item(),
                )
            });
            match selected.filter(|rel| menu::asked(key, state) && !menu_of.waits(rel)) {
                Some(rel) => {
                    let at = menu::focus_in(host.upcast_ref(), &view);
                    menu::popup(&host, &menu_of.menu(&rel), at);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        view.add_controller(keys);
        // Enter or a double-click on a photo opens it in the loupe, and Enter on a folder hands
        // the keyboard to its photos.
        let activated = state.clone();
        view.connect_activate(move |view, position| {
            let Some(window) = activated.window() else {
                return;
            };
            let rel = rel_of(view.model().and_then(|m| m.item(position)));
            if rel.as_deref().is_some_and(|rel| activated.waits(rel)) {
                return;
            }
            match rel.filter(|rel| !activated.is_folder(rel)) {
                Some(photo) => window.pick_photo(&photo, true),
                None => {
                    if let Some(grid) = window.grid() {
                        grid.view.grab_focus();
                    }
                }
            }
        });
        let clicked = Rc::downgrade(&state);
        view.add_controller(clicks(rel_of_row, move |view, row, rel| {
            if let Some(state) = clicked.upgrade() {
                state.click(view, row, rel);
            }
        }));
        Folders { root, view, state }
    }

    /// List the library named `name` afresh, its root row picked and open, each pick showing its
    /// folder or its photo through `window`.
    pub fn open(&self, window: &Rc<Window>, name: &str) {
        self.state.window.replace(Rc::downgrade(window));
        self.state.name.replace(name.to_string());
        self.state
            .hidden
            .replace(window.hidden().into_iter().collect());
        self.state.folders.borrow_mut().clear();
        self.state.children.borrow_mut().clear();
        self.state.photos.borrow_mut().clear();
        self.state.renamed.take();
        self.state.asked.borrow_mut().clear();
        self.state.stores.borrow_mut().clear();
        self.state.waiting.borrow_mut().clear();
        let top = gio::ListStore::new::<gtk::StringObject>();
        top.append(&gtk::StringObject::new(""));
        let state = self.state.clone();
        let model = gtk::TreeListModel::new(top, false, false, move |item| {
            let rel = item.downcast_ref::<gtk::StringObject>()?.string();
            state.is_folder(&rel).then(|| state.store(&rel).upcast())
        });
        if let Some(root) = model.row(0) {
            root.set_expanded(true);
        }
        // Nothing is picked on its own, so a row that goes, as its folder closes, picks no other.
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(false)
            .build();
        selection.set_selected(0);
        let state = Rc::downgrade(&self.state);
        selection.connect_selected_item_notify(move |selection| {
            let Some(state) = state.upgrade().filter(|s| !s.following.get()) else {
                return;
            };
            if let Some(rel) = rel_of(selection.selected_item()) {
                state.pick(&rel);
            }
        });
        self.view.set_model(Some(&selection));
        self.root.set_visible_child_name("tree");
    }

    /// Dim the rows of `hidden`, the folders hidden from the grid now, and no others.
    pub fn set_hidden(&self, hidden: &[String]) {
        self.state.hidden.replace(hidden.iter().cloned().collect());
        for shown in self.state.rows.borrow().values() {
            self.state.dim(shown);
        }
    }

    fn selection(&self) -> Option<gtk::SingleSelection> {
        self.view.model().and_downcast::<gtk::SingleSelection>()
    }

    /// Select the root row, as a search of the whole library does, which shows the whole library
    /// itself, so the row's pick never takes the search a smart album or the timeline just made.
    pub fn pick_root(&self) {
        if let Some(selection) = self.selection() {
            self.state.following.set(true);
            selection.set_selected(0);
            self.state.following.set(false);
        }
    }

    /// Select the row of `rel`, a folder or a photo, without picking it, as the view in front
    /// shows it, or none where its folder is not open.
    pub fn follow(&self, rel: &str) {
        let Some(selection) = self.selection() else {
            return;
        };
        let at = self
            .row_of(rel)
            .map_or(gtk::INVALID_LIST_POSITION, |row| row.position());
        if selection.selected() != at {
            self.state.following.set(true);
            selection.set_selected(at);
            self.state.following.set(false);
        }
    }

    /// The row of `rel`, a folder or a photo, where every folder above it is open.
    fn row_of(&self, rel: &str) -> Option<gtk::TreeListRow> {
        let model = self
            .selection()?
            .model()
            .and_downcast::<gtk::TreeListModel>()?;
        let mut row = model.row(0)?;
        if rel.is_empty() {
            return Some(row);
        }
        // The folders from the top down to `rel`, then `rel` itself.
        let mut parent = "";
        for (end, _) in rel.match_indices('/').chain([(rel.len(), "")]) {
            let next = &rel[..end];
            if !row.is_expanded() {
                return None;
            }
            row = row.child_row(self.state.position(parent, next)?)?;
            parent = next;
        }
        Some(row)
    }

    /// Show `folders`, the library's every folder, each folder's in their natural order, changing
    /// only the rows of the folders that came or went, and list the photos of each open folder
    /// again.
    pub fn set(&self, folders: &[String]) {
        let mut next: HashMap<String, Vec<String>> = HashMap::new();
        for rel in folders.iter().filter(|rel| !rel.is_empty()) {
            let parent = rel.rsplit_once('/').map_or("", |(parent, _)| parent);
            next.entry(parent.to_string())
                .or_default()
                .push(rel.clone());
        }
        for children in next.values_mut() {
            children.sort_unstable_by(|a, b| natural(a, b));
        }
        self.state
            .folders
            .replace(folders.iter().cloned().collect());
        let old = self.state.children.replace(next);
        let new = self.state.children.borrow();
        let stores = self.state.stores.borrow().clone();
        for (parent, store) in stores {
            let (was, now) = (listed(&old, &parent), listed(&new, &parent));
            if let Some((at, removed, added)) = changed_span(was, now) {
                let rows: Vec<gtk::StringObject> = (now[at..at + added].iter())
                    .map(|rel| gtk::StringObject::new(rel))
                    .collect();
                store.splice(at as u32, removed as u32, &rows);
            }
        }
        drop(new);
        // The listings asked from here on hold what the library's news named so far.
        (self.state.renamed.borrow_mut().0).retain(|_, (_, heard)| !*heard);
        // A folder that went takes its photos along, and one closed is listed as it opens.
        let gone: Vec<String> = (self.state.photos.borrow().keys())
            .filter(|rel| !self.state.is_folder(rel))
            .cloned()
            .collect();
        for rel in gone {
            self.state.photos.borrow_mut().remove(&rel);
            self.state.stores.borrow_mut().remove(&rel);
        }
        let open: Vec<String> = (self.state.photos.borrow().keys())
            .filter(|rel| self.row_of(rel).is_some_and(|row| row.is_expanded()))
            .cloned()
            .collect();
        for rel in open {
            self.state.list(&rel);
        }
    }

    /// Bring the photos of the folder `folder`, after its folders, a step toward `rels`, in their
    /// natural order, changing only the rows of those that came or went ([`toward`]), and follow
    /// the view in front again where its row was not listed yet. Answers whether they are `rels`
    /// now.
    fn set_photos(&self, folder: &str, rels: &[String]) -> bool {
        let old = self.state.photos.borrow_mut().remove(folder);
        let first = old.is_none();
        let mut now = old.unwrap_or_default();
        let runs = toward(&now, rels);
        for &(at, removed, added) in &runs {
            now.splice(at..at + removed, rels[at..at + added].iter().cloned());
        }
        let done = now.len() == rels.len();
        (self.state.photos.borrow_mut()).insert(folder.to_string(), now);
        if let Some(store) = self.state.stores.borrow().get(folder).cloned() {
            let offset = listed(&self.state.children.borrow(), folder).len();
            for &(at, removed, added) in &runs {
                let rows: Vec<gtk::StringObject> = (rels[at..at + added].iter())
                    .map(|rel| gtk::StringObject::new(rel))
                    .collect();
                store.splice((offset + at) as u32, removed as u32, &rows);
            }
            // A folder found empty at its first listing changes no row, so its rows are told
            // anyway, which takes its arrow away.
            if runs.is_empty() && first && store.n_items() == 0 {
                store.items_changed(0, 0, 0);
            }
        }
        let unselected =
            (self.selection()).is_some_and(|s| s.selected() == gtk::INVALID_LIST_POSITION);
        if let Some(window) = self.state.window().filter(|_| unselected) {
            window.sync_tree();
        }
        done
    }

    /// The library's news names the photo at `rel`, as it does the old name of one renamed.
    pub fn heard(&self, rel: &str) {
        self.state.renamed.borrow_mut().heard(rel);
    }

    /// Give the photos `moves` renamed, each `(from, to)` within its folder, their new names in
    /// the rows at once, as the grid does, where their folder's photos are listed, as the index
    /// answers with them only after the watcher's news. A listing asked before never lands.
    pub fn rename(&self, moves: &[(String, String)]) {
        self.state.renamed.borrow_mut().rename(moves);
        let named: HashMap<&str, &str> = (moves.iter())
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect();
        let lists = self.state.photos.borrow().clone();
        for (folder, rels) in lists {
            let mut renamed: Vec<String> = (rels.iter())
                .map(|rel| {
                    named
                        .get(rel.as_str())
                        .map_or_else(|| rel.clone(), |to| to.to_string())
                })
                .collect();
            if renamed != rels {
                renamed.sort_unstable_by(|a, b| natural(a, b));
                let ticket = self.state.ask(&folder);
                self.state.fill(folder, renamed, ticket);
            }
        }
    }

    /// The rows listed and the photos among them, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn rows(&self) -> (u32, usize) {
        let rows = self.selection().map_or(0, |s| s.n_items());
        let photos = self.state.photos.borrow().values().map(Vec::len).sum();
        (rows, photos)
    }

    /// How many photos' rows wait dimmed for their photos, for `VIOLETEAR_BENCH_DAV_LOADING`.
    #[cfg(feature = "bench")]
    pub fn waiting(&self) -> usize {
        self.state.waiting.borrow().len()
    }

    /// Open or close the folder `rel`, where its row is listed, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn expand(&self, rel: &str, open: bool) -> bool {
        self.row_of(rel).map(|row| row.set_expanded(open)).is_some()
    }

    /// Give the tree the keyboard, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn focus(&self) {
        self.view.grab_focus();
    }

    /// The items of the row's menu that is open, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn menu_open(&self) -> Option<i32> {
        let children = std::iter::successors(self.root.first_child(), |c| c.next_sibling());
        let open = children.filter_map(|c| c.downcast::<gtk::PopoverMenu>().ok());
        let open = open.into_iter().find(|p| p.is_visible())?;
        Some(open.menu_model()?.n_items())
    }

    /// The labels of the row's menu that is open, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn menu_labels(&self) -> Vec<String> {
        let children = std::iter::successors(self.root.first_child(), |c| c.next_sibling());
        let open = children.filter_map(|c| c.downcast::<gtk::PopoverMenu>().ok());
        let model = open
            .into_iter()
            .find(|p| p.is_visible())
            .and_then(|p| p.menu_model());
        let Some(model) = model else {
            return Vec::new();
        };
        (0..model.n_items())
            .filter_map(|i| {
                model
                    .item_attribute_value(i, "label", None)?
                    .get::<String>()
            })
            .collect()
    }

    /// The path of the row selected, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn selected(&self) -> Option<String> {
        rel_of(self.selection()?.selected_item())
    }

    /// Whether the row of `rel` is open, where every folder above it is, for the drills.
    #[cfg(feature = "bench")]
    pub fn row_open(&self, rel: &str) -> Option<bool> {
        Some(self.row_of(rel)?.is_expanded())
    }

    /// The photos in the rows of the folder `folder`, in their order, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn names(&self, folder: &str) -> Vec<String> {
        let store = self.state.store(folder);
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<gtk::StringObject>())
            .map(|row| row.string().to_string())
            .filter(|rel| !self.state.is_folder(rel))
            .collect()
    }

    /// Where the row of `rel` shows in `window`, the middle of its name or of its arrow with
    /// `arrow`, for `VIOLETEAR_BENCH_TREE`.
    #[cfg(feature = "bench")]
    pub fn point(&self, rel: &str, arrow: bool, window: &gtk::Widget) -> Option<(f64, f64)> {
        let expander = std::iter::successors(self.view.first_child(), |c| c.next_sibling())
            .filter_map(|row| row.first_child()?.downcast::<gtk::TreeExpander>().ok())
            .find(|e| e.list_row().as_ref().and_then(rel_of_row).as_deref() == Some(rel))?;
        let target = match arrow {
            true => std::iter::successors(expander.first_child(), |c| c.next_sibling())
                .find(|c| c.css_name() == "expander")?,
            false => expander.child()?,
        };
        let bounds = target.compute_bounds(window)?;
        let (x, y) = (
            bounds.x() + bounds.width() / 2.0,
            bounds.y() + bounds.height() / 2.0,
        );
        Some((f64::from(x), f64::from(y)))
    }
}

/// The clicks of a sidebar's tree, after accent's, this one's and the timeline's: a press on a row
/// and its release on it `click` the row, which `key` names, a row picked already included. The
/// second press of a double click activates the row, as the list would were the first click its
/// own, so a row stays open or closed as the first click left it.
pub fn clicks(
    key: fn(&gtk::TreeListRow) -> Option<String>,
    click: impl Fn(&gtk::ListView, &gtk::TreeListRow, &str) + 'static,
) -> gtk::GestureClick {
    let gesture = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    // The row a press landed on, which its release clicks.
    let pressed: Rc<RefCell<Option<String>>> = Rc::default();
    let on_press = pressed.clone();
    gesture.connect_pressed(move |gesture, presses, x, y| {
        let Some(view) = gesture.widget().and_downcast::<gtk::ListView>() else {
            return;
        };
        let row = row_at(&view, x, y);
        on_press.replace(row.as_ref().filter(|_| presses == 1).and_then(key));
        if let Some(row) = row.filter(|_| presses == 2) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let at = row.position().to_variant();
            let _ = view.activate_action("list.activate-item", Some(&at));
        }
    });
    gesture.connect_released(move |gesture, presses, x, y| {
        let Some(pressed) = pressed.take().filter(|_| presses == 1) else {
            return;
        };
        let Some(view) = gesture.widget().and_downcast::<gtk::ListView>() else {
            return;
        };
        let row = row_at(&view, x, y).filter(|row| key(row).as_ref() == Some(&pressed));
        if let Some(row) = row {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            click(&view, &row, &pressed);
        }
    });
    gesture
}

/// The tree row at `x`, `y` in `view`, which the expander around the widget there holds.
fn row_at(view: &gtk::ListView, x: f64, y: f64) -> Option<gtk::TreeListRow> {
    let mut widget = view.pick(x, y, gtk::PickFlags::DEFAULT)?;
    loop {
        match widget.downcast::<gtk::TreeExpander>() {
            Ok(expander) => return expander.list_row(),
            Err(other) => widget = other.parent()?,
        }
    }
}

/// The photos renamed that the index may still answer with under their old names, each old name
/// with the new one its row has, and whether the library's news has named the old one since.
#[derive(Default)]
struct Renamed(HashMap<String, (String, bool)>);

impl Renamed {
    /// Wait for the new names `moves`, each `(from, to)`, give. A swap leaves the names there are
    /// as they were and a shift changes the first and the last of them alone, so only a name that
    /// went is waited out, for the one that came in its place.
    fn rename(&mut self, moves: &[(String, String)]) {
        let next: HashMap<&String, &String> = moves.iter().map(|(from, to)| (from, to)).collect();
        let taken: HashSet<&String> = moves.iter().map(|(_, to)| to).collect();
        let went: HashMap<&String, &String> = (moves.iter())
            .filter(|(from, _)| !taken.contains(from))
            .map(|(from, to)| {
                let mut to = to;
                while let Some(on) = next.get(to) {
                    to = on;
                }
                (from, to)
            })
            .collect();
        // Renamed again before the index heard of the first time.
        for (to, _) in self.0.values_mut() {
            if let Some(on) = went.get(&*to) {
                to.clone_from(on);
            }
        }
        let went = went.into_iter();
        self.0
            .extend(went.map(|(from, to)| (from.clone(), (to.clone(), false))));
        // An undo gives a name back.
        self.0.retain(|from, (to, _)| from != to);
    }

    /// The library's news names the photo at `rel`, so the index holds what is there by now.
    fn heard(&mut self, rel: &str) {
        if let Some((_, heard)) = self.0.get_mut(rel) {
            *heard = true;
        }
    }

    /// Give the photos `rels`, a listing in its natural order, the new names it lacks.
    fn name(&self, rels: &mut [String]) {
        let listed: HashSet<&String> = rels.iter().collect();
        let late: Vec<usize> = (0..rels.len())
            .filter(|&at| (self.0.get(&rels[at])).is_some_and(|(to, _)| !listed.contains(to)))
            .collect();
        if late.is_empty() {
            return;
        }
        for at in late {
            rels[at] = self.0[&rels[at]].0.clone();
        }
        rels.sort_unstable_by(|a, b| natural(a, b));
    }
}

/// The runs that bring the rows `old` toward `new`, in order, each as its start, the rows it
/// removes and the rows of `new` it adds from there, which leaves rows in `new`'s order. Rows that
/// only come in one place come at most [`CHUNK`] at a time, while a step that removes rows is the
/// whole of it, so a row that stays never leaves for a while, and leaves the rows between its runs
/// alone. None where they are equal.
fn toward(old: &[String], new: &[String]) -> Vec<(usize, usize, usize)> {
    match changed_span(old, new) {
        None => Vec::new(),
        Some((at, 0, added)) => vec![(at, 0, added.min(CHUNK))],
        Some(span) => changed_runs(old, new).unwrap_or_else(|| vec![span]),
    }
}

/// The entries `lists` holds for `folder`, none where it holds no entry.
fn listed<'a>(lists: &'a HashMap<String, Vec<String>>, folder: &str) -> &'a [String] {
    lists.get(folder).map_or(&[], Vec::as_slice)
}

/// The folder `rel` lies directly in, `""` for the root.
fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The folder or photo a tree row, as the list hands it out, stands for.
fn rel_of(row: Option<glib::Object>) -> Option<String> {
    rel_of_row(&row.and_downcast::<gtk::TreeListRow>()?)
}

/// The folder or photo `row` stands for.
fn rel_of_row(row: &gtk::TreeListRow) -> Option<String> {
    Some(
        row.item()
            .and_downcast::<gtk::StringObject>()?
            .string()
            .into(),
    )
}

/// The badge the grid's cell has on a photo of `kind`.
fn badge(kind: Option<Kind>) -> Option<&'static str> {
    match kind {
        Some(Kind::Raw) => Some("RAW"),
        Some(Kind::Video) => Some("Video"),
        _ => None,
    }
}

/// A row's widgets and the folder or photo it shows, with the handlers it puts on the rows of
/// that folder and on its own tree row while bound.
struct Row {
    expander: gtk::TreeExpander,
    icon: gtk::Image,
    label: gtk::Label,
    badge: gtk::Label,
    /// Shared with the row's right click.
    rel: Rc<RefCell<String>>,
    followed: Vec<(glib::Object, glib::SignalHandlerId)>,
}

/// The rows' factory: a folder's icon and name in an expander, or a photo's by its kind with the
/// grid's RAW or Video badge, followed through the rows of the folder. A folder's arrow shows
/// while it holds folders or photos, and until its photos are listed, but for the root row's,
/// which never closes. Binding a row puts its handlers on and unbinding takes them off again,
/// which GTK does before it frees a row, as it may not tell the list item so.
fn factory(state: &Rc<State>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let rows = state.rows.clone();
    let (made, menu_of) = (rows.clone(), state.clone());
    factory.connect_setup(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let icon = gtk::Image::new();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["osd", "violetear-badge", "caption-heading"])
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_hexpand(true);
        row.append(&icon);
        row.append(&label);
        row.append(&badge);
        // Made as it opens, so a row costs no popover of its own. A photo is picked first, as a
        // click picks it, since the photo menu acts on the photos in front.
        let rel: Rc<RefCell<String>> = Rc::default();
        let (menu_of, item) = (menu_of.clone(), list_item.downgrade());
        let clicked = Rc::clone(&rel);
        menu::on_right_click(&row, move |row, at| {
            let rel = clicked.borrow().clone();
            if menu_of.waits(&rel) {
                return;
            }
            if item.upgrade().is_some_and(|i| !i.is_selected()) {
                let select = (false, false).to_variant();
                let _ = row.activate_action("listitem.select", Some(&select));
            }
            menu::popup(row, &menu_of.menu(&rel), Some(at));
        });
        let expander = gtk::TreeExpander::builder().child(&row).build();
        // The root row never closes, and the expander's Shift+Left and Shift+Right, which close a
        // folder by the text's direction, call no action that its bind could turn off.
        let keys = gtk::EventControllerKey::builder()
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let root = Rc::clone(&rel);
        keys.connect_key_pressed(move |_, key, _, mods| {
            use gtk::gdk::Key;
            let arrow = matches!(key, Key::Left | Key::Right | Key::KP_Left | Key::KP_Right);
            let shift = mods.contains(gtk::gdk::ModifierType::SHIFT_MASK);
            match arrow && shift && root.borrow().is_empty() {
                true => glib::Propagation::Stop,
                false => glib::Propagation::Proceed,
            }
        });
        expander.add_controller(keys);
        list_item.set_child(Some(&expander));
        let row = Row {
            expander,
            icon,
            label,
            badge,
            rel,
            followed: Vec::new(),
        };
        made.borrow_mut().insert(list_item.clone(), row);
    });
    let (bound, state) = (rows.clone(), state.clone());
    factory.connect_bind(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let mut rows = bound.borrow_mut();
        let Some(shown) = rows.get_mut(list_item) else {
            return;
        };
        let row = list_item.item().and_downcast::<gtk::TreeListRow>();
        shown.expander.set_list_row(row.as_ref());
        let (Some(row), Some(rel)) = (row.clone(), rel_of(row.map(|r| r.upcast()))) else {
            return;
        };
        let name = match rel.rsplit_once('/') {
            _ if rel.is_empty() => state.name.borrow().clone(),
            Some((_, name)) => name.to_string(),
            None => rel.clone(),
        };
        shown.label.set_label(&name);
        shown.rel.replace(rel.clone());
        state.dim(shown);
        // The root row never closes, so it shows no arrow and the actions `-` and `/` close a
        // folder by are off.
        let root = rel.is_empty();
        for action in ["listitem.collapse", "listitem.toggle-expand"] {
            shown.expander.action_set_enabled(action, !root);
        }
        if !state.is_folder(&rel) {
            let kind = Kind::of(Path::new(&rel));
            let mark = badge(kind);
            shown.icon.set_icon_name(Some(badges::kind_icon(kind)));
            shown.badge.set_label(mark.unwrap_or_default());
            shown.badge.set_visible(mark.is_some());
            shown.expander.set_hide_expander(true);
            return;
        }
        shown.badge.set_visible(false);
        shown.icon.set_icon_name(Some(match rel.is_empty() {
            true => "folder-pictures-symbolic",
            false => "folder-symbolic",
        }));
        // The arrow shows until the photos are listed and nothing came.
        let store = state.store(&rel);
        let unlisted = !state.photos.borrow().contains_key(&rel);
        shown
            .expander
            .set_hide_expander(root || (store.n_items() == 0 && !unlisted));
        let (weak, folder, rows) = (
            shown.expander.downgrade(),
            rel.clone(),
            Rc::downgrade(&state),
        );
        let changed = store.connect_items_changed(move |store, _, _, _| {
            let listed = rows
                .upgrade()
                .is_some_and(|s| s.photos.borrow().contains_key(&folder));
            if let Some(expander) = weak.upgrade() {
                expander.set_hide_expander(folder.is_empty() || (store.n_items() == 0 && listed));
            }
        });
        // Each opening lists the folder's photos again, and an open folder bound for the first
        // time lists them as it opens.
        if row.is_expanded() && unlisted {
            state.list(&rel);
        }
        let (lister, folder) = (Rc::downgrade(&state), rel.clone());
        let opened = row.connect_expanded_notify(move |row| {
            if let Some(state) = lister.upgrade().filter(|_| row.is_expanded()) {
                state.list(&folder);
            }
        });
        shown.followed = vec![(store.upcast(), changed), (row.upcast(), opened)];
    });
    let unbound = rows.clone();
    factory.connect_unbind(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let followed = unbound.borrow_mut().get_mut(list_item).map(|shown| {
            shown.expander.set_list_row(None);
            std::mem::take(&mut shown.followed)
        });
        for (object, handler) in followed.into_iter().flatten() {
            object.disconnect(handler);
        }
    });
    factory.connect_teardown(move |_, obj| {
        if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
            rows.borrow_mut().remove(list_item);
        }
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_listing_comes_in_chunks() {
        let new: Vec<String> = (0..2 * CHUNK + 1).map(|n| format!("{n:04}")).collect();
        let (mut rows, mut steps) = (Vec::new(), 0);
        while let [(at, removed, added)] = toward(&rows, &new)[..] {
            assert!(added <= CHUNK);
            rows.splice(at..at + removed, new[at..at + added].iter().cloned());
            assert!(rows.is_sorted() && rows.iter().all(|row| new.contains(row)));
            steps += 1;
        }
        assert_eq!((rows, steps), (new, 3));
    }

    #[test]
    fn a_listing_that_removes_rows_lands_whole() {
        let old: Vec<String> = (0..3 * CHUNK).map(|n| format!("a{n:04}")).collect();
        let mut new: Vec<String> = (0..3 * CHUNK).map(|n| format!("b{n:04}")).collect();
        assert_eq!(toward(&old, &new), [(0, 3 * CHUNK, 3 * CHUNK)]);
        // A row renamed to the end leaves those between its two places alone.
        new.clone_from(&old);
        new.remove(1);
        new.push("z".to_string());
        assert_eq!(toward(&old, &new), [(1, 1, 0), (3 * CHUNK - 1, 0, 1)]);
    }

    /// A listing the index answers before it hears of the renames has the new names, whether a
    /// photo moved on into another's name, was renamed twice or back, and one after it stays as it
    /// is.
    #[test]
    fn a_listing_before_the_news_of_a_rename_has_the_new_names() {
        let mut renamed = Renamed::default();
        let rename = |renamed: &mut Renamed, moves: &[(&str, &str)]| {
            let own = |(from, to): &(&str, &str)| (from.to_string(), to.to_string());
            renamed.rename(&moves.iter().map(own).collect::<Vec<_>>());
        };
        let named = |renamed: &Renamed, rels: &[&str]| {
            let mut rels: Vec<String> = rels.iter().map(|rel| rel.to_string()).collect();
            renamed.name(&mut rels);
            rels.join("")
        };
        // 1 to 2 and 2 to 3, so 1 alone went and 3 alone came, and 4 and 5 swapped.
        rename(
            &mut renamed,
            &[("1", "2"), ("2", "3"), ("4", "5"), ("5", "4")],
        );
        assert_eq!(named(&renamed, &["1", "2", "4", "5"]), "2345");
        assert_eq!(named(&renamed, &["2", "3", "4", "5"]), "2345");
        rename(&mut renamed, &[("3", "9")]);
        assert_eq!(named(&renamed, &["1", "2", "4", "5"]), "2459");
        rename(&mut renamed, &[("9", "1")]);
        assert_eq!(named(&renamed, &["1", "2", "4", "5"]), "1245");
        // Another photo under the old name, which the library's news names.
        rename(&mut renamed, &[("5", "7")]);
        assert_eq!(named(&renamed, &["1", "5"]), "17");
        renamed.heard("5");
        renamed.0.retain(|_, (_, heard)| !*heard);
        assert_eq!(named(&renamed, &["1", "5"]), "15");
    }
}
