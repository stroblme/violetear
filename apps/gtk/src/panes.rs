//! Split panes, after accent's `panes.rs`: each pane an `AdwTabBar` over an `AdwTabView`, nested
//! in `GtkPaned`s under the main column's bin. The widget tree is the layout, so a split replaces
//! a pane with a paned holding it and the new one, and a pane whose last tab goes takes it back.
//!
//! The pane in front is the one the keyboard was last in, and [`Window::tabs`] is its tab view, so
//! [`Window::front`] and [`Window::current`] read its tab in front (`views.rs`). A tab moves to
//! another pane by Split and Move Tab, or dragged onto another pane's bar, its middle, or an edge,
//! which splits the pane there, and a tab let go outside every window moves to a window of its
//! own where it can (`Window::move_apart`), as one let go in another window opens its photo there
//! (`Window::take_in`). The loupe may be open once in each pane, so two show
//! two photos side by side, while every other view is one tab of the window.

use crate::loupe::Loupe;
use crate::shell::rel_in;
use crate::views::page_of;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib, graphene};
use std::path::PathBuf;
use std::rc::Rc;

/// The class the drop hint is painted with (`css`).
const ZONE: &str = "violetear-drop-zone";
/// The share of a pane's width or height an edge's drop zone takes, which leaves the middle easy
/// to aim at.
const EDGE: f64 = 0.25;

/// Which side of a pane a new pane goes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

/// Where in a pane a tab was let go: an edge splits it, the middle takes the tab as it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    Here,
    Split(Side),
}

/// The zone a pointer at `(x, y)` is in, for a pane of `w` by `h`, the nearest edge taking a
/// corner.
pub fn zone(x: f64, y: f64, w: f64, h: f64) -> Zone {
    if w <= 0.0 || h <= 0.0 {
        return Zone::Here;
    }
    let edges = [
        (x / w, Side::Left),
        ((w - x) / w, Side::Right),
        (y / h, Side::Up),
        ((h - y) / h, Side::Down),
    ];
    let nearest =
        (edges.into_iter()).reduce(|best, edge| if edge.0 < best.0 { edge } else { best });
    match nearest {
        Some((share, side)) if share < EDGE => Zone::Split(side),
        _ => Zone::Here,
    }
}

/// How a split arranges the two panes: the paned's orientation, and whether the new pane takes
/// its start.
fn arrange(side: Side) -> (gtk::Orientation, bool) {
    match side {
        Side::Left => (gtk::Orientation::Horizontal, true),
        Side::Right => (gtk::Orientation::Horizontal, false),
        Side::Up => (gtk::Orientation::Vertical, true),
        Side::Down => (gtk::Orientation::Vertical, false),
    }
}

/// The nearest of `others` on `side` of `from`, as an index: one beyond the facing edge that
/// overlaps `from` across, the one facing more of it among equals.
pub fn neighbour(from: graphene::Rect, others: &[graphene::Rect], side: Side) -> Option<usize> {
    if from.width() <= 0.0 || from.height() <= 0.0 {
        return None;
    }
    let (horizontal, forward) = match side {
        Side::Left => (true, false),
        Side::Right => (true, true),
        Side::Up => (false, false),
        Side::Down => (false, true),
    };
    let across = |r: &graphene::Rect| match horizontal {
        true => (r.y(), r.y() + r.height()),
        false => (r.x(), r.x() + r.width()),
    };
    // With the axis turned the way `side` points, the near end is the smaller of the two.
    let ends = |r: &graphene::Rect| {
        let (a, b) = match horizontal {
            true => (r.x(), r.x() + r.width()),
            false => (r.y(), r.y() + r.height()),
        };
        match forward {
            true => (a, b),
            false => (-b, -a),
        }
    };
    let far = ends(&from).1;
    let (lo, hi) = across(&from);
    (others.iter().enumerate())
        .filter(|(_, r)| r.width() > 0.0 && r.height() > 0.0)
        .filter_map(|(i, r)| {
            let near = ends(r).0;
            let (a, b) = across(r);
            let overlap = hi.min(b) - lo.max(a);
            (near >= far && overlap > 0.0).then_some((i, near, overlap))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)))
        .map(|(i, _, _)| i)
}

/// One pane: its tab bar over its tab view, and the sheet that shows where a dragged tab would
/// land.
pub struct Pane {
    /// The bar and the tabs, which the paneds hold.
    column: gtk::Box,
    pub bar: adw::TabBar,
    pub tabs: adw::TabView,
    overlay: gtk::Overlay,
    /// Over the tabs, taking drags only while one is under way, so clicks reach the photos.
    hint: gtk::Box,
    shade: gtk::Box,
    drop: gtk::DropTarget,
}

