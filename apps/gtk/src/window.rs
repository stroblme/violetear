//! The window: a sidebar column and a main column, each with a header bar of its own, and the
//! library the window is open on.
//!
//! A sidebar pane is a page of [`Window::panes`] and a photo view (the grid, the loupe) a tab of
//! one of the main column's split panes (`panes.rs`), and both hear of the library's changes in
//! [`Window::on_event`]
//! (`events.rs`). The grid's store is the list every view works from, and [`Window::current`]
//! says which of its photos the Info pane and the culling keys act on (`views.rs`).

use crate::albums::Albums;
use crate::edit::Edit;
use crate::folders::Folders;
use crate::grid::Grid;
use crate::history::History;
use crate::info::Info;
use crate::loupe::Loupe;
use crate::panes::Pane;
use crate::settings::Preferences;
use crate::shell::Shell;
use crate::source::Source;
use crate::statusbar::{Bar, Operation, Progress};
use crate::timeline::Timeline;
use crate::toasts::{Toast, Toasts};
use crate::work::Serial;
use crate::{actions, fade, grid, palette, sidebar, start};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;
use violetear_core::config::Config;

/// Sidebar collapse width in sp: the default sidebar beside a 480 px column. Larger interface
/// fonts collapse sooner because the sidebar's rows grow.
const COLLAPSE: f64 = 760.0;
const SIDEBAR_WIDTH: i32 = 280;

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub(crate) shell: Rc<Shell>,
    /// The sidebar's panes, one page each.
    pub panes: adw::ViewStack,
    /// The main column's split panes under their bin, the pane in front and the panes in the
    /// order they were made, each holding tabs, one per photo view (`panes.rs`).
    pub(crate) root: adw::Bin,
    pub(crate) active: RefCell<Rc<Pane>>,
    pub(crate) splits: RefCell<Vec<Rc<Pane>>>,
    /// The panes, or the empty state while no pane holds a tab.
    pub(crate) column: gtk::Stack,
    /// Where a tab dragged onto a pane was let go, and whether one was let go outside every
    /// window, which its arrival finishes (`panes.rs`).
    pub(crate) landing: RefCell<Option<(Rc<Pane>, crate::panes::Zone)>>,
    pub(crate) apart: Cell<bool>,
    /// The tab whose menu is open, which its items act on.
    pub(crate) menu_page: RefCell<Option<adw::TabPage>>,
    /// The bars and the panes focus mode fades (`fade.rs`).
    sidebar_header: adw::HeaderBar,
    header: adw::HeaderBar,
    pub(crate) title: adw::WindowTitle,
    /// Shows and hides the sidebar, `F9`.
    toggle: gtk::ToggleButton,
    /// The primary menu, whose items say why a library elsewhere does not offer them.
    pub(crate) menu: gtk::MenuButton,
    /// Says the link to a library's host is lost and counts down to reconnecting
    /// (`reconnect.rs`).
    pub(crate) banner: adw::Banner,
    pub(crate) retry: crate::reconnect::Retry,
    /// Undo and Redo, left of the Stacks toggle or the primary menu while the view in front has a
    /// history.
    pub(crate) undo: gtk::Button,
    pub(crate) redo: gtk::Button,
    /// Turns the loupe's split view on and off, `Y`, left of Undo and Redo while the photo in
    /// front can be edited.
    pub(crate) before_after: gtk::ToggleButton,
    /// Shows the grid's stacks as one cell each while active, `S`, left of the primary menu while
    /// the grid is in front.
    pub(crate) stacks: gtk::ToggleButton,
    /// The bar under the main column (`statusbar.rs`).
    pub(crate) status: Bar,
    /// The window's one operation bar, right above the status bar, which a work the user started
    /// holds while it runs (`statusbar.rs`).
    pub(crate) busy: Rc<Progress>,
    /// The operation bar's hold from opening a library until its first walk has landed,
    /// meanwhile the grid never says it is empty.
    pub(crate) loading: RefCell<Option<Operation>>,
    /// Its hold while the worker walks folders again, as for one moved in.
    pub(crate) walking: RefCell<Option<Operation>>,
    /// The analysis pass while it has photos left: when its first batch landed, the photos it has
    /// measured since it started and those left (`analysis.rs`).
    pub(crate) analysing: Cell<Option<(Instant, usize, usize)>>,
    /// The empty state's list of recent folders.
    recent: gtk::ListBox,
    pub(crate) toasts: Rc<Toasts>,
    /// The library the window is open on, shared with the workers that read and write it.
    pub(crate) library: RefCell<Option<Arc<Source>>>,
    /// How many libraries the window has opened, which tells the open one's events from those of
    /// one dropped before it (`events::start`).
    pub(crate) opened: Cell<u64>,
    /// Whether the library asked for takes the place of the one open, as Shift+Return in Open
    /// Recent asks for the length of its own call, where otherwise it opens in a window of its
    /// own, and whether the library landing next does, as that ask decided (`opening.rs`).
    pub(crate) here: Cell<bool>,
    pub(crate) replace: Cell<bool>,
    /// The addresses of the libraries elsewhere on their way here ([`crate::opening::Connecting`]).
    pub(crate) connecting: Rc<RefCell<Vec<String>>>,
    /// Alive while the questions of [`Window::give_up`] are asked, which then start no second time.
    pub(crate) giving_up: RefCell<Weak<()>>,
    /// Whether the window holds no library but a file's folder, read with no index on disk
    /// (`Window::show_file`).
    pub(crate) loose: Cell<bool>,
    pub(crate) folders: Folders,
    /// The Library pane's smart albums and timeline.
    pub(crate) albums: Rc<Albums>,
    pub(crate) timeline: Rc<Timeline>,
    pub(crate) info: Rc<Info>,
    /// The Edit pane and the session's edits.
    pub(crate) edit: Rc<Edit>,
    /// The library's photos, one grid a window.
    pub(crate) grid: RefCell<Option<Rc<Grid>>>,
    /// The loupe last in front, which the photos open in and the Edit pane renders through, of
    /// `loupes`, one or one a pane (`panes.rs`).
    pub(crate) loupe: RefCell<Option<Rc<Loupe>>>,
    pub(crate) loupes: RefCell<Vec<Rc<Loupe>>>,
    /// Compare and survey, each made with the grid and reused (`compare.rs`, `survey.rs`).
    pub(crate) compare: RefCell<Option<Rc<crate::compare::Compare>>>,
    pub(crate) survey: RefCell<Option<Rc<crate::survey::Survey>>>,
    /// The duplicates or similar photos and the quality suspects, each made with the grid and
    /// reused (`groups.rs`, `quality.rs`).
    pub(crate) groups: RefCell<Option<Rc<crate::groups::Groups>>>,
    pub(crate) quality: RefCell<Option<Rc<crate::quality::Quality>>>,
    /// The count of the photos left to measure a burst of the analysis pass is gathering for, and
    /// how many of its batches that measured photos the window has heard of (`analysis.rs`).
    pub(crate) counting: RefCell<Option<glib::SourceId>>,
    pub(crate) batches: Cell<u64>,
    /// The Map tab, made at its first opening and reused (`map/`).
    pub(crate) map: RefCell<Option<Rc<crate::map::Map>>>,
    /// The Camera tab, made at its first opening and reused (`camera/`).
    pub(crate) camera: RefCell<Option<Rc<crate::camera::Camera>>>,
    /// The Connect over Wi-Fi… dialog while it is open, which follows the cameras remembered.
    pub(crate) wifi: RefCell<Weak<crate::camera::wifi::Dialog>>,
    /// The sidecar writes, one after another (`cull::write`).
    pub(crate) writes: Serial,
    /// The culling and metadata writes Undo and Redo walk outside the loupe (`history.rs`).
    pub(crate) history: History,
    /// The photos opened lately and the commands picked lately, for the palette (`palette.rs`).
    pub(crate) palette: palette::State,
    /// The photos the library says are gone, by their paths, which the views that show them keep
    /// for a moment, and for as long as they hold edits not saved (`loupe/disk.rs`).
    pub(crate) leaving: RefCell<HashSet<String>>,
    /// The refresh a burst of the library's news is gathering for (`views.rs`).
    pub(crate) soon: RefCell<Option<glib::SourceId>>,
    /// Built once, on idle after the window opens, and presented again.
    prefs: OnceCell<Preferences>,
    /// The Import dialog while it is open (`import.rs`).
    pub(crate) importing: RefCell<Option<Rc<crate::import::Import>>>,
    /// The Rename dialog while it is open (`rename.rs`).
    pub(crate) renaming: RefCell<Option<Rc<crate::rename::Rename>>>,
    /// The renames the writer made that a sidecar write may have been asked for before the views
    /// followed (`rename.rs`).
    pub(crate) renames: crate::rename::Ledger,
    /// The Geotag dialog while it is open (`geotag.rs`).
    pub(crate) geotagging: RefCell<Option<Rc<crate::geotag::Geotag>>>,
    /// The shells in tabs (`terminal/`).
    pub(crate) terminals: crate::terminal::Terminals,
}

