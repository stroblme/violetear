//! How the window's views work together: the Folders pane picks what the grid shows, the grid
//! opens the loupe, and the Info pane and the culling keys act on [`Window::current`], the
//! loupe's photo while it is in front and the grid's selection otherwise.

use crate::grid::Grid;
use crate::item::Item;
use crate::loupe::Loupe;
use crate::window::{Window, name_of};
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::Library;
use gtk::{gio, glib};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// How long a burst of the library's news gathers before the views ask again, so a walk's
/// thousands of changes cost a query every so often rather than one each.
const SETTLE: Duration = Duration::from_millis(200);

impl Window {
    pub fn library(&self) -> Option<Arc<Library>> {
        self.library.borrow().clone()
    }

    pub fn grid(&self) -> Option<Rc<Grid>> {
        self.grid.borrow().clone()
    }

    pub(crate) fn loupe(&self) -> Option<Rc<Loupe>> {
        self.loupe.borrow().clone()
    }

    /// The loupe, while it is the tab in front.
    fn front_loupe(&self) -> Option<Rc<Loupe>> {
        let front = self.tabs.selected_page().map(|page| page.child());
        self.loupe()
            .filter(|l| front.as_ref() == Some(l.page.upcast_ref()))
    }

    /// Put the grid of the library at `root` in the tabs, in place of the last library's grid
    /// and loupe, and list its folders.
    pub(crate) fn show_library(self: &Rc<Self>, root: &Path, name: &str) {
        let grid = self.grid.take().map(|g| g.page.clone().upcast());
        let loupe = self.loupe.take().map(|l| l.page.clone().upcast());
        for page in [grid, loupe]
            .into_iter()
            .flatten()
            .filter_map(|child: gtk::Widget| child.parent().map(|_| self.tabs.page(&child)))
        {
            self.tabs.set_page_pinned(&page, false);
            self.tabs.close_page(&page);
        }
        let grid = Grid::new(self, root);
        // Pinned, an icon at the start of the bar with no close button: a library always has it.
        let page = self.tabs.append(&grid.page);
        page.set_icon(Some(&gio::ThemedIcon::new("view-grid-symbolic")));
        self.tabs.set_page_pinned(&page, true);
        self.grid.replace(Some(grid.clone()));
        self.loupe.replace(Some(Loupe::new(self, root)));
        self.folders.open(self, name);
        self.show_folder("");
        grid.refresh();
        self.refresh_folders();
        grid.view.grab_focus();
    }

    /// Show the photos of `folder`, and of the folders below it, in the grid, brought to the
    /// front.
    pub(crate) fn show_folder(&self, folder: &str) {
        let Some(grid) = self.grid() else {
            return;
        };
        grid.set_folder(folder);
        let page = self.tabs.page(&grid.page);
        let title = match folder.rsplit_once('/') {
            _ if folder.is_empty() => self
                .library()
                .map(|l| name_of(l.root()))
                .unwrap_or_default(),
            Some((_, name)) => name.to_string(),
            None => folder.to_string(),
        };
        page.set_title(&title);
        self.tabs.set_selected_page(&page);
    }

    /// Ask the library again for the grid and the folders, once a burst of its news has
    /// gathered for [`SETTLE`].
    pub(crate) fn refresh_soon(self: &Rc<Self>) {
        if self.soon.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(window) = weak.upgrade() {
                window.soon.take();
                window.refresh_folders();
                if let Some(grid) = window.grid() {
                    grid.refresh();
                }
            }
        });
        self.soon.replace(Some(id));
    }

    /// Read the library's folders on a worker and show them in the Folders pane.
    fn refresh_folders(self: &Rc<Self>) {
        let Some(library) = self.library() else {
            return;
        };
        let (weak, nth) = (Rc::downgrade(self), self.opened.get());
        glib::spawn_future_local(async move {
            let folders = off_thread("folders", move || library.folders()).await;
            let Some(window) = weak.upgrade().filter(|w| w.opened.get() == nth) else {
                return;
            };
            match folders {
                Some(Ok(folders)) => window.folders.set(&folders),
                Some(Err(e)) => window.toast(&format!("Cannot list the folders: {e}")),
                None => {}
            }
        });
    }

    /// The photos the Info pane shows and the culling keys act on: the loupe's while it is in
    /// front, the grid's selection otherwise.
    pub fn current(&self) -> Vec<Item> {
        if let Some(loupe) = self.front_loupe() {
            return loupe.item().into_iter().collect();
        }
        self.grid().map(|grid| grid.selected()).unwrap_or_default()
    }

    /// Show the current photos in the Info pane, and the loupe's in the Edit pane while it is in
    /// front.
    pub(crate) fn sync_info(&self) {
        self.info.set(self.current());
        self.sync_edit();
    }

    /// Show the loupe's photo in the Edit pane while the loupe is in front with its preview
    /// decoded, and nothing otherwise, as a RAW, a video or a photo only GDK reads.
    pub(crate) fn sync_edit(&self) {
        let loupe = self.front_loupe().filter(|l| l.pixels().is_some());
        self.edit.show(loupe.and_then(|l| l.item()));
    }

    /// Open the loupe on the grid's photo at `position`, in the one tab it reuses, right after
    /// the grid's.
    pub(crate) fn open_loupe(self: &Rc<Self>, position: u32) {
        let (Some(grid), Some(loupe)) = (self.grid(), self.loupe()) else {
            return;
        };
        let Some(item) = grid.store.item(position).and_downcast::<Item>() else {
            return;
        };
        let page = match loupe.page.parent() {
            Some(_) => self.tabs.page(&loupe.page),
            None => self.tabs.insert(
                &loupe.page,
                self.tabs.page_position(&self.tabs.page(&grid.page)) + 1,
            ),
        };
        page.set_icon(Some(&gio::ThemedIcon::new("image-x-generic-symbolic")));
        loupe.show(&item);
        self.tabs.set_selected_page(&page);
        // On idle, as a double-click's cell takes the keyboard back after it activates.
        let page = loupe.page.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(page) = page.upgrade() {
                page.grab_focus();
            }
        });
        self.loupe_moved();
    }

    /// Title the loupe's tab after its photo and show it in the Info pane.
    pub(crate) fn loupe_moved(&self) {
        let Some((loupe, item)) = self.loupe().and_then(|l| Some((l.clone(), l.item()?))) else {
            return;
        };
        if loupe.page.parent().is_some() {
            let rel = item.rel();
            let page = self.tabs.page(&loupe.page);
            page.set_title(rel.rsplit('/').next().unwrap_or(&rel));
            page.set_tooltip(&rel);
        }
        self.sync_info();
    }

    /// Bring the grid back to the front with the loupe's photo selected in it.
    pub(crate) fn back_to_grid(&self) {
        let Some(grid) = self.grid() else {
            return;
        };
        self.tabs.set_selected_page(&self.tabs.page(&grid.page));
        if let Some(item) = self.loupe().and_then(|l| l.item()) {
            grid.select(&item);
        }
        grid.view.grab_focus();
    }

    /// Put the keyboard in the grid's search, the grid brought to the front.
    pub(crate) fn find(&self) {
        if let Some(grid) = self.grid() {
            self.tabs.set_selected_page(&self.tabs.page(&grid.page));
            grid.search.grab_focus();
        }
    }

    /// The Info pane follows the tab in front, a closed loupe lets go of what it decoded, and
    /// the Edit pane brought to the front has the loupe render for its histogram.
    pub(crate) fn connect_tabs(self: &Rc<Self>) {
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
        });
    }
}