impl Pane {
    fn new(menu: &gtk::gio::Menu) -> Rc<Pane> {
        let tabs = adw::TabView::builder().hexpand(true).vexpand(true).build();
        tabs.set_menu_model(Some(menu));
        let bar = adw::TabBar::builder().view(&tabs).autohide(false).build();
        bar.add_css_class("inline");
        // Faded with the rest of the chrome in focus mode (`fade.rs`).
        bar.add_css_class("chrome-fade");
        let shade = gtk::Box::builder()
            .hexpand(true)
            .vexpand(true)
            .visible(false)
            .css_classes([ZONE])
            .build();
        let hint = gtk::Box::new(gtk::Orientation::Vertical, 0);
        hint.append(&shade);
        // Mapped from the start and only untargetable until a drag, as a widget shown mid-drag
        // is picked by no backend before it is laid out (accent's finding on Wayland).
        hint.set_can_target(false);
        let drop = gtk::DropTarget::new(adw::TabPage::static_type(), gdk::DragAction::MOVE);
        hint.add_controller(drop.clone());
        let overlay = gtk::Overlay::builder()
            .child(&tabs)
            .hexpand(true)
            .vexpand(true)
            .build();
        overlay.add_overlay(&hint);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&bar);
        column.append(&overlay);
        Rc::new(Pane {
            column,
            bar,
            tabs,
            overlay,
            hint,
            shade,
            drop,
        })
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.column.upcast_ref()
    }

    /// This pane's pages, in the bar's order.
    pub fn pages(&self) -> Vec<adw::TabPage> {
        let pages = self.tabs.pages();
        (0..pages.n_items())
            .filter_map(|i| pages.item(i).and_downcast::<adw::TabPage>())
            .collect()
    }

    /// The page of `child`, where it is one of this pane's.
    fn page_of(&self, child: &gtk::Widget) -> Option<adw::TabPage> {
        self.pages().into_iter().find(|p| p.child() == *child)
    }

    /// Forget the press a tab was dragged out of the bar with. Its release went to the drag, so
    /// the bar would take the next press for the same one and drag nothing. GTK's own drag source
    /// lets go of it as its drag begins, which libadwaita's bar does not.
    fn forget_press(&self) {
        let mut todo = vec![self.bar.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = todo.pop() {
            let all = widget.observe_controllers();
            let drags = (0..all.n_items()).filter_map(|i| all.item(i));
            for drag in drags.filter_map(|c| c.downcast::<gtk::GestureDrag>().ok()) {
                drag.reset();
            }
            todo.extend(std::iter::successors(widget.first_child(), |c| {
                c.next_sibling()
            }));
        }
    }

    /// Let drags land on the sheet while one is under way, and nothing otherwise.
    fn set_drop_active(&self, on: bool) {
        self.hint.set_can_target(on);
        if !on {
            self.show_zone(None);
        }
    }

    /// Light up the part of the pane a drop would land in, or nothing.
    fn show_zone(&self, zone: Option<Zone>) {
        let Some(zone) = zone else {
            return self.shade.set_visible(false);
        };
        let (w, h) = (self.overlay.width(), self.overlay.height());
        let (start, end, top, bottom) = match zone {
            Zone::Here => (0, 0, 0, 0),
            Zone::Split(Side::Left) => (0, w / 2, 0, 0),
            Zone::Split(Side::Right) => (w / 2, 0, 0, 0),
            Zone::Split(Side::Up) => (0, 0, 0, h / 2),
            Zone::Split(Side::Down) => (0, 0, h / 2, 0),
        };
        self.shade.set_margin_start(start);
        self.shade.set_margin_end(end);
        self.shade.set_margin_top(top);
        self.shade.set_margin_bottom(bottom);
        self.shade.set_visible(true);
    }
}

/// Split `pane` with `new` on `side`, in a paned that takes `pane`'s place with its divider in
/// the middle.
fn split(pane: &Pane, new: &Pane, side: Side) {
    let Some(parent) = pane.column.parent() else {
        return;
    };
    let (orientation, new_first) = arrange(side);
    let extent = match orientation {
        gtk::Orientation::Vertical => pane.column.height(),
        _ => pane.column.width(),
    };
    let paned = gtk::Paned::builder()
        .orientation(orientation)
        .shrink_start_child(false)
        .shrink_end_child(false)
        .position(extent / 2)
        .build();
    // The paned goes in first, which unparents the old column, then both columns into it.
    replace(&parent, pane.widget(), paned.upcast_ref());
    let (first, second) = match new_first {
        true => (new.widget(), pane.widget()),
        false => (pane.widget(), new.widget()),
    };
    paned.set_start_child(Some(first));
    paned.set_end_child(Some(second));
}

/// Take `pane` out of the tree, its neighbour taking the place of the two.
fn detach(pane: &Pane) {
    let Some(paned) = pane.column.parent().and_downcast::<gtk::Paned>() else {
        return;
    };
    let sibling = match paned.start_child().as_ref() == Some(pane.widget()) {
        true => paned.end_child(),
        false => paned.start_child(),
    };
    let (Some(sibling), Some(grandparent)) = (sibling, paned.parent()) else {
        return;
    };
    // A paned losing the child it had the keyboard in looks for it among its own and warns, so
    // the keyboard is let go while the tree changes and given back to a widget still in it.
    let root = pane.column.root();
    let held = (root.as_ref().and_then(|root| root.focus())).filter(|w| w.is_ancestor(&paned));
    if let (Some(root), Some(_)) = (&root, &held) {
        root.set_focus(gtk::Widget::NONE);
    }
    paned.set_start_child(gtk::Widget::NONE);
    paned.set_end_child(gtk::Widget::NONE);
    replace(&grandparent, paned.upcast_ref(), &sibling);
    if let Some(widget) = held.filter(|w| w.root().is_some()) {
        widget.grab_focus();
    }
}