impl Window {
    pub fn build(app: &adw::Application, shell: &Rc<Shell>) -> Rc<Window> {
        // Split headers, as GNOME Files has them: the sidebar is a full-height column with a
        // header of its own, and the tab bar belongs to the main column. The two headers share
        // the window controls, so they still read as one titlebar.
        let (folders, info, edit) = (Folders::new(), Info::new(), Edit::new());
        let (albums, timeline) = (Albums::new(), Timeline::new());
        let (switcher, panes) =
            sidebar::build(&folders.root, (&albums, &timeline), &info.root, &edit.root);
        let sidebar_header = adw::HeaderBar::new();
        sidebar_header.set_show_end_title_buttons(false);
        sidebar_header.set_title_widget(Some(&switcher));
        let sidebar_column = adw::ToolbarView::builder()
            .width_request(200)
            .content(&panes)
            .build();
        sidebar_column.add_top_bar(&sidebar_header);

        let header = adw::HeaderBar::new();
        let title = adw::WindowTitle::new("Violetear", "");
        header.set_title_widget(Some(&title));
        // In the header that never goes away, so a hidden sidebar comes back without the
        // keyboard.
        let toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text(actions::label_of("win.sidebar"))
            .valign(gtk::Align::Center)
            .active(true)
            .build();
        toggle
            .bind_property("active", &sidebar_column, "visible")
            .bidirectional()
            .sync_create()
            .build();
        // The start window controls sit in the sidebar header, so the main header takes them
        // over while the sidebar is hidden.
        sidebar_column
            .bind_property("visible", &header, "show-start-title-buttons")
            .invert_boolean()
            .sync_create()
            .build();
        header.pack_start(&toggle);
        let menu = actions::menu_button();
        header.pack_end(&menu);
        // Shown while the grid is in front (`Window::sync_front`), as accent's Drawing toggle is
        // while a PDF is, and off the keyboard's way, which `S` covers.
        let stacks = gtk::ToggleButton::builder()
            .icon_name("view-paged-symbolic")
            .tooltip_text("Show Stacks (S)")
            .active(shell.config.borrow().stacks)
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        header.pack_end(&stacks);
        // A pair, shown while the view in front has a history (`Window::sync_front`). A click
        // leaves the keyboard on the photos, where `Ctrl+Z` is.
        let history = |icon: &str, action: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(actions::label_of(action))
                .valign(gtk::Align::Center)
                .focus_on_click(false)
                .visible(false)
                .build()
        };
        let (undo, redo) = (
            history("edit-undo-symbolic", "win.undo"),
            history("edit-redo-symbolic", "win.redo"),
        );
        header.pack_end(&redo);
        header.pack_end(&undo);
        // Shown while the Edit pane edits the loupe's photo and it differs from its baseline
        // (`Window::sync_front`), off the keyboard's way, which `Y` covers.
        let before_after = gtk::ToggleButton::builder()
            .icon_name("view-dual-symbolic")
            .tooltip_text("Before and After (Y)")
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        header.pack_end(&before_after);
        // The two headers end at the same height, whatever the text size makes of the window
        // title. The widgets keep the group alive.
        let headers = gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical);
        headers.add_widget(&sidebar_header);
        headers.add_widget(&header);

        let root = adw::Bin::builder().vexpand(true).build();
        let first = Window::first_pane(&root);
        let (empty, recent) = start::page();
        let banner = crate::reconnect::banner();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        let status = Bar::new();
        toolbar.add_bottom_bar(status.widget());
        // The operation bar lies over the bottom of the column, so it reserves no height.
        let busy = Progress::new();
        status.hold_stop(&busy);
        let content = column(&root, &banner, &empty);
        let main = gtk::Overlay::builder()
            .child(&content)
            .css_classes(["violetear-main"])
            .build();
        main.add_overlay(busy.widget());
        toolbar.set_content(Some(&main));
        // One flat background across the sidebar, the chrome and the photos.
        sidebar_column.add_css_class("violetear-flat");
        toolbar.add_css_class("violetear-flat");

        // ponytail: a plain `GtkPaned`, so the sidebar can be dragged, which
        // `AdwOverlaySplitView` cannot do. A narrow window hides the sidebar through a
        // breakpoint of ours instead.
        let split = gtk::Paned::builder()
            .start_child(&sidebar_column)
            .end_child(&toolbar)
            .resize_start_child(false)
            .shrink_start_child(false)
            .position(SIDEBAR_WIDTH)
            .build();
        // The handle is the paned's own pixel, so the paned is flat too.
        split.add_css_class("violetear-flat");
        let toasts = Toasts::new(&split);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Violetear")
            .default_width(1100)
            .default_height(760)
            .content(toasts.widget())
            .build();
        // Map's chord is also libadwaita's for its adaptive preview, a debugging tool, which would
        // come up wherever Map is not offered.
        let keys = gtk::ShortcutController::new();
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Primary><Shift>m"),
            Some(gtk::CallbackAction::new(|_, _| glib::Propagation::Stop)),
        ));
        window.add_controller(keys);
        install_collapse(&window, &split, &sidebar_column);
        // Back to where each divider starts, the sidebar's at its default width and one between
        // two panes in the middle.
        let sidebar = split.downgrade();
        crate::paned::watch(window.upcast_ref(), move |paned| {
            paned.set_position(match paned.orientation() {
                _ if sidebar.upgrade().as_ref() == Some(paned) => SIDEBAR_WIDTH,
                gtk::Orientation::Vertical => paned.height() / 2,
                _ => paned.width() / 2,
            });
        });
        crate::source::set_hidden(&shell.config.borrow().libraries);
        violetear_api::transfer::set_limit_gib(shell.config.borrow().remote_cache_gib);
        let writes = Serial::new("violetear-writes");
        let palette = palette::State::default();
        let kept = palette.clone();
        window.connect_close_request(move |_| {
            kept.save();
            glib::Propagation::Proceed
        });
        let window = Rc::new(Window {
            window,
            shell: shell.clone(),
            panes,
            root,
            active: RefCell::new(first.clone()),
            splits: RefCell::new(vec![first.clone()]),
            column: content,
            landing: RefCell::default(),
            apart: Cell::new(false),
            menu_page: RefCell::default(),
            sidebar_header,
            header,
            title,
            toggle,
            menu,
            banner,
            retry: Default::default(),
            undo,
            redo,
            before_after,
            stacks,
            status,
            busy,
            loading: RefCell::default(),
            walking: RefCell::default(),
            analysing: Cell::default(),
            recent,
            toasts,
            library: RefCell::default(),
            opened: Cell::new(0),
            here: Cell::new(false),
            replace: Cell::new(false),
            connecting: Rc::default(),
            giving_up: RefCell::default(),
            loose: Cell::new(false),
            folders,
            albums,
            timeline,
            info,
            edit,
            grid: RefCell::default(),
            loupe: RefCell::default(),
            loupes: RefCell::default(),
            compare: RefCell::default(),
            survey: RefCell::default(),
            groups: RefCell::default(),
            quality: RefCell::default(),
            counting: RefCell::default(),
            batches: Cell::new(0),
            map: RefCell::default(),
            camera: RefCell::default(),
            wifi: RefCell::default(),
            writes,
            history: History::default(),
            palette,
            leaving: RefCell::default(),
            soon: RefCell::default(),
            prefs: OnceCell::new(),
            importing: RefCell::default(),
            renaming: RefCell::default(),
            renames: Default::default(),
            geotagging: RefCell::default(),
            terminals: Default::default(),
        });
        window.info.attach(&window);
        window.edit.attach(&window);
        window.albums.attach(&window);
        // The edits not saved and the programs in shells that end with the window are asked about
        // before it goes with them, and the shots the camera cannot save with those.
        let weak = Rc::downgrade(&window);
        window.window.connect_close_request(move |_| {
            let asks = |w: &Rc<Window>| w.edit.unsaved_count() > 0 || crate::terminal::ends_with(w);
            let Some(window) = weak.upgrade().filter(asks) else {
                return glib::Propagation::Proceed;
            };
            window.give_up(None, |window| window.window.close());
            glib::Propagation::Stop
        });
        // The edits just made, one still in an entry of the Info pane included, reach their sidecars
        // before the window goes, which stays until then.
        let weak = Rc::downgrade(&window);
        window.window.connect_close_request(move |_| {
            let Some(window) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            window.info.commit_all();
            if window.writes.is_idle() {
                return glib::Propagation::Proceed;
            }
            window.once_written(|window| window.window.close());
            glib::Propagation::Stop
        });
        // The shots the camera handed over land before the window goes, since the process may end
        // with it, and those that cannot are asked about without edits or programs too.
        let weak = Rc::downgrade(&window);
        window
            .window
            .connect_close_request(move |_| match weak.upgrade() {
                Some(window) => crate::camera::close_window(&window),
                None => glib::Propagation::Proceed,
            });
        window.wire_pane(&first);
        window.wire_start();
        window.connect_tabs();
        // The toggle outlives each library's grid, so it asks whichever grid is open, and its
        // choice is the config's, which every window follows.
        let weak = Rc::downgrade(&window);
        window.stacks.connect_toggled(move |toggle| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            if let Some(grid) = window.grid() {
                grid.refresh();
            }
            let stacks = toggle.is_active();
            if window.shell.config.borrow().stacks != stacks {
                window.shell.update(|c| c.stacks = stacks);
            }
        });
        // On a click and not as it toggles, since the loupe's split view says whether it is on.
        let weak = Rc::downgrade(&window);
        window.before_after.connect_clicked(move |_| {
            if let Some(loupe) = weak.upgrade().and_then(|w| w.loupe()) {
                loupe.toggle_split();
            }
        });
        let weak = Rc::downgrade(&window);
        window.banner.connect_button_clicked(move |_| {
            if let Some(window) = weak.upgrade() {
                window.reconnect_now();
            }
        });
        actions::install(&window);
        window.status.connect(&window);
        crate::terminal::install(&window);
        window.edit.sync_actions();
        crate::import::watch(&window);
        window.sync_front();
        fade::install(&window);
        window.fill_recent();
        let weak = Rc::downgrade(&window);
        glib::idle_add_local_once(move || {
            if let Some(window) = weak.upgrade() {
                window.prefs();
            }
        });
        window.window.present();
        tracing::debug!(t_ms = crate::ms(), "window presented");
        window
    }

    /// Redo what a config change moved in this window.
    pub(crate) fn apply_config(self: &Rc<Self>, old: &Config, new: &Config) {
        if !new.focus_mode {
            fade::show(self);
        }
        if old.theme != new.theme {
            crate::terminal::repaint(self);
        }
        if old.recent_libraries != new.recent_libraries {
            self.fill_recent();
        }
        if old.presets != new.presets {
            self.edit.fill_presets();
        }
        if old.smart_albums != new.smart_albums {
            self.albums.fill(&new.smart_albums);
        }
        if old.stacks != new.stacks {
            self.stacks.set_active(new.stacks);
        }
        if old.cameras != new.cameras
            && let Some(dialog) = self.wifi.borrow().upgrade()
        {
            dialog.list(&new.cameras);
        }
        if old.grid_size != new.grid_size {
            let at = grid::nearest(f64::from(new.grid_size));
            if let Some(grid) = self.grid() {
                grid.set_size(grid::SIZES[at] as i32);
            }
            self.status.show_size(at);
        }
        if old.burst_gap_s != new.burst_gap_s
            && let Some(grid) = self.grid()
        {
            grid.refresh();
        }
        // The timeline counts each burst once while stacks show.
        if old.burst_gap_s != new.burst_gap_s {
            self.timeline.refresh(self);
        }
        if old.remote_cache_gib != new.remote_cache_gib {
            violetear_api::transfer::set_limit_gib(new.remote_cache_gib);
        }
        if old.libraries != new.libraries {
            crate::source::set_hidden(&new.libraries);
            self.folders.set_hidden(&self.hidden());
            self.refresh_soon();
        }
    }

    /// Step the grid's cells `by` sizes larger, or smaller where it is negative, as `Ctrl+plus` and
    /// Ctrl+scroll do.
    pub(crate) fn zoom_grid(self: &Rc<Self>, by: i32) {
        let size = self.shell.config.borrow().grid_size;
        self.size_grid(grid::stepped(size, by));
    }

    /// Show the grid's cells `size` logical pixels across, a choice the config keeps, so every
    /// window follows it.
    pub(crate) fn size_grid(self: &Rc<Self>, size: u32) {
        if self.shell.config.borrow().grid_size != size {
            self.shell.update(|c| c.grid_size = size);
        }
    }

    /// The folders hidden from the grid of the library open.
    pub(crate) fn hidden(&self) -> Vec<String> {
        let Some(library) = self.library() else {
            return Vec::new();
        };
        self.shell
            .config
            .borrow()
            .hidden(&library.address())
            .to_vec()
    }

    /// Hide the folder `rel` of the library open from the grid, or show it again.
    pub(crate) fn hide_folder(self: &Rc<Self>, rel: &str, hidden: bool) {
        if let Some(address) = self.library().map(|l| l.address()) {
            self.shell.update(|c| c.set_hidden(&address, rel, hidden));
        }
    }

    fn fill_recent(self: &Rc<Self>) {
        let recent = self.shell.config.borrow().recent_libraries.clone();
        start::fill(&self.recent, &recent, &Rc::downgrade(self));
    }

    /// The window's Preferences, built at its first call, on the library open.
    pub(crate) fn prefs(&self) -> &Preferences {
        let prefs = self.prefs.get_or_init(|| Preferences::new(&self.shell));
        prefs.set_library(self.library().map(|l| l.address()));
        prefs
    }

    /// Set an open Preferences to a config taken in from the file, and the search and the suggested
    /// tags to whether content search is on.
    pub(crate) fn refresh_prefs(&self) {
        if let Some(prefs) = self.prefs.get() {
            prefs.refresh();
        }
        self.info.suggested.ask();
        self.look_again();
    }

    pub(crate) fn toggle_sidebar(&self) {
        self.toggle.set_active(!self.toggle.is_active());
    }

    pub(crate) fn show_sidebar(&self) {
        self.toggle.set_active(true);
    }

    /// Fill the operation bar of an opening by how much of `coming` has landed, once the walk
    /// has listed what it reads.
    pub(crate) fn fill_loading(&self, coming: &violetear_core::Coming) {
        if let Some(loading) = self.loading.borrow().as_ref().filter(|_| coming.listed > 0) {
            loading.fill(1.0 - coming.photos.len() as f64 / coming.listed as f64);
        }
    }

    pub fn toast(&self, title: &str) {
        self.toasts.add(Toast::new(title));
    }

    /// What focus mode fades: both header bars, the panes' tab bars, the sidebar's panes and the
    /// status bar.
    pub(crate) fn chrome(&self) -> Vec<gtk::Widget> {
        let mut chrome: Vec<gtk::Widget> = vec![
            self.sidebar_header.clone().upcast(),
            self.header.clone().upcast(),
            self.panes.clone().upcast(),
            self.status.widget().clone(),
        ];
        chrome.extend(self.bars());
        chrome
    }
}

