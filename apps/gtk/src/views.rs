//! How the window's views work together: the Folders pane picks what the grid shows, as the
//! Library pane's smart albums and timeline search the whole library, the grid opens the loupe,
//! compare and survey, and the Info pane and the culling keys act on
//! [`Window::current`], the photo of the loupe, compare or survey while it is in front and the
//! grid's selection otherwise.

use crate::compare::Compare;
use crate::grid::Grid;
use crate::groups::{Find, Groups};
use crate::item::Item;
use crate::loupe::Loupe;
use crate::quality::Quality;
use crate::source::Source;
use crate::survey::Survey;
use crate::window::Window;
use crate::work::off_thread;
use crate::{compare, cull, menu, survey};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long a burst of the library's news gathers before the views ask again, so a walk's
/// thousands of changes cost a query every so often rather than one each.
const SETTLE: Duration = Duration::from_millis(200);

/// The tab in front, by what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Front {
    /// No tab is open.
    None,
    Grid,
    Loupe,
    Compare,
    Survey,
    Groups,
    Quality,
    Map,
    Camera,
    Terminal,
}

impl Window {
    pub fn library(&self) -> Option<Arc<Source>> {
        self.library.borrow().clone()
    }

    /// Ask the library open `work` on a worker and hand its answer to `then`, unless the worker
    /// panicked or another library opened meanwhile.
    pub(crate) fn ask_library<T: Send + 'static>(
        self: &Rc<Self>,
        what: &'static str,
        work: impl FnOnce(&Source) -> T + Send + 'static,
        then: impl FnOnce(&Rc<Window>, T) + 'static,
    ) {
        let Some(library) = self.library() else {
            return;
        };
        let (weak, nth) = (Rc::downgrade(self), self.opened.get());
        glib::spawn_future_local(async move {
            let answer = off_thread(what, move || work(&library)).await;
            let window = weak.upgrade().filter(|w| w.opened.get() == nth);
            if let (Some(window), Some(answer)) = (window, answer) {
                then(&window, answer);
            }
        });
    }

    pub fn grid(&self) -> Option<Rc<Grid>> {
        self.grid.borrow().clone()
    }

    pub(crate) fn loupe(&self) -> Option<Rc<Loupe>> {
        self.loupe.borrow().clone()
    }

    /// The loupe, while it is the tab in front.
    fn front_loupe(&self) -> Option<Rc<Loupe>> {
        self.loupe().filter(|_| self.front() == Front::Loupe)
    }

    /// What the tab in front is.
    pub(crate) fn front(&self) -> Front {
        let Some(front) = self.tabs.selected_page().map(|page| page.child()) else {
            return Front::None;
        };
        let is = |page: Option<gtk::Widget>| page.as_ref() == Some(&front);
        let views = [
            (self.grid().map(|g| g.page.clone().upcast()), Front::Grid),
            (self.loupe().map(|l| l.page.clone().upcast()), Front::Loupe),
            (page_of(&self.compare, |c| &c.page), Front::Compare),
            (page_of(&self.survey, |s| &s.page), Front::Survey),
            (page_of(&self.groups, |g| &g.page), Front::Groups),
            (page_of(&self.quality, |q| &q.page), Front::Quality),
            (page_of(&self.map, |m| &m.page), Front::Map),
            (page_of(&self.camera, |c| &c.page), Front::Camera),
        ];
        let view = views.into_iter().find(|(page, _)| is(page.clone()));
        view.map_or(Front::Terminal, |(_, front)| front)
    }

    /// The zoom of the photo in front, the loupe's or compare's active side's, `None` within for
    /// a fitted photo, and `None` where no photo is shown.
    pub(crate) fn front_zoom(&self) -> Option<Option<f64>> {
        match self.front() {
            Front::Loupe => self.loupe()?.zoom(),
            Front::Compare => self.compare.borrow().as_ref()?.active_zoom(),
            _ => None,
        }
    }

    /// Fit the photo in front, or draw it at `zoom`, as `Ctrl+0` and `Ctrl+1` do, or fit the
    /// map's places.
    pub(crate) fn zoom_front(&self, zoom: Option<f64>) {
        let compare = self.compare.borrow().clone();
        let map = self.map.borrow().clone();
        match (self.front(), self.loupe(), compare, map) {
            (Front::Loupe, Some(loupe), _, _) => loupe.set_zoom(zoom),
            (Front::Compare, _, Some(compare), _) => compare.set_zoom(zoom),
            (Front::Map, _, _, Some(map)) => map.fit(),
            _ => {}
        }
    }

    /// Put the grid of the library open in the tabs, in place of the last library's grid, loupe,
    /// compare, survey, duplicates, quality and shells, list its folders and attach the shells
    /// held for it again.
    pub(crate) fn show_library(self: &Rc<Self>) {
        let Some(library) = self.library() else {
            return;
        };
        // A window with no library keeps its shells, as its folder holds none.
        let loose = self.loose.get();
        let root = (library.local().map(|l| l.root().to_path_buf())).filter(|_| !loose);
        if !loose {
            crate::terminal::let_go(self, root.as_deref());
        }
        let grid = self.grid.take().map(|g| g.page.clone().upcast());
        let loupe = self.loupe.take().map(|l| l.page.clone().upcast());
        let compare = self.compare.take().map(|c| c.page.clone().upcast());
        let survey = self.survey.take().map(|s| s.page.clone().upcast());
        let groups = self.groups.take().map(|g| g.page.clone().upcast());
        let quality = self.quality.take().map(|q| q.page.clone().upcast());
        let map = self.map.take().map(|m| m.page.clone().upcast());
        // Its session ends with it, as the shots belong to the library let go of.
        let camera = self.camera.take().map(|c| c.page.clone().upcast());
        for page in [grid, loupe, compare, survey, groups, quality, map, camera]
            .into_iter()
            .flatten()
            .filter_map(|child: gtk::Widget| child.parent().map(|_| self.tabs.page(&child)))
        {
            self.tabs.set_page_pinned(&page, false);
            self.tabs.close_page(&page);
        }
        self.history.clear();
        let grid = Grid::new(self);
        // Pinned, an icon at the start of the bar with no close button: a library always has it,
        // while a window with no library steps through its folder in the loupe alone.
        if !loose {
            let page = self.tabs.append(&grid.page);
            page.set_icon(Some(&gio::ThemedIcon::new("view-grid-symbolic")));
            self.tabs.set_page_pinned(&page, true);
        }
        for pane in ["folders", "library"] {
            if let Some(child) = self.panes.child_by_name(pane) {
                self.panes.page(&child).set_visible(!loose);
            }
        }
        if loose {
            self.panes.set_visible_child_name("info");
        }
        self.grid.replace(Some(grid.clone()));
        self.loupe.replace(Some(Loupe::new(self)));
        self.compare.replace(Some(Compare::new(self)));
        self.survey.replace(Some(Survey::new(self)));
        self.groups.replace(Some(Groups::new(self)));
        self.quality.replace(Some(Quality::new(self)));
        self.folders.open(self, &library.name());
        self.timeline.open(self);
        self.show_folder("");
        grid.refresh();
        self.refresh_folders();
        self.refresh_timeline();
        grid.view.grab_focus();
        crate::actions::sync_offered(self);
        if let Some(root) = root {
            crate::terminal::reattach(self, &root);
        }
    }

    /// Show the photos of `folder`, and of the folders below it, in the grid, brought to the
    /// front.
    pub(crate) fn show_folder(&self, folder: &str) {
        let Some(grid) = self.grid() else {
            return;
        };
        grid.set_folder(folder);
        if let Some(map) = self.map.borrow().clone() {
            map.refresh();
        }
        // A window with no library shows no grid.
        if grid.page.parent().is_none() {
            return;
        }
        let page = self.tabs.page(&grid.page);
        let title = match folder.rsplit_once('/') {
            _ if folder.is_empty() => self.library().map(|l| l.name()).unwrap_or_default(),
            Some((_, name)) => name.to_string(),
            None => folder.to_string(),
        };
        page.set_title(&title);
        self.tabs.set_selected_page(&page);
    }

    /// Show `folder` as picking its row does, letting go of the search of a smart album or a
    /// span of the timeline picked before, since they search the whole library where a folder
    /// picks a place, while a search typed stays.
    pub(crate) fn pick_folder(&self, folder: &str) {
        if (self.albums.picked() || self.timeline.picked())
            && let Some(grid) = self.grid()
        {
            grid.drop_search();
        }
        self.show_folder(folder);
    }

    /// Ask the library again for the grid, the folders, the timeline and the open duplicates and
    /// quality tabs, once a burst of its news has gathered for [`SETTLE`].
    pub(crate) fn refresh_soon(self: &Rc<Self>) {
        if self.soon.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(window) = weak.upgrade() {
                window.soon.take();
                window.refresh_folders();
                window.refresh_timeline();
                if let Some(grid) = window.grid() {
                    grid.refresh();
                }
                // After the grid's, so a write that landed before is older than their queries.
                if let Some(groups) = window.groups.borrow().clone() {
                    groups.refresh();
                }
                if let Some(quality) = window.quality.borrow().clone() {
                    quality.refresh();
                }
                if let Some(map) = window.map.borrow().clone() {
                    map.refresh();
                }
            }
        });
        self.soon.replace(Some(id));
    }

    /// Read the library's folders on a worker and show them in the Folders pane.
    fn refresh_folders(self: &Rc<Self>) {
        self.ask_library(
            "folders",
            |l| l.folders(),
            |window, folders| match folders {
                Ok(folders) => window.folders.set(&folders),
                Err(e) => window.toast(&format!("Cannot list the folders: {e}")),
            },
        );
    }

    /// Count the library's photos by the day they were taken on a worker, for the timeline.
    fn refresh_timeline(self: &Rc<Self>) {
        self.timeline.refresh(self);
    }

    /// Search the whole library for `query` in the grid, brought to the front, as a smart album
    /// or the timeline does.
    pub(crate) fn search_library(&self, query: &str) {
        let Some(grid) = self.grid() else {
            return;
        };
        // The text first, so the folder's own refresh already asks with it, into the bar shown
        // first, as it brings back the query it kept.
        grid.show_search();
        grid.search.set_text(query);
        self.folders.pick_root();
        self.show_folder("");
    }

    /// Pick the smart album or the span of the timeline whose search `text` is, and none
    /// otherwise.
    pub(crate) fn searched(&self, text: &str) {
        self.albums.sync(text);
        self.timeline.sync(text);
    }

    /// The photos the Info pane shows and the culling keys act on: the photo of the loupe, or of
    /// compare's or survey's active side, while it is in front, the grid's selection otherwise.
    pub fn current(&self) -> Vec<Item> {
        let one = |item: Option<Item>| -> Vec<Item> { item.into_iter().collect() };
        match self.front() {
            Front::Loupe => one(self.loupe().and_then(|l| l.item())),
            Front::Compare => one(self.compare.borrow().as_ref().and_then(|c| c.active_item())),
            Front::Survey => one(self.survey.borrow().as_ref().and_then(|s| s.active_item())),
            Front::Groups => one(self.groups.borrow().as_ref().and_then(|g| g.active_item())),
            Front::Quality => {
                (self.quality.borrow().as_ref()).map_or_else(Vec::new, |q| q.selected())
            }
            _ => self.grid().map(|grid| grid.selected()).unwrap_or_default(),
        }
    }

    /// The photos Survey and Slideshow take: the loupe's photo or compare's two while that view
    /// is in front, as their menus are about the photos they show, the grid's selection otherwise.
    pub(crate) fn viewed(&self) -> Vec<Item> {
        match self.front() {
            Front::Loupe => self.loupe().and_then(|l| l.item()).into_iter().collect(),
            Front::Compare => (self.compare.borrow().as_ref()).map_or_else(Vec::new, |c| c.shown()),
            _ => self.grid().map(|grid| grid.selected()).unwrap_or_default(),
        }
    }

    /// The photos the duplicates and quality tabs hold, whose items the grid takes as it lists
    /// them.
    pub(crate) fn held(&self) -> Vec<Item> {
        let mut held = (self.groups.borrow().as_ref()).map_or_else(Vec::new, |g| g.items());
        held.extend((self.quality.borrow().as_ref()).map_or_else(Vec::new, |q| q.items()));
        held
    }

    /// The item of each photo the window's views hold, by its path: the duplicates' and the
    /// quality suspects', then the grid's with the partners its closed stacks hide, which win, so
    /// a tab takes the one item the window has for a photo.
    pub(crate) fn shared(&self) -> HashMap<String, Item> {
        let grid: Vec<Item> = self.grid().map(|g| g.items().collect()).unwrap_or_default();
        (self.held().into_iter().chain(self.with_partners(&grid)))
            .map(|i| (i.rel(), i))
            .collect()
    }

    /// A new item for `photo`, which no view holds, marked where it has edits not saved.
    pub(crate) fn item(&self, photo: colibri_core::Photo) -> Item {
        let item = Item::new(photo);
        item.set_edited(self.edit.unsaved(&item.rel()));
        item
    }

    /// The item `known` holds for `photo`, which takes `photo` in unless a write landed after the
    /// grid's query `asked`, or else a new one, and whether its file changed, so a tab asks for
    /// its thumbnail again. A photo renamed a moment ago is the item renamed away from its name.
    pub(crate) fn item_of(
        &self,
        known: &HashMap<String, Item>,
        photo: colibri_core::Photo,
        asked: u64,
    ) -> (Item, bool) {
        // Renamed a moment ago, and named as it was until the watcher's news of it.
        if let Some(item) = self.grid().and_then(|g| g.renamed_item(&photo)) {
            return (item, false);
        }
        match known.get(&photo.rel) {
            Some(item) => (item.clone(), item.update(photo, asked)),
            None => (self.item(photo), false),
        }
    }

    /// `items` with the partners each closed stack's top among them stands for in the grid.
    pub(crate) fn with_partners(&self, items: &[Item]) -> Vec<Item> {
        match self.grid() {
            Some(grid) => grid.with_partners(items),
            None => items.to_vec(),
        }
    }

    /// Show the current photos in the Info pane, and the loupe's in the Edit pane while it is in
    /// front.
    pub(crate) fn sync_info(&self) {
        self.info.set(self.current());
        self.sync_edit();
    }

    /// Show the loupe's photo in the Edit pane while the loupe is in front with its preview
    /// decoded, and nothing otherwise, as a RAW, a video or a photo only GDK reads, saying a
    /// video is never edited, and offer the commands as the view in front now allows.
    pub(crate) fn sync_edit(&self) {
        let front = self.front_loupe();
        let shown = front.as_ref().and_then(|l| l.item());
        let video = shown.is_some_and(|i| i.photo().kind == colibri_core::Kind::Video);
        let loupe = front.filter(|l| l.pixels().is_some());
        self.edit.show(loupe.and_then(|l| l.item()));
        self.edit.set_video(video);
        // The photo's edits are what Undo and Redo walk in the loupe.
        self.sync_front();
    }

    /// Open the loupe on the grid's photo at `position`, in the one tab it reuses, right after
    /// the grid's.
    pub(crate) fn open_loupe(self: &Rc<Self>, position: u32) {
        let item = self
            .grid()
            .and_then(|g| g.store.item(position).and_downcast::<Item>());
        if let Some(item) = item {
            self.open_loupe_on(&item);
        }
    }

    /// Open the loupe on `item`, one of the grid's photos, as [`Self::open_loupe`] does.
    fn open_loupe_on(self: &Rc<Self>, item: &Item) {
        let Some(loupe) = self.loupe() else {
            return;
        };
        let Some(tab) = self.tab_after_grid(&loupe.page) else {
            return;
        };
        loupe.show(item);
        self.note_opened(&item.rel());
        self.select_tab(&tab);
        self.loupe_moved();
    }

    /// The tab of `page`, opened right after the grid's where it is not open yet.
    fn tab_after_grid(&self, page: &impl IsA<gtk::Widget>) -> Option<adw::TabPage> {
        let grid = self.grid()?;
        Some(match (page.parent(), grid.page.parent()) {
            (Some(_), _) => self.tabs.page(page),
            (None, Some(_)) => self.tabs.insert(
                page,
                self.tabs.page_position(&self.tabs.page(&grid.page)) + 1,
            ),
            (None, None) => self.tabs.append(page),
        })
    }

    /// Bring `tab` to the front and give its page the keyboard.
    fn select_tab(&self, tab: &adw::TabPage) {
        self.tabs.set_selected_page(tab);
        // On idle, as a double-click's cell or a click on the key's way may take the keyboard
        // back after it.
        let page = tab.child().downgrade();
        glib::idle_add_local_once(move || {
            if let Some(page) = page.upgrade() {
                page.grab_focus();
            }
        });
    }

    /// Title the loupe's tab after its photo, with the icon of its kind, and show it in the Info
    /// pane.
    pub(crate) fn loupe_moved(&self) {
        let Some((loupe, item)) = self.loupe().and_then(|l| Some((l.clone(), l.item()?))) else {
            return;
        };
        if loupe.page.parent().is_some() {
            let rel = item.rel();
            let page = self.tabs.page(&loupe.page);
            page.set_title(rel.rsplit('/').next().unwrap_or(&rel));
            // A window with no library is titled after its photo.
            if self.loose.get() {
                self.title.set_title(&rel);
                self.window.set_title(Some(&rel));
            }
            page.set_tooltip(&rel);
            let icon = crate::badges::kind_icon(Some(item.photo().kind));
            page.set_icon(Some(&gio::ThemedIcon::new(icon)));
        }
        self.sync_info();
        self.sync_tree();
    }

    /// Select in the Folders pane the row of the loupe's photo, or of the grid's folder, while
    /// that view is in front.
    pub(crate) fn sync_tree(&self) {
        let followed = match self.front() {
            Front::Loupe => self.loupe().and_then(|l| l.item()).map(|i| i.rel()),
            Front::Grid => self.grid().map(|g| g.folder()),
            _ => None,
        };
        if let Some(rel) = followed {
            self.folders.follow(&rel);
        }
    }

    /// Show the photo at `rel` as a row of the Folders pane picks it: in the loupe while the loupe
    /// is in front, else selected in the grid, brought to the front, and with `open` in the loupe.
    /// A closed stack that hides it opens, and a photo the grid does not list, of another folder
    /// or left out by its search, has its folder shown unsearched first.
    pub(crate) fn pick_photo(self: &Rc<Self>, rel: &str, open: bool) {
        let Some(grid) = self.grid() else {
            return;
        };
        if self.picked(rel, open) {
            return;
        }
        grid.search.set_text("");
        self.show_folder(rel.rsplit_once('/').map_or("", |(folder, _)| folder));
        // The row picked keeps the selection while the grid asks.
        self.folders.follow(rel);
        let (weak, rel) = (Rc::downgrade(self), rel.to_string());
        grid.once_answered(move || {
            if let Some(window) = weak.upgrade() {
                window.picked(&rel, open);
            }
        });
    }

    /// Show the photo at `rel` as [`Self::pick_photo`] does where the grid lists it, and answer
    /// whether it does.
    fn picked(self: &Rc<Self>, rel: &str, open: bool) -> bool {
        let Some(grid) = self.grid() else {
            return false;
        };
        let Some(item) = grid.reveal(rel) else {
            return false;
        };
        if open {
            self.open_loupe_on(&item);
        } else if let Some(loupe) = self.front_loupe() {
            loupe.show(&item);
            self.loupe_moved();
        } else if grid.page.parent().is_some() {
            self.tabs.set_selected_page(&self.tabs.page(&grid.page));
            grid.pick(&item);
            self.folders.follow(rel);
        }
        true
    }

    /// Bring the grid back to the front with the loupe's photo selected in it.
    pub(crate) fn back_to_grid(&self) {
        self.grid_with(self.loupe().and_then(|l| l.item()).as_ref());
    }

    /// Bring the grid back to the front with `item` selected alone in it, or its selection as it
    /// is with `None`.
    pub(crate) fn grid_with(&self, item: Option<&Item>) {
        let Some(grid) = self.grid().filter(|g| g.page.parent().is_some()) else {
            return;
        };
        self.tabs.set_selected_page(&self.tabs.page(&grid.page));
        if let Some(item) = item {
            grid.select(item);
        }
        grid.view.grab_focus();
    }

    /// Open compare on `C`, survey on `N` and the map on `M`, pressed alone in the grid or the
    /// loupe, and answer whether the key was one of them.
    pub(crate) fn view_key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        if !cull::alone(state) {
            return false;
        }
        match key.to_unicode().map(|c| c.to_ascii_lowercase()) {
            Some('c') => compare::open(self),
            Some('n') => survey::open(self),
            Some('m') => crate::map::open(self),
            _ => return false,
        }
        true
    }

    /// Bring `page` to the front in its one tab, opened right after the grid's with `icon` and
    /// `title` where it is not open yet, and give it the keyboard.
    pub(crate) fn bring_up(&self, page: &impl IsA<gtk::Widget>, icon: &str, title: &str) {
        let Some(tab) = self.tab_after_grid(page) else {
            return;
        };
        tab.set_icon(Some(&gio::ThemedIcon::new(icon)));
        tab.set_title(title);
        self.select_tab(&tab);
        self.sync_info();
    }

    /// Look for the library's duplicates or similar photos in their tab.
    pub(crate) fn find_groups(self: &Rc<Self>, find: Find) {
        let Some(groups) = self.groups.borrow().clone() else {
            return;
        };
        groups.start(find);
        let icon = match find {
            Find::Duplicates => "edit-copy-symbolic",
            Find::Similar => "view-dual-symbolic",
        };
        self.bring_up(&groups.page, icon, find.title());
    }

    /// List the blurred or badly exposed photos of the grid's folder, or of the whole library, in
    /// their tab.
    pub(crate) fn find_suspects(self: &Rc<Self>) {
        let (Some(quality), Some(grid)) = (self.quality.borrow().clone(), self.grid()) else {
            return;
        };
        quality.open(&grid.folder());
        self.bring_up(
            &quality.page,
            "camera-photo-symbolic",
            "Blurred or Badly Exposed",
        );
        quality.focus();
    }

    /// Show the grid's search bar with the keyboard in it, the grid brought to the front.
    pub(crate) fn find(&self) {
        if let Some(grid) = self.grid().filter(|g| g.page.parent().is_some()) {
            self.tabs.set_selected_page(&self.tabs.page(&grid.page));
            grid.find();
        }
    }

    /// Where the photo menu Menu or Shift+F10 asks for opens in the view in front: at the photo
    /// with the keyboard in the grid and the quality view, over the loupe's photo, and on the
    /// active photo in compare, survey and the duplicates. A map marker opens its own, as it
    /// selects its photos first.
    fn menu_anchor(&self) -> Option<menu::Anchor> {
        match self.front() {
            Front::Grid => self.grid()?.menu_anchor(),
            Front::Loupe => Some(self.loupe()?.menu_anchor()),
            Front::Compare => Some(self.compare.borrow().as_ref()?.menu_anchor()),
            Front::Survey => self.survey.borrow().as_ref()?.menu_anchor(),
            Front::Groups => self.groups.borrow().as_ref()?.menu_anchor(),
            Front::Quality => self.quality.borrow().as_ref()?.menu_anchor(),
            _ => None,
        }
    }

    /// The Info pane follows the tab in front, a closed loupe, compare or survey lets go of what
    /// it decoded, the Edit pane brought to the front has the loupe render for its histogram, and
    /// Menu or Shift+F10 the view in front lets by opens the photo menu.
    pub(crate) fn connect_tabs(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let window = weak.upgrade().filter(|_| menu::asked(key, state));
            match window.and_then(|w| w.menu_anchor()) {
                Some((host, at)) => {
                    menu::popup(&host, &menu::photo_menu(), at);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        self.tabs.add_controller(keys);
        crate::trash::connect(self);
        let weak = Rc::downgrade(self);
        self.panes.connect_visible_child_name_notify(move |_| {
            if let Some(loupe) = weak.upgrade().and_then(|w| w.loupe()) {
                loupe.rerender();
            }
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_selected_page_notify(move |_| {
            if let Some(window) = weak.upgrade() {
                window.sync_info();
                window.sync_tree();
            }
        });
        let weak = Rc::downgrade(self);
        self.tabs.connect_page_detached(move |_, page, _| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(loupe) = window
                .loupe()
                .filter(|l| page.child() == *l.page.upcast_ref::<gtk::Widget>())
            {
                loupe.clear();
            }
            let child = page.child();
            let compare = window.compare.borrow().clone();
            if let Some(compare) = compare.filter(|c| child == *c.page.upcast_ref::<gtk::Widget>())
            {
                compare.clear();
            }
            let survey = window.survey.borrow().clone();
            if let Some(survey) = survey.filter(|s| child == *s.page.upcast_ref::<gtk::Widget>()) {
                survey.clear();
            }
            let groups = window.groups.borrow().clone();
            if let Some(groups) = groups.filter(|g| child == *g.page.upcast_ref::<gtk::Widget>()) {
                groups.clear();
            }
            let quality = window.quality.borrow().clone();
            if let Some(quality) = quality.filter(|q| child == *q.page.upcast_ref::<gtk::Widget>())
            {
                quality.clear();
            }
            let map = window.map.borrow().clone();
            if let Some(map) = map.filter(|m| child == *m.page.upcast_ref::<gtk::Widget>()) {
                map.clear();
            }
            let camera = window.camera.borrow().clone();
            if let Some(camera) = camera.filter(|c| child == *c.page.upcast_ref::<gtk::Widget>()) {
                camera.clear();
            }
        });
    }
}

/// The page of the view `view` holds, if it holds one.
fn page_of<T, P: IsA<gtk::Widget>>(
    view: &std::cell::RefCell<Option<Rc<T>>>,
    page: impl Fn(&T) -> &P,
) -> Option<gtk::Widget> {
    view.borrow().as_ref().map(|v| page(v).clone().upcast())
}