/// Swap `old`, a child of `parent`, the bin at the tree's root or a paned, for `new`.
fn replace(parent: &gtk::Widget, old: &gtk::Widget, new: &gtk::Widget) {
    if let Some(bin) = parent.downcast_ref::<adw::Bin>() {
        bin.set_child(Some(new));
    } else if let Some(paned) = parent.downcast_ref::<gtk::Paned>() {
        match paned.start_child().as_ref() == Some(old) {
            true => paned.set_start_child(Some(new)),
            false => paned.set_end_child(Some(new)),
        }
    }
}

/// Where `page` goes at the end of `tabs`: after its pinned tabs where it is pinned, as the grid's
/// is, since libadwaita keeps a pinned tab among them.
fn end_of(tabs: &adw::TabView, page: &adw::TabPage) -> i32 {
    match page.is_pinned() {
        true => tabs.n_pinned_pages(),
        false => tabs.n_pages(),
    }
}

/// Give `page` the keyboard on idle, unless another tab has come in front of it by then, as a busy
/// machine may take a while to get there.
pub(crate) fn focus_later(page: &adw::TabPage) {
    let page = page.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(page) = page.upgrade().filter(|p| p.is_selected()) {
            page.child().grab_focus();
        }
    });
}

/// The tab menu: Split and Move Tab, each to a side, and Move to New Window.
fn tab_menu() -> gtk::gio::Menu {
    let sides = |prefix: &str, title: &str| {
        let submenu = gtk::gio::Menu::new();
        for side in ["left", "right", "up", "down"] {
            let action = format!("win.{prefix}-{side}");
            let label = crate::actions::label_of(&action);
            let label = label.strip_prefix(title).map_or(label, str::trim_start);
            submenu.append(Some(label), Some(&action));
        }
        submenu
    };
    let menu = gtk::gio::Menu::new();
    menu.append_submenu(Some("Split"), &sides("split", "Split"));
    menu.append_submenu(Some("Move Tab"), &sides("move-tab", "Move Tab"));
    let apart = "win.move-to-new-window";
    menu.append(Some(crate::actions::label_of(apart)), Some(apart));
    menu
}

/// The panes' CSS: the drop hint in the accent colour, and the tab in front of a pane the
/// keyboard is not in drawn as an outline, as accent's are.
pub fn css() -> &'static str {
    ".violetear-drop-zone { background-color: var(--accent-bg-color); opacity: 0.3; } \
     tabbar.violetear-idle-pane tabbox:not(.single-tab) tab:selected:not(:hover) { \
       background-color: transparent; \
       box-shadow: inset 0 0 0 1px color-mix(in srgb, currentColor 25%, transparent); }"
}

impl Window {
    /// The main column's first pane, under `root`, which a window always keeps.
    pub(crate) fn first_pane(root: &adw::Bin) -> Rc<Pane> {
        let pane = Pane::new(&tab_menu());
        root.set_child(Some(pane.widget()));
        pane
    }

    /// The tab view of the pane in front.
    pub(crate) fn tabs(&self) -> adw::TabView {
        self.active.borrow().tabs.clone()
    }

    /// The pane holding the page `page`.
    fn pane_of(&self, page: &adw::TabPage) -> Option<Rc<Pane>> {
        let panes = self.splits.borrow();
        panes.iter().find(|p| p.pages().contains(page)).cloned()
    }

    /// The tab of `child`, in whichever pane holds it.
    pub(crate) fn page_of(&self, child: &impl IsA<gtk::Widget>) -> Option<adw::TabPage> {
        let child = child.upcast_ref();
        self.splits.borrow().iter().find_map(|p| p.page_of(child))
    }

    /// The tab view holding `page`.
    pub(crate) fn view_of(&self, page: &adw::TabPage) -> Option<adw::TabView> {
        self.pane_of(page).map(|p| p.tabs.clone())
    }

    /// Bring the tab `page` to the front of its pane and make that pane the one in front.
    pub(crate) fn bring_page(&self, page: &adw::TabPage) {
        if let Some(pane) = self.pane_of(page) {
            pane.tabs.set_selected_page(page);
            self.set_active(&pane);
        }
    }

    /// Bring the tab of `child` to the front of its pane, as [`Self::bring_page`] does.
    pub(crate) fn bring_child(&self, child: &impl IsA<gtk::Widget>) {
        if let Some(page) = self.page_of(child) {
            self.bring_page(&page);
        }
    }

    /// Close the tab of `child`, wherever it is.
    pub(crate) fn close_tab(&self, child: &impl IsA<gtk::Widget>) {
        if let Some(page) = self.page_of(child)
            && let Some(tabs) = self.view_of(&page)
        {
            tabs.close_page(&page);
        }
    }