/// `n` photos, as a toast or a dialog says them.
pub(crate) fn photos(n: usize) -> String {
    match n {
        1 => "1 photo".to_string(),
        n => format!("{n} photos"),
    }
}

/// A folder's name, or its whole path for the root.
pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The main column: the banner of a lost link over the panes, and `empty` while no pane holds a
/// tab (`Window::sync_bars`).
fn column(root: &adw::Bin, banner: &adw::Banner, empty: &adw::StatusPage) -> gtk::Stack {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(banner);
    column.append(root);
    let content = gtk::Stack::new();
    content.add_named(&column, Some("tabs"));
    content.add_named(empty, Some("empty"));
    content.set_visible_child_name("empty");
    content
}

/// Hide the sidebar below [`COLLAPSE`], and bring it back as it was, at its dragged width, once
/// the window is wide again. `F9` still shows it in a narrow window.
fn install_collapse(
    window: &adw::ApplicationWindow,
    split: &gtk::Paned,
    sidebar: &adw::ToolbarView,
) {
    let condition = adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        COLLAPSE,
        adw::LengthUnit::Sp,
    );
    let breakpoint = adw::Breakpoint::new(condition);
    // libadwaita lays the window out at its new width, sidebar and all, before it applies a
    // breakpoint. So the width kept is the last one the divider had short of the far edge, where
    // a clamp leaves it.
    let dragged = Rc::new(Cell::new(split.position()));
    split.connect_position_notify(glib::clone!(
        #[strong]
        dragged,
        move |split| {
            if split.position() < split.max_position() {
                dragged.set(split.position());
            }
        }
    ));
    // Whether the sidebar was up before the window went narrow, `None` while it is wide.
    let before = Rc::new(Cell::new(None));
    breakpoint.connect_apply(glib::clone!(
        #[weak]
        sidebar,
        #[strong]
        before,
        move |_| {
            before.set(Some(sidebar.is_visible()));
            sidebar.set_visible(false);
        }
    ));
    breakpoint.connect_unapply(glib::clone!(
        #[weak]
        split,
        #[weak]
        sidebar,
        move |_| {
            let Some(shown) = before.take() else {
                return;
            };
            // Unless F9 has it up, when the width may be one the reader dragged since.
            if !sidebar.is_visible() {
                split.set_position(dragged.get());
            }
            sidebar.set_visible(shown);
        }
    ));
    window.add_breakpoint(breakpoint);
}

