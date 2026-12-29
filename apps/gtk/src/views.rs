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
use crate::panes::focus_later;
use crate::quality::Quality;
use crate::source::Source;
use crate::survey::Survey;
use crate::window::Window;
use crate::work::off_thread;
use crate::{compare, content, cull, menu, survey};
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

    /// The loupe in front of the pane in front, else the loupe last in front.
    pub(crate) fn loupe(&self) -> Option<Rc<Loupe>> {
        self.front_loupe_page()
            .or_else(|| self.loupe.borrow().clone())
    }

    /// The loupe, while it is the tab in front.
    fn front_loupe(&self) -> Option<Rc<Loupe>> {
        self.loupe().filter(|_| self.front() == Front::Loupe)
    }

    /// What the tab in front is.
    pub(crate) fn front(&self) -> Front {
        let Some(front) = self.tabs().selected_page().map(|page| page.child()) else {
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

    /// Whether the open tab of `page`, or compare opened from it as the view `from`, is in front of a
    /// pane.
    pub(crate) fn in_front(&self, page: &gtk::Box, from: Front) -> bool {
        let compare = self.compare.borrow().clone();
        let compared = || compare.is_some_and(|c| c.page.is_mapped() && c.from() == from);
        page.parent().is_some() && (page.is_mapped() || compared())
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
        self.loupe.take();
        let loupes = self.loupes.take().into_iter();
        let compare = self.compare.take().map(|c| c.page.clone().upcast());
        let survey = self.survey.take().map(|s| s.page.clone().upcast());
        let groups = self.groups.take().map(|g| g.page.clone().upcast());
        let quality = self.quality.take().map(|q| q.page.clone().upcast());
        let map = self.map.take().map(|m| m.page.clone().upcast());
        // Its session ends with it, as the shots belong to the library let go of.
        let camera = self.camera.take().map(|c| c.page.clone().upcast());
        let views = [grid, compare, survey, groups, quality, map, camera].into_iter();
        let pages = (views.flatten())
            .chain(loupes.map(|l| l.page.clone().upcast()))
            .filter_map(|child: gtk::Widget| self.page_of(&child));
        for page in pages {
            if let Some(tabs) = self.view_of(&page) {
                tabs.set_page_pinned(&page, false);
                tabs.close_page(&page);
            }
        }
        self.history.clear();
        self.leaving.take();
        let grid = Grid::new(self);
        // Pinned, an icon at the start of the bar with no close button: a library always has it,
        // while a window with no library steps through its folder in the loupe alone.
        if !loose {
            let tabs = self.tabs();
            let page = tabs.append(&grid.page);
            page.set_icon(Some(&gio::ThemedIcon::new("view-grid-symbolic")));
            tabs.set_page_pinned(&page, true);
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
        let loupe = Loupe::new(self);
        self.loupes.replace(vec![loupe.clone()]);
        self.loupe.replace(Some(loupe));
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
        let Some(page) = self.page_of(&grid.page) else {
            return;
        };
        let title = match folder.rsplit_once('/') {
            _ if folder.is_empty() => self.library().map(|l| l.name()).unwrap_or_default(),
            Some((_, name)) => name.to_string(),
            None => folder.to_string(),
        };
        page.set_title(&title);
        self.bring_page(&page);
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
                // While an opening's photos land, their news waits for the answer still on its way,
                // which crosses a host's link whole.
                if window.loading.borrow().is_some() && window.grid().is_some_and(|g| !g.settled())
                {
                    return window.refresh_soon();
                }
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
                window.refresh_unlisted();
            }
        });
        self.soon.replace(Some(id));
    }

    /// Ask again for the photos the loupes, compare and survey show that the grid does not list,
    /// whose answers leave them as they were, so those that changed show it as the grid's do. It
    /// goes with the library's news and as compare shows a photo.
    pub(crate) fn refresh_unlisted(self: &Rc<Self>) {
        let Some(grid) = self.grid() else {
            return;
        };
        let mut items: Vec<Item> = self
            .loupes
            .borrow()
            .iter()
            .filter_map(|l| l.item())
            .collect();
        items.extend(self.compare.borrow().iter().flat_map(|c| c.shown()));
        items.extend(self.survey.borrow().iter().flat_map(|s| s.items()));
        items.retain(|item| grid.store.find(item).is_none());
        if items.is_empty() {
            return;
        }
        let asked = grid.ticket();
        let rels: Vec<String> = items.iter().map(Item::rel).collect();
        self.ask_library(
            "photo",
            move |l| l.photos_at(&rels),
            move |_, photos| {
                for photo in photos.unwrap_or_default() {
                    // A tab whose cell shows it takes the change in and asks for its thumbnail.
                    let item = (items.iter()).find(|i| i.rel() == photo.rel && !i.is_shown());
                    if let Some(item) = item {
                        item.update(photo, asked);
                    }
                }
            },
        );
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
        grid.set_search(query);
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

    /// The photos the loupes and survey show, those compare steps through and those the duplicates
    /// and quality tabs hold, whose items the grid takes as it lists them.
    pub(crate) fn held(&self) -> Vec<Item> {
        let loupes = self.loupes.borrow();
        let mut held: Vec<Item> = loupes.iter().filter_map(|l| l.item()).collect();
        held.extend((self.compare.borrow().as_ref()).map_or_else(Vec::new, |c| c.pool()));
        held.extend((self.survey.borrow().as_ref()).map_or_else(Vec::new, |s| s.items()));
        held.extend((self.groups.borrow().as_ref()).map_or_else(Vec::new, |g| g.items()));
        held.extend((self.quality.borrow().as_ref()).map_or_else(Vec::new, |q| q.items()));
        held
    }

    /// The item of each photo the window's views hold, by its path: those of [`Self::held`], then
    /// the grid's with the partners its closed stacks hide, which win, so a tab takes the one item
    /// the window has for a photo.
    pub(crate) fn shared(&self) -> HashMap<String, Item> {
        let grid: Vec<Item> = self.grid().map(|g| g.items().collect()).unwrap_or_default();
        (self.held().into_iter().chain(self.with_partners(&grid)))
            .map(|i| (i.rel(), i))
            .collect()
    }

    /// A new item for `photo`, which no view holds, marked where it has edits not saved.
    pub(crate) fn item(&self, photo: violetear_core::Photo) -> Item {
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
        photo: violetear_core::Photo,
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
        self.info.set(self.current(), crate::cull::view(self));
        self.sync_edit();
    }

    /// Show the loupe's photo in the Edit pane while the loupe is in front with its preview
    /// decoded, and nothing otherwise, as a RAW, a video or a photo only GDK reads, saying a
    /// video is never edited, and offer the commands as the view in front now allows.
    pub(crate) fn sync_edit(&self) {
        let front = self.front_loupe();
        let shown = front.as_ref().and_then(|l| l.item());
        let video = shown.is_some_and(|i| i.photo().kind == violetear_core::Kind::Video);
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
        let Some(loupe) = self.loupe_for() else {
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

    /// The tab of `page`, wherever it is, or opened in the pane in front where it is not open
    /// yet, right after the grid's where that pane holds the grid.
    pub(crate) fn tab_after_grid(&self, page: &impl IsA<gtk::Widget>) -> Option<adw::TabPage> {
        let grid = self.grid()?;
        if let Some(tab) = self.page_of(page) {
            return Some(tab);
        }
        // A closed tab's page stays in the bin libadwaita held it in until the tab's page object
        // goes, which may outlive the close, as after a drag.
        let held = page.parent().and_downcast::<adw::Bin>();
        if let Some(bin) = held.filter(|b| b.parent().is_none()) {
            bin.set_child(gtk::Widget::NONE);
        }
        let tabs = self.tabs();
        let beside = (self.page_of(&grid.page)).filter(|g| self.view_of(g).as_ref() == Some(&tabs));
        Some(match beside {
            Some(grid) => tabs.insert(page, tabs.page_position(&grid) + 1),
            None => tabs.append(page),
        })
    }

    /// Bring `tab` to the front and give its page the keyboard.
    fn select_tab(&self, tab: &adw::TabPage) {
        self.bring_page(tab);
        // At once, as libadwaita gives the keyboard to the first widget of the page that takes it,
        // and again as the tab comes back where another came in front before the idle below.
        tab.child().grab_focus();
        // And on idle, as a double-click's cell or a click on the key's way may take the keyboard
        // back after it.
        focus_later(tab);
    }

    /// Title each loupe's tab after its photo, with the icon of its kind, and show the photo of
    /// the one in front in the Info pane.
    pub(crate) fn loupe_moved(&self) {
        for loupe in self.loupes.borrow().iter() {
            let (Some(item), Some(page)) = (loupe.item(), self.page_of(&loupe.page)) else {
                continue;
            };
            let rel = item.rel();
            page.set_title(rel.rsplit('/').next().unwrap_or(&rel));
            page.set_tooltip(&rel);
            let icon = crate::badges::kind_icon(Some(item.photo().kind));
            page.set_icon(Some(&gio::ThemedIcon::new(icon)));
        }
        let Some(item) = self.loupe().and_then(|l| l.item()) else {
            return;
        };
        // A window with no library is titled after its photo.
        if self.loose.get() {
            self.title.set_title(&item.rel());
            self.window.set_title(Some(&item.rel()));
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
        } else if let Some(page) = self.page_of(&grid.page) {
            self.bring_page(&page);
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
        let Some(grid) = self.grid() else {
            return;
        };
        let Some(page) = self.page_of(&grid.page) else {
            return;
        };
        self.bring_page(&page);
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
        let grid = self.grid();
        if let Some((grid, page)) = grid.and_then(|g| Some((g.clone(), self.page_of(&g.page)?))) {
            self.bring_page(&page);
            grid.find();
        }
    }

    /// Show the search bar with a search by content to type the words of, or Preferences while it
    /// is off.
    pub(crate) fn find_by_content(&self) {
        if content::state(self) == content::State::Off {
            return self.prefs().present(&self.window);
        }
        self.find();
        if let Some(grid) = self.grid() {
            grid.search.set_text("shows:\"\"");
            grid.search.set_position(7);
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

    /// The Edit pane brought to the front has the loupe render for its histogram, and Menu or
    /// Shift+F10 the view in front lets by opens the photo menu, in whichever pane. The panes
    /// themselves have the views follow their tab in front and let go of a closed one (`panes.rs`).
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
        self.root.add_controller(keys);
        crate::trash::connect(self);
        let weak = Rc::downgrade(self);
        self.panes.connect_visible_child_name_notify(move |_| {
            if let Some(loupe) = weak.upgrade().and_then(|w| w.loupe()) {
                loupe.rerender();
            }
        });
    }
}

/// The page of the view `view` holds, if it holds one.
pub(crate) fn page_of<T, P: IsA<gtk::Widget>>(
    view: &std::cell::RefCell<Option<Rc<T>>>,
    page: impl Fn(&T) -> &P,
) -> Option<gtk::Widget> {
    view.borrow().as_ref().map(|v| page(v).clone().upcast())
}