    /// The bars of every pane, which focus mode fades.
    pub(crate) fn bars(&self) -> Vec<gtk::Widget> {
        (self.splits.borrow().iter())
            .map(|p| p.bar.clone().upcast())
            .collect()
    }

    /// Make `pane` the one in front, the tab in front of every other drawn as an outline, and
    /// have the views follow its tab in front.
    pub(crate) fn set_active(&self, pane: &Rc<Pane>) {
        if Rc::ptr_eq(&self.active.borrow(), pane) {
            return;
        }
        self.active.replace(pane.clone());
        for each in self.splits.borrow().iter() {
            let idle = !Rc::ptr_eq(each, pane);
            crate::tile::set_class(&each.bar, "violetear-idle-pane", idle);
        }
        self.front_changed();
    }

    /// Follow the tab in front of the pane in front: the loupe it shows is the one the Edit pane
    /// and the keys reach, and the Info pane, the Folders pane and the commands follow.
    pub(crate) fn front_changed(&self) {
        // Rendered again, as a loupe behind another may have missed the edits made in front.
        if let Some(loupe) = self.front_loupe_page() {
            loupe.rerender();
            self.loupe.replace(Some(loupe));
        }
        if let Some(survey) = self.survey.borrow().clone() {
            survey.follow();
        }
        if let Some(groups) = self.groups.borrow().clone() {
            groups.follow();
        }
        if let Some(quality) = self.quality.borrow().clone() {
            quality.follow();
        }
        self.sync_info();
        self.sync_tree();
    }

    /// The loupe whose page is in front of the pane in front.
    pub(crate) fn front_loupe_page(&self) -> Option<Rc<Loupe>> {
        let front = self.tabs().selected_page()?.child();
        let loupes = self.loupes.borrow();
        loupes
            .iter()
            .find(|l| front == *l.page.upcast_ref::<gtk::Widget>())
            .cloned()
    }

    /// The loupe a photo opens in: the one of the pane in front, else the one last in front.
    pub(crate) fn loupe_for(&self) -> Option<Rc<Loupe>> {
        let pane = self.active.borrow().clone();
        let loupes = self.loupes.borrow();
        let own = loupes
            .iter()
            .find(|l| pane.page_of(l.page.upcast_ref()).is_some());
        own.cloned().or_else(|| self.loupe.borrow().clone())
    }

    /// Show the bars as accent's: hidden only while the window has one pane holding one tab.
    fn sync_bars(&self) {
        let panes = self.splits.borrow();
        for pane in panes.iter() {
            pane.bar
                .set_visible(panes.len() > 1 || pane.tabs.n_pages() > 1);
        }
        let empty = panes.iter().all(|p| p.tabs.n_pages() == 0);
        self.column
            .set_visible_child_name(if empty { "empty" } else { "tabs" });
    }

    /// A new pane beside `at`, on `side`, made the one in front. The caller fills it, as nothing
    /// closes a pane that never had a tab.
    fn new_pane(self: &Rc<Self>, at: &Rc<Pane>, side: Side) -> Rc<Pane> {
        let pane = Pane::new(&tab_menu());
        self.wire_pane(&pane);
        self.splits.borrow_mut().push(pane.clone());
        split(at, &pane, side);
        self.set_active(&pane);
        pane
    }

    /// Whether a tab is on its way between tab views, dragged or transferred.
    fn transferring(&self) -> bool {
        (self.splits.borrow().iter()).any(|p| p.tabs.is_transferring_page())
    }

    /// Close the panes left with no tab.
    fn close_empty(&self) {
        let empty: Vec<Rc<Pane>> = (self.splits.borrow().iter())
            .filter(|p| p.tabs.n_pages() == 0)
            .cloned()
            .collect();
        for pane in empty {
            self.close_pane(&pane);
        }
    }

    /// Take `pane` out of the window, unless it is the last.
    fn close_pane(&self, pane: &Rc<Pane>) {
        if self.splits.borrow().len() <= 1 {
            return;
        }
        detach(pane);
        self.splits.borrow_mut().retain(|p| !Rc::ptr_eq(p, pane));
        if Rc::ptr_eq(&self.active.borrow(), pane) {
            let first = self.splits.borrow().first().cloned();
            if let Some(first) = first {
                self.set_active(&first);
            }
        }
        self.sync_bars();
    }

    /// Give the keyboard to the tab in front of `pane`, on idle, once a tab moved there is laid
    /// out.
    fn focus_pane(&self, pane: &Rc<Pane>) {
        if let Some(page) = pane.tabs.selected_page() {
            focus_later(&page);
        }
    }

    /// The page a tab command acts on: the one whose menu is open, else the tab in front.
    pub(crate) fn tab_asked(&self) -> Option<adw::TabPage> {
        self.menu_page
            .borrow()
            .clone()
            .or_else(|| self.tabs().selected_page())
    }

