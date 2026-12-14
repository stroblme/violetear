//! The window: a sidebar column and a main column, each with a header bar of its own, and the
//! library the window is open on.
//!
//! A sidebar pane is a page of [`Window::panes`] and a photo view (the grid, the loupe) a page of
//! [`Window::tabs`], and both hear of the library's changes in [`Window::on_event`]
//! (`events.rs`). The grid's store is the list every view works from, and [`Window::current`]
//! says which of its photos the Info pane and the culling keys act on (`views.rs`).

use crate::albums::Albums;
use crate::edit::Edit;
use crate::folders::Folders;
use crate::grid::Grid;
use crate::history::History;
use crate::info::Info;
use crate::loupe::Loupe;
use crate::settings::Preferences;
use crate::shell::Shell;
use crate::statusbar::Bar;
use crate::timeline::Timeline;
use crate::toasts::{Toast, Toasts};
use crate::work::Serial;
use crate::{actions, edit, events, fade, grid, palette, sidebar, start};
use adw::prelude::*;
use colibri_core::Library;
use colibri_core::config::Config;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// Sidebar collapse width in sp: the default sidebar beside a 480 px column. Larger interface
/// fonts collapse sooner because the sidebar's rows grow.
const COLLAPSE: f64 = 760.0;
const SIDEBAR_WIDTH: i32 = 280;

pub struct Window {
    pub window: adw::ApplicationWindow,
    pub(crate) shell: Rc<Shell>,
    /// The sidebar's panes, one page each.
    pub panes: adw::ViewStack,
    /// The main column's tabs, one page per photo view.
    pub tabs: adw::TabView,
    /// The bars and the panes focus mode fades (`fade.rs`).
    sidebar_header: adw::HeaderBar,
    header: adw::HeaderBar,
    tab_bar: adw::TabBar,
    title: adw::WindowTitle,
    /// Shows and hides the sidebar, `F9`.
    toggle: gtk::ToggleButton,
    /// Undo and Redo, left of the primary menu while the view in front has a history.
    pub(crate) undo: gtk::Button,
    pub(crate) redo: gtk::Button,
    /// The bar under the main column (`statusbar.rs`).
    pub(crate) status: Bar,
    /// The empty state's list of recent folders.
    recent: gtk::ListBox,
    pub(crate) toasts: Rc<Toasts>,
    /// The library the window is open on, shared with the workers that read and write it.
    pub(crate) library: RefCell<Option<Arc<Library>>>,
    /// How many libraries the window has opened, which tells the open one's events from those of
    /// one dropped before it (`events::start`).
    pub(crate) opened: Cell<u64>,
    pub(crate) folders: Folders,
    /// The Library pane's smart albums and timeline.
    pub(crate) albums: Rc<Albums>,
    pub(crate) timeline: Rc<Timeline>,
    pub(crate) info: Rc<Info>,
    /// The Edit pane and the session's edits.
    pub(crate) edit: Rc<Edit>,
    /// The library's photos, one grid a window.
    pub(crate) grid: RefCell<Option<Rc<Grid>>>,
    /// The one loupe, made at its first opening and reused.
    pub(crate) loupe: RefCell<Option<Rc<Loupe>>>,
    /// Compare and survey, each made with the grid and reused (`compare.rs`, `survey.rs`).
    pub(crate) compare: RefCell<Option<Rc<crate::compare::Compare>>>,
    pub(crate) survey: RefCell<Option<Rc<crate::survey::Survey>>>,
    /// The duplicates or similar photos and the quality suspects, each made with the grid and
    /// reused (`groups.rs`, `quality.rs`).
    pub(crate) groups: RefCell<Option<Rc<crate::groups::Groups>>>,
    pub(crate) quality: RefCell<Option<Rc<crate::quality::Quality>>>,
    /// The count of the photos left to measure a burst of the analysis pass is gathering for
    /// (`analysis.rs`).
    pub(crate) counting: RefCell<Option<glib::SourceId>>,
    /// The Map tab, made at its first opening and reused (`map/`).
    pub(crate) map: RefCell<Option<Rc<crate::map::Map>>>,
    /// The sidecar writes, one after another (`cull::write`).
    pub(crate) writes: Serial,
    /// The culling and metadata writes Undo and Redo walk outside the loupe (`history.rs`).
    pub(crate) history: History,
    /// The photos opened lately and the commands picked lately, for the palette (`palette.rs`).
    pub(crate) palette: palette::State,
    /// The refresh a burst of the library's news is gathering for (`views.rs`).
    pub(crate) soon: RefCell<Option<glib::SourceId>>,
    /// Built once, on idle after the window opens, and presented again.
    prefs: OnceCell<Preferences>,
    /// The Import dialog while it is open (`import.rs`).
    pub(crate) importing: RefCell<Option<Rc<crate::import::Import>>>,
    /// The Rename dialog while it is open (`rename.rs`).
    pub(crate) renaming: RefCell<Option<Rc<crate::rename::Rename>>>,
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
        let title = adw::WindowTitle::new("Colibri", "");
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
        header.pack_end(&actions::menu_button());
        // A pair, shown while the view in front has a history. A click leaves the keyboard on the
        // photos, where `Ctrl+Z` is.
        let history = |icon: &str, action: &str| {
            gtk::Button::builder()
                .icon_name(icon)
                .action_name(action)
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
        // The two headers end at the same height, whatever the text size makes of the window
        // title. The widgets keep the group alive.
        let headers = gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical);
        headers.add_widget(&sidebar_header);
        headers.add_widget(&header);