/// The chrome's own CSS, once for the display.
///
/// `.violetear-flat` puts the sidebar, the headers and the main column on the view's background,
/// where the window's would band against it. A divider under the pointer takes the accent colour
/// without changing size, so it says it can be dragged before it is. `box-shadow: none` is what
/// makes that visible at all, as Adwaita draws the line as an inset shadow covering the handle.
/// One being dragged is 3 px wide and keeps a colour once the pointer has left it at its end, its
/// rule standing before the hover's, which colours it until then.
/// The toasts' pile spaces them itself, so each toast drops Adwaita's margin. The toggles and
/// buttons of a sidebar row marked `.violetear-compact` take a narrow padding and no minimum width,
/// which shows only where the sidebar is too narrow to stretch them past it, and a compact flow
/// box's slots drop their padding, so its buttons line up with the rows around it.
pub fn install_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&format!(
        ".violetear-flat, .violetear-flat:backdrop, \
           .violetear-flat > revealer > box, .violetear-flat > revealer > box:backdrop {{ \
           background-color: var(--view-bg-color); }} \
         .violetear-flat > revealer > box {{ box-shadow: none; }} \
         paned.dragging > separator {{ min-width: 3px; min-height: 3px; \
           background-color: var(--border-color); }} \
         paned > separator:hover {{ box-shadow: none; background-color: var(--accent-bg-color); }} \
         .violetear-toasts toast {{ margin: 0; }} \
         .violetear-compact > toggle, .violetear-compact > button, \
           .violetear-compact > flowboxchild > button {{ \
           min-width: 0; padding-left: 4px; padding-right: 4px; }} \
         .violetear-compact > flowboxchild {{ padding: 0; }} \
         {} {} {} {} {} {} {} {} {} {} {} {}",
        fade::css(),
        grid::css(),
        crate::tile::css(),
        crate::badges::css(),
        crate::compare::css(),
        crate::survey::css(),
        crate::slideshow::css(),
        crate::map::css(),
        crate::geotag::css(),
        crate::statusbar::css(),
        crate::viewer::css(),
        crate::panes::css()
    ));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