    /// Split Right and its siblings: the tab asked for moves into a pane of its own on `side`,
    /// unless it is its pane's only one, and a loupe opens its photo in a second loupe there
    /// instead, so two loupes show two photos side by side.
    pub(crate) fn split_tab(self: &Rc<Self>, side: Side) {
        let Some(page) = self.tab_asked() else {
            return;
        };
        let Some(from) = self.pane_of(&page) else {
            return;
        };
        if let Some(item) = self.loupe_of(&page).and_then(|l| l.item()) {
            let pane = self.new_pane(&from, side);
            self.loupe_in(&pane).show(&item);
            self.loupe_moved();
            return self.focus_pane(&pane);
        }
        self.split_off(&from, side, &page);
    }

    /// The loupe whose tab `page` is.
    fn loupe_of(&self, page: &adw::TabPage) -> Option<Rc<Loupe>> {
        let loupes = self.loupes.borrow();
        let shown = |l: &&Rc<Loupe>| page.child() == *l.page.upcast_ref::<gtk::Widget>();
        loupes.iter().find(shown).cloned()
    }

    /// The loupe of `pane`, made the one in front, one with no tab or a new one opened there
    /// where it holds none.
    fn loupe_in(self: &Rc<Self>, pane: &Rc<Pane>) -> Rc<Loupe> {
        self.set_active(pane);
        let loupes = self.loupes.borrow().clone();
        let own = (loupes.iter()).find(|l| pane.page_of(l.page.upcast_ref()).is_some());
        let free = || loupes.iter().find(|l| self.page_of(&l.page).is_none());
        let loupe = own.or_else(free).cloned().unwrap_or_else(|| {
            let loupe = Loupe::new(self);
            self.loupes.borrow_mut().push(loupe.clone());
            loupe
        });
        self.tab_after_grid(&loupe.page);
        self.loupe.replace(Some(loupe.clone()));
        loupe
    }

    /// Move `page` from its pane into a new one beside `at` on `side`.
    fn split_off(self: &Rc<Self>, at: &Rc<Pane>, side: Side, page: &adw::TabPage) {
        let Some(from) = self.pane_of(page) else {
            return;
        };
        if Rc::ptr_eq(&from, at) && at.tabs.n_pages() <= 1 {
            return self.toast("This pane has only one tab");
        }
        let pane = self.new_pane(at, side);
        from.tabs.transfer_page(page, &pane.tabs, 0);
        self.front_changed();
        self.focus_pane(&pane);
    }

    /// Move Tab: the tab asked for moves into the pane on `side`, or a new one split off there
    /// where there is none, taking the keyboard along.
    pub(crate) fn move_tab(self: &Rc<Self>, side: Side) {
        let Some(page) = self.tab_asked() else {
            return;
        };
        let Some(from) = self.pane_of(&page) else {
            return;
        };
        let panes = self.splits.borrow().clone();
        let window = self.window.clone().upcast::<gtk::Widget>();
        let rects: Vec<graphene::Rect> = (panes.iter())
            .map(|p| (p.widget().compute_bounds(&window)).unwrap_or_else(graphene::Rect::zero))
            .collect();
        let at = panes.iter().position(|p| Rc::ptr_eq(p, &from));
        let Some(to) = at.and_then(|at| neighbour(rects[at], &rects, side)) else {
            return self.split_off(&from, side, &page);
        };
        let to = &panes[to];
        from.tabs
            .transfer_page(&page, &to.tabs, end_of(&to.tabs, &page));
        to.tabs.set_selected_page(&page);
        self.set_active(to);
        self.focus_pane(to);
    }

    /// Close Tabs in Pane: every tab of the pane in front but the grid's, which the pane keeps.
    pub(crate) fn close_pane_tabs(&self) {
        let pane = self.active.borrow().clone();
        for page in pane.pages().iter().filter(|p| !p.is_pinned()) {
            pane.tabs.close_page(page);
        }
    }