        let tabs = adw::TabView::builder().vexpand(true).build();
        // Hidden while it holds a single tab, the pinned grid's too, which `autohide` would show.
        let tab_bar = adw::TabBar::builder()
            .view(&tabs)
            .autohide(false)
            .visible(false)
            .build();
        tabs.connect_n_pages_notify(glib::clone!(
            #[weak]
            tab_bar,
            move |tabs| tab_bar.set_visible(tabs.n_pages() > 1)
        ));
        tab_bar.add_css_class("inline");
        let (empty, recent) = start::page();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        let status = Bar::new();
        toolbar.add_bottom_bar(status.widget());
        toolbar.set_content(Some(&column(&tabs, &tab_bar, &empty)));
        // One flat background across the sidebar, the chrome and the photos.
        sidebar_column.add_css_class("colibri-flat");
        toolbar.add_css_class("colibri-flat");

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
        split.add_css_class("colibri-flat");
        let toasts = Toasts::new(&split);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Colibri")
            .default_width(1100)
            .default_height(760)
            .content(toasts.widget())
            .build();
        install_collapse(&window, &split, &sidebar_column);
        let writes = Serial::new("colibri-writes");
        // The edits just made reach their sidecars before the window goes.
        let flushed = writes.clone();
        window.connect_close_request(move |_| {
            flushed.flush();
            glib::Propagation::Proceed
        });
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
            tabs,
            sidebar_header,
            header,
            tab_bar,
            title,
            toggle,
            undo,
            redo,
            status,
            recent,
            toasts,
            library: RefCell::default(),
            opened: Cell::new(0),
            folders,
            albums,
            timeline,
            info,
            edit,
            grid: RefCell::default(),
            loupe: RefCell::default(),
            compare: RefCell::default(),
            survey: RefCell::default(),
            groups: RefCell::default(),
            quality: RefCell::default(),
            counting: RefCell::default(),
            map: RefCell::default(),
            writes,
            history: History::default(),
            palette,
            soon: RefCell::default(),
            prefs: OnceCell::new(),
            importing: RefCell::default(),
            renaming: RefCell::default(),
            geotagging: RefCell::default(),
            terminals: Default::default(),
        });
        window.info.attach(&window);
        window.edit.attach(&window);
        window.albums.attach(&window);
        // Edits not saved are asked about before the window goes with them.
        let weak = Rc::downgrade(&window);
        window.window.connect_close_request(move |closing| {
            let Some(window) = weak.upgrade().filter(|w| w.edit.unsaved_count() > 0) else {
                return glib::Propagation::Proceed;
            };
            let closing = closing.downgrade();
            window.edit.ask_to_discard(move || {
                if let Some(closing) = closing.upgrade() {
                    closing.close();
                }
            });
            glib::Propagation::Stop
        });
        window.connect_tabs();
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
        #[cfg(feature = "bench")]
        crate::bench::install_bench_hooks(&window);
        window
    }

    /// Open the library at `root`, dropping the one open before it, and make it the newest
    /// recent library and the one reopened at startup. The library open is dropped and opened
    /// again too, which is how one whose worker has gone gets a new one, and keeps its edits,
    /// while another library's edits not saved are asked about first.
    pub fn open(self: &Rc<Self>, root: &Path) {
        let name = name_of(root);
        let root = match root.canonicalize() {
            Ok(root) if root.is_dir() => root,
            Ok(_) => return self.toast(&format!("Cannot open {name}: it is not a folder")),
            Err(e) => return self.toast(&format!("Cannot open {name}: {e}")),
        };
        let same = (self.library.borrow().as_ref()).is_some_and(|open| open.root() == root);
        if same {
            return self.open_now(&root);
        }
        let weak = Rc::downgrade(self);
        self.edit.ask_to_discard(move || {
            if let Some(window) = weak.upgrade() {
                window.edit.discard_all();
                window.open_now(&root);
            }
        });
    }

    /// Open the canonical folder `root` as [`Self::open`] says.
    fn open_now(self: &Rc<Self>, root: &Path) {
        let name = name_of(root);
        let root = root.to_path_buf();
        // The edits made in the library before reach it first.
        self.writes.flush();
        // The same library is let go first, so two workers never write one index.
        if (self.library.borrow().as_ref()).is_some_and(|open| open.root() == root) {
            self.library.take();
        }
        let (library, events) = match Library::open(&root) {
            Ok(opened) => opened,
            Err(e) => return self.toast(&format!("Cannot open {name}: {e}")),
        };
        self.opened.set(self.opened.get() + 1);
        self.palette.open(&root);
        // The library before it goes here, its worker with it.
        self.library.replace(Some(Arc::new(library)));
        events::start(self, events, self.opened.get());
        self.title.set_title(&name);
        self.title.set_subtitle(&start::abbreviate(&root));
        self.window.set_title(Some(&name));
        self.show_library(&root, &name);
        self.shell.update(|c| c.touch_library(&root));
    }

    /// Take `root` out of the recent libraries.
    pub(crate) fn forget(&self, root: &Path) {
        self.shell.update(|c| c.forget_library(root));
    }

    /// Ask for a folder and open it.
    pub(crate) fn choose_folder(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder()
            .title("Open Folder")
            .build()
            .select_folder(
                Some(&self.window),
                gio::Cancellable::NONE,
                move |result| match result {
                    Ok(folder) => {
                        if let (Some(window), Some(path)) = (weak.upgrade(), folder.path()) {
                            window.open(&path);
                        }
                    }
                    // Dismissing the chooser lands here too, so this is not worth a message.
                    Err(e) => tracing::debug!("select folder: {e}"),
                },
            );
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
        if old.burst_gap_s != new.burst_gap_s
            && let Some(grid) = self.grid()
        {
            grid.refresh();
        }
    }

    fn fill_recent(self: &Rc<Self>) {
        let recent = self.shell.config.borrow().recent_libraries.clone();
        start::fill(&self.recent, &recent, &Rc::downgrade(self));
    }

    /// The window's Preferences, built at its first call.
    pub(crate) fn prefs(&self) -> &Preferences {
        self.prefs.get_or_init(|| Preferences::new(&self.shell))
    }

    /// Set an open Preferences to a config taken in from the file.
    pub(crate) fn refresh_prefs(&self) {
        if let Some(prefs) = self.prefs.get() {
            prefs.refresh();
        }
    }

    pub(crate) fn toggle_sidebar(&self) {
        self.toggle.set_active(!self.toggle.is_active());
    }

    pub(crate) fn show_sidebar(&self) {
        self.toggle.set_active(true);
    }

    pub fn toast(&self, title: &str) {
        self.toasts.add(Toast::new(title));
    }

    /// What focus mode fades: both header bars, the tab bar, the sidebar's panes and the status
    /// bar.
    pub(crate) fn chrome(&self) -> [gtk::Widget; 5] {
        [
            self.sidebar_header.clone().upcast(),
            self.header.clone().upcast(),
            self.tab_bar.clone().upcast(),
            self.panes.clone().upcast(),
            self.status.widget().clone(),
        ]
    }
}