    /// Hear what each pane's tab view says: its tab in front, which the views follow, a tab
    /// closed, which lets go of what it showed, a tab dragged onto it or out of every window,
    /// its tab menu and the shells' close.
    pub(crate) fn wire_pane(self: &Rc<Self>, pane: &Rc<Pane>) {
        let (weak, held) = (Rc::downgrade(self), Rc::downgrade(pane));
        pane.tabs.connect_selected_page_notify(move |_| {
            let (Some(window), Some(pane)) = (weak.upgrade(), held.upgrade()) else {
                return;
            };
            // A tab come to the front of a pane the keyboard is not in leaves the pane in front
            // where it is.
            let focus = gtk::prelude::GtkWindowExt::focus(&window.window);
            let gone = focus.as_ref().is_some_and(|f| f.root().is_none());
            let elsewhere =
                focus.is_some_and(|f| f.is_ancestor(&window.root) && !f.is_ancestor(pane.widget()));
            if !elsewhere {
                window.set_active(&pane);
            }
            // The grid has just let go of the cell the keyboard was on, which libadwaita leaves at that
            // and GTK would answer with the window's first button.
            if gone && let Some(page) = pane.tabs.selected_page() {
                page.child().grab_focus();
            }
            if Rc::ptr_eq(&window.active.borrow(), &pane) {
                window.front_changed();
            }
        });
        // The keyboard going into a pane, by a click or a key, brings it to the front.
        let focus = gtk::EventControllerFocus::new();
        let (weak, held) = (Rc::downgrade(self), Rc::downgrade(pane));
        focus.connect_enter(move |_| {
            if let (Some(window), Some(pane)) = (weak.upgrade(), held.upgrade()) {
                window.set_active(&pane);
            }
        });
        pane.column.add_controller(focus);
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, held) = (Rc::downgrade(self), Rc::downgrade(pane));
        click.connect_pressed(move |_, _, _, _| {
            if let (Some(window), Some(pane)) = (weak.upgrade(), held.upgrade()) {
                window.set_active(&pane);
            }
        });
        pane.column.add_controller(click);
        let weak = Rc::downgrade(self);
        pane.tabs.connect_n_pages_notify(move |_| {
            if let Some(window) = weak.upgrade() {
                window.sync_bars();
            }
        });
        // A page detached is closed or on its way to another pane, which `transfer_page` does
        // through a detach too, and a dragged one is in no pane until the drag ends, so a view
        // lets go of what it shows only once its page is in no pane with no transfer under way,
        // and an empty pane closes then, both on idle.
        let weak = Rc::downgrade(self);
        pane.tabs.connect_page_detached(move |_, page, _| {
            // Held weakly, as a view let go of before the idle is gone with its page.
            let (weak, child) = (weak.clone(), page.child().downgrade());
            glib::idle_add_local_once(move || {
                let Some(window) = weak.upgrade().filter(|w| !w.transferring()) else {
                    return;
                };
                // In no window's, as a drop in another may land before this runs.
                let gone = |c: &gtk::Widget| c.ancestor(adw::TabView::static_type()).is_none();
                if let Some(child) = child.upgrade().filter(gone) {
                    window.closed(&child);
                }
                window.close_empty();
                // A window with no library goes with its loupe, as it holds nothing else.
                let empty = window.splits.borrow().iter().all(|p| p.tabs.n_pages() == 0);
                if empty && window.loose.get() {
                    window.window.close();
                }
            });
        });
        let weak = Rc::downgrade(self);
        pane.tabs
            .connect_close_page(move |tabs, page| match weak.upgrade() {
                Some(window) => match crate::camera::close_page(&window, tabs, page) {
                    glib::Propagation::Proceed => crate::terminal::close_page(&window, page),
                    asked => asked,
                },
                None => glib::Propagation::Proceed,
            });
        let weak = Rc::downgrade(self);
        pane.tabs.connect_setup_menu(move |_, page| {
            if let Some(window) = weak.upgrade() {
                window.menu_page.replace(page.cloned());
            }
        });
        let weak = Rc::downgrade(self);
        pane.tabs.connect_is_transferring_page_notify(move |tabs| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            for pane in window.splits.borrow().iter() {
                pane.set_drop_active(tabs.is_transferring_page());
            }
            // The pane a tab was dragged out of, once it has landed elsewhere, and where it was
            // let go, which a drop on another window's pane leaves behind here.
            if !tabs.is_transferring_page() {
                window.landing.take();
                window.apart.set(false);
                let weak = Rc::downgrade(&window);
                glib::idle_add_local_once(move || {
                    if let Some(window) = weak.upgrade().filter(|w| !w.transferring()) {
                        window.close_empty();
                        for pane in window.splits.borrow().iter() {
                            pane.forget_press();
                        }
                    }
                });
            }
        });
        // A tab let go outside every tab bar: on a drop zone of any window, where it lands, else
        // back where it came from, and on into a window of its own once it is there where it was
        // let go outside every window.
        let weak = Rc::downgrade(self);
        pane.tabs.connect_create_window(move |view| {
            let window = weak.upgrade()?;
            if let Some(tabs) = window.shell.landing() {
                return Some(tabs);
            }
            if !window.shell.pointer_inside() {
                window.apart.set(true);
            }
            Some(view.clone())
        });
        let (weak, held) = (Rc::downgrade(self), Rc::downgrade(pane));
        pane.tabs.connect_page_attached(move |_, page, _| {
            if let (Some(window), Some(pane)) = (weak.upgrade(), held.upgrade()) {
                window.landed(&pane, page);
            }
        });
        self.wire_drops(pane);
    }

    /// The drop zones: the part of the pane a tab dragged over would land in lights up, and a
    /// drop is noted for `create-window`, which asks where the tab goes.
    fn wire_drops(self: &Rc<Self>, pane: &Rc<Pane>) {
        let held = Rc::downgrade(pane);
        pane.drop.connect_motion(move |_, x, y| {
            let Some(pane) = held.upgrade() else {
                return gdk::DragAction::empty();
            };
            let (w, h) = (pane.overlay.width(), pane.overlay.height());
            pane.show_zone(Some(zone(x, y, f64::from(w), f64::from(h))));
            gdk::DragAction::MOVE
        });
        let held = Rc::downgrade(pane);
        pane.drop.connect_leave(move |_| {
            if let Some(pane) = held.upgrade() {
                pane.show_zone(None);
            }
        });
        let (weak, held) = (Rc::downgrade(self), Rc::downgrade(pane));
        pane.drop.connect_drop(move |_, _, x, y| {
            let (Some(window), Some(pane)) = (weak.upgrade(), held.upgrade()) else {
                return false;
            };
            let (w, h) = (pane.overlay.width(), pane.overlay.height());
            let zone = zone(x, y, f64::from(w), f64::from(h));
            for pane in window.splits.borrow().iter() {
                pane.set_drop_active(false);
            }
            // Taken here, and libadwaita, which has let go of the page, asks `create-window` for
            // a view to give it, the one way to hand a dragged page one. A refusal summons it too
            // on X11, while a compositor cancels it, which takes the tab back (accent's finding).
            window.landing.replace(Some((pane, zone)));
            true
        });
    }

    /// Have the start page take a tab let go on it, through the column that holds it, as a page
    /// that goes from the screen under a drop ends the drag a second time.
    pub(crate) fn wire_start(self: &Rc<Self>) {
        let drop = gtk::DropTarget::new(adw::TabPage::static_type(), gdk::DragAction::MOVE);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, _, _, _| {
            let Some(window) = weak.upgrade().filter(|w| w.tabs().n_pages() == 0) else {
                return false;
            };
            let pane = window.active.borrow().clone();
            window.landing.replace(Some((pane, Zone::Here)));
            true
        });
        self.column.add_controller(drop);
    }

    /// Finish a tab's arrival in `pane`: the split or the move to its end a drop on a zone asked
    /// for, the move into a window of its own a drop outside every window asked for, and the photo
    /// of a tab of another window.
    fn landed(self: &Rc<Self>, pane: &Rc<Pane>, page: &adw::TabPage) {
        let landing = self.landing.take();
        let (weak, pane, page) = (Rc::downgrade(self), pane.clone(), page.clone());
        // On idle, as libadwaita is still handling the drag.
        let apart = self.apart.take();
        glib::idle_add_local_once(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let zone = landing.and_then(|(at, zone)| Rc::ptr_eq(&at, &pane).then_some(zone));
            if !window.owns(&page.child()) {
                return window.take_in(&pane, &page, zone.unwrap_or(Zone::Here));
            }
            match zone {
                _ if apart => window.move_apart(&page),
                Some(Zone::Split(side)) => window.split_off(&pane, side, &page),
                Some(Zone::Here) => {
                    pane.tabs.reorder_last(&page);
                    window.set_active(&pane);
                    window.focus_pane(&pane);
                }
                None => {}
            }
        });
    }

    /// Whether `child` is the page of one of this window's views or shells.
    pub(crate) fn owns(&self, child: &gtk::Widget) -> bool {
        self.terminals.shows(child) || self.view_of_child(child)
    }

    /// Whether `child` is the page of one of this window's photo views.
    fn view_of_child(&self, child: &gtk::Widget) -> bool {
        let is = |page: Option<gtk::Widget>| page.as_ref() == Some(child);
        let loupes = self.loupes.borrow();
        loupes
            .iter()
            .any(|l| l.page.upcast_ref::<gtk::Widget>() == child)
            || is(self.grid().map(|g| g.page.clone().upcast()))
            || is(page_of(&self.compare, |c| &c.page))
            || is(page_of(&self.survey, |s| &s.page))
            || is(page_of(&self.groups, |g| &g.page))
            || is(page_of(&self.quality, |q| &q.page))
            || is(page_of(&self.map, |m| &m.page))
            || is(page_of(&self.camera, |c| &c.page))
    }

    /// Open the photo of `page`, a loupe's tab let go on `zone` of `pane` from another window,
    /// here and close the tab there. This window takes a photo its library or its folder holds,
    /// and one with no library any other too, whose folder takes the place of its own unless
    /// edits made there are not saved. Any other tab stays with a toast, as its view is of its
    /// own window's library, and so does a photo whose edits are not saved.
    fn take_in(self: &Rc<Self>, pane: &Rc<Pane>, page: &adw::TabPage, zone: Zone) {
        let Some(owner) = self.shell.owner_of(&page.child()) else {
            return;
        };
        // Back first, as only its own window lets go of what the tab shows.
        let to = owner.tabs();
        pane.tabs.transfer_page(page, &to, end_of(&to, page));
        let stays = |why| {
            owner.window.present();
            owner.toast(why);
        };
        let (library, loose) = (self.library(), self.loose.get());
        let root = library.as_ref().and_then(|l| Some(l.local()?.root()));
        let free = library.is_none() || loose && self.edit.unsaved_count() == 0;
        let Some((path, rel)) = owner.photo_of(page) else {
            return stays("A tab stays in its library’s window");
        };
        let held = root.and_then(|root| rel_in(root, &path, loose));
        if held.is_none() && !free {
            return stays("A tab stays in its library’s window");
        }
        if owner.edit.unsaved(&rel) {
            return stays("Save or discard its edits first");
        }
        let (pane, page) = (pane.clone(), page.clone());
        self.once_written(move |window| {
            let opened = window.opened.get();
            if held.is_none() {
                window.edit.discard_all();
                window.show_file(&path);
                // It could not, and said why.
                if window.opened.get() == opened {
                    return;
                }
            }
            let at = match zone {
                Zone::Split(side) if pane.tabs.n_pages() > 0 => window.new_pane(&pane, side),
                _ => pane,
            };
            window.loupe_in(&at);
            if let Some(rel) = held {
                window.pick_photo(&rel, true);
                // The grid comes to the front where it shows another folder for the photo.
                window.set_active(&at);
            }
            window.window.present();
            owner.close_tab(&page.child());
        });
    }

    /// The file of the photo in the loupe whose tab `page` is, in a library here, and its name in
    /// that library.
    fn photo_of(&self, page: &adw::TabPage) -> Option<(PathBuf, String)> {
        let rel = self.loupe_of(page)?.item()?.rel();
        Some((self.library()?.local()?.root().join(&rel), rel))
    }

    /// Move to New Window, and a tab let go outside every window: the photo of a loupe of a
    /// library here opens in a window of its own with its folder (`Window::open_file`) and its
    /// tab closes, while any other tab, or a loupe with edits not saved, stays where it is.
    pub(crate) fn move_apart(self: &Rc<Self>, page: &adw::TabPage) {
        let Some((path, rel)) = self.photo_of(page) else {
            return self.toast("Only a photo in the loupe moves to a window of its own");
        };
        if self.edit.unsaved(&rel) {
            return self.toast("Save or discard its edits first");
        }
        if let Some(window) = self.shell.window_beside(self) {
            window.show_file(&path);
            if let Some(tabs) = self.view_of(page) {
                tabs.close_page(page);
            }
        }
    }

    /// Let go of what the view whose page `child` was shows, once its tab closed: a loupe
    /// beside the last one goes, while the last is kept to open again.
    fn closed(&self, child: &gtk::Widget) {
        let loupes = self.loupes.borrow().clone();
        if let Some(loupe) = loupes
            .iter()
            .find(|l| l.page.upcast_ref::<gtk::Widget>() == child)
        {
            loupe.clear();
            if loupes.len() > 1 {
                self.loupes.borrow_mut().retain(|l| !Rc::ptr_eq(l, loupe));
                let last = self
                    .loupe
                    .borrow()
                    .as_ref()
                    .is_some_and(|l| Rc::ptr_eq(l, loupe));
                if last {
                    self.loupe.replace(self.loupes.borrow().first().cloned());
                }
            }
        }
        let compare = self.compare.borrow().clone();
        if let Some(compare) = compare.filter(|c| child == c.page.upcast_ref::<gtk::Widget>()) {
            compare.clear();
        }
        let survey = self.survey.borrow().clone();
        if let Some(survey) = survey.filter(|s| child == s.page.upcast_ref::<gtk::Widget>()) {
            survey.clear();
        }
        let groups = self.groups.borrow().clone();
        if let Some(groups) = groups.filter(|g| child == g.page.upcast_ref::<gtk::Widget>()) {
            groups.clear();
        }
        let quality = self.quality.borrow().clone();
        if let Some(quality) = quality.filter(|q| child == q.page.upcast_ref::<gtk::Widget>()) {
            quality.clear();
        }
        let map = self.map.borrow().clone();
        if let Some(map) = map.filter(|m| child == m.page.upcast_ref::<gtk::Widget>()) {
            map.clear();
        }
        let camera = self.camera.borrow().clone();
        if let Some(camera) = camera.filter(|c| child == c.page.upcast_ref::<gtk::Widget>()) {
            camera.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_a_pane_is_not_a_split() {
        assert_eq!(zone(200.0, 150.0, 400.0, 300.0), Zone::Here);
        assert_eq!(zone(390.0, 150.0, 400.0, 300.0), Zone::Split(Side::Right));
        assert_eq!(zone(10.0, 150.0, 400.0, 300.0), Zone::Split(Side::Left));
        assert_eq!(zone(200.0, 10.0, 400.0, 300.0), Zone::Split(Side::Up));
        assert_eq!(zone(200.0, 290.0, 400.0, 300.0), Zone::Split(Side::Down));
        assert_eq!(zone(0.0, 0.0, 0.0, 0.0), Zone::Here);
    }

    /// Two panes side by side over a third across the bottom.
    #[test]
    fn the_neighbour_is_the_nearest_pane_that_faces_it() {
        let rect = |x, y, w, h| graphene::Rect::new(x, y, w, h);
        let panes = [
            rect(0.0, 0.0, 100.0, 100.0),
            rect(100.0, 0.0, 100.0, 100.0),
            rect(0.0, 100.0, 200.0, 100.0),
        ];
        assert_eq!(neighbour(panes[0], &panes, Side::Right), Some(1));
        assert_eq!(neighbour(panes[1], &panes, Side::Left), Some(0));
        assert_eq!(neighbour(panes[1], &panes, Side::Down), Some(2));
        assert_eq!(neighbour(panes[2], &panes, Side::Up), Some(0));
        assert_eq!(neighbour(panes[0], &panes, Side::Left), None);
    }
}