/// A folder's name, or its whole path for the root.
pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The main column: the tab view under its bar, and `empty` while no tab is open.
fn column(tabs: &adw::TabView, bar: &adw::TabBar, empty: &adw::StatusPage) -> gtk::Stack {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(bar);
    column.append(tabs);
    let content = gtk::Stack::new();
    content.add_named(&column, Some("tabs"));
    content.add_named(empty, Some("empty"));
    content.set_visible_child_name("empty");
    tabs.connect_n_pages_notify(glib::clone!(
        #[weak]
        content,
        move |tabs| content.set_visible_child_name(match tabs.n_pages() {
            0 => "empty",
            _ => "tabs",
        })
    ));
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
/// `.colibri-flat` puts the sidebar, the headers and the main column on the view's background,
/// where the window's would band against it. A divider under the pointer takes the accent colour
/// without changing size, so it says it can be dragged before it is. `box-shadow: none` is what
/// makes that visible at all, as Adwaita draws the line as an inset shadow covering the handle.
/// The toasts' pile spaces them itself, so each toast drops Adwaita's margin.
pub fn install_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&format!(
        ".colibri-flat, .colibri-flat:backdrop, \
           .colibri-flat > revealer > box, .colibri-flat > revealer > box:backdrop {{ \
           background-color: var(--view-bg-color); }} \
         .colibri-flat > revealer > box {{ box-shadow: none; }} \
         paned > separator:hover {{ box-shadow: none; background-color: var(--accent-bg-color); }} \
         .colibri-toasts toast {{ margin: 0; }} {} {} {} {} {} {} {} {} {} {} {}",
        fade::css(),
        grid::css(),
        crate::tile::css(),
        crate::badges::css(),
        crate::compare::css(),
        crate::survey::css(),
        edit::css(),
        crate::slideshow::css(),
        crate::map::css(),
        crate::geotag::css(),
        crate::statusbar::css()
    ));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
