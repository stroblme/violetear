//! Shells in tabs, after accent's terminal, so a user or an agent can work on the library's files
//! with `violetear-cli` beside the photos.
//!
//! `violetear-cli hold` holds every shell and the tab runs `violetear-cli attach <id>` in its pty
//! (`holder.rs`), so Close Tab ends the shell, while closing the window or opening another library
//! only lets go of it and the library opened again attaches it with its screen replayed
//! (`tabs.rs`). Paths and URLs in the output are links (`links.rs`).
//!
//! Handlers, gestures and actions hold the view and the term weakly, as GTK finalises by reference
//! count and a cycle would keep the pty, and with it the attach, alive after its tab has gone.

mod holder;
mod links;
mod tabs;

pub use tabs::{
    asks, close_page, end_all, ends_with, focused, install, leave, let_go, reattach, repaint, sweep,
};

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use vte4::{TerminalExt, TerminalExtManual};

/// Lines of scrollback, as many as the holder's screen model keeps.
const SCROLLBACK: i64 = 10_000;
/// The inset either side, a terminal being a grid and not prose.
const PAD: i32 = 12;
/// How far a zoom step moves the font, and the zooms it stays within.
const ZOOM_STEP: f64 = 0.1;
const ZOOMS: (f64, f64) = (0.5, 3.0);

/// One shell in a tab.
pub struct Term {
    /// The holder's name for the shell, sixteen hex digits.
    pub id: String,
    /// The root of the library the shell is for, which attaches it again as the library opens,
    /// and `None` without a library, which ends it with the window.
    pub library: Option<PathBuf>,
    /// The folder it started in, where a relative path in its output is read from until the
    /// shell reports another.
    cwd: PathBuf,
    pub page: adw::TabPage,
    pub view: vte4::Terminal,
    /// Whether the shell has ended, so its tab has nothing left to end.
    ended: Cell<bool>,
    /// The process VTE runs, once it runs.
    pid: Cell<Option<glib::Pid>>,
    links: links::Links,
    window: Weak<Window>,
    /// What keeps another violetear process from listing the shell too ([`holder::claim`]).
    _claim: Option<File>,
}

impl Term {
    /// Copy the selection as text, which a program's own colours would only clutter.
    pub fn copy(&self) {
        self.view.copy_clipboard_format(vte4::Format::Text);
    }

    pub fn paste(&self) {
        self.view.paste_clipboard();
    }

    /// The text on the screen and in the scrollback.
    #[cfg(feature = "bench")]
    pub fn text(&self) -> String {
        (self.view.text_format(vte4::Format::Text)).map_or_else(String::new, |t| t.to_string())
    }

    /// Whether VTE runs the tab's process yet.
    #[cfg(feature = "bench")]
    pub fn running(&self) -> bool {
        self.pid.get().is_some()
    }

    /// What runs in the shell, as `listing` has it where the holder holds it, `None` at its prompt.
    pub fn program(&self, listing: &str) -> Option<String> {
        // Of a held shell the tab itself runs the attach, which has nothing in front of it.
        holder::running(listing, &self.id)
            .or_else(|| self.pid.get().and_then(|pid| holder::foreground(pid.0)))
    }

    /// The folder a relative path in the output is read from: the one the shell last reported
    /// (OSC 7), else the one it started in.
    fn dir(&self) -> PathBuf {
        let told = self.view.current_directory_uri();
        let told = told.and_then(|uri| glib::filename_from_uri(&uri).ok());
        told.map_or_else(|| self.cwd.clone(), |(dir, _)| dir)
    }

    fn zoom(&self, by: Option<f64>) {
        let scale = by.map_or(1.0, |by| self.view.font_scale() + by);
        self.view.set_font_scale(scale.clamp(ZOOMS.0, ZOOMS.1));
    }
}

/// Make a shell's tab at the end of `window`'s tabs, titled `title` until the shell sets one. It
/// runs nothing until [`start`].
fn open(
    window: &Rc<Window>,
    id: String,
    library: Option<PathBuf>,
    cwd: PathBuf,
    title: Option<&str>,
    claim: Option<File>,
) -> Rc<Term> {
    let view = vte4::Terminal::new();
    view.set_scrollback_lines(SCROLLBACK);
    view.set_vexpand(true);
    view.set_hexpand(true);
    view.set_margin_start(PAD);
    view.set_margin_end(PAD);
    view.set_margin_top(PAD / 2);
    // An underline, so the character under the cursor stays readable, blinking as GNOME says.
    view.set_cursor_shape(vte4::CursorShape::Underline);
    view.set_cursor_blink_mode(vte4::CursorBlinkMode::System);
    // The scroller scrolls the scrollback in pixels, while a program reading the mouse, or the
    // alternate screen turning the wheel into arrow keys, still has the wheel first.
    view.set_enable_fallback_scrolling(false);
    view.set_scroll_unit_is_pixels(true);
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .focusable(false)
        .child(&view)
        .build();
    // Before the append, which maps a view on screen at once, so the first frame has the theme's
    // colours and never VTE's own.
    view.connect_map(paint);
    let page = window.tabs().append(&scroller);
    page.set_title(title.unwrap_or("Terminal"));
    page.set_icon(Some(&gio::ThemedIcon::new("utilities-terminal-symbolic")));
    view.connect_window_title_changed(glib::clone!(
        #[weak]
        page,
        move |view| {
            if let Some(text) = view.window_title().filter(|t| !t.is_empty()) {
                page.set_title(&text);
            }
        }
    ));
    let term = Rc::new(Term {
        id,
        library,
        cwd,
        page,
        view,
        ended: Cell::new(false),
        pid: Cell::new(None),
        links: links::Links::default(),
        window: Rc::downgrade(window),
        _claim: claim,
    });
    install_keys(&term);
    links::install(&term);
    term
}

/// The tab's own keys, taken before the shell hears them: Ctrl+Page Up and Down step through the
/// tabs, which `AdwTabView` would hear too late, and Ctrl+plus, Ctrl+minus, Ctrl+0 and
/// Ctrl+scroll zoom the font.
fn install_keys(term: &Rc<Term>) {
    let keys = gtk::ShortcutController::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let window = term.window.clone();
    let tab = move |next: bool| {
        let window = window.clone();
        gtk::CallbackAction::new(move |_, _| {
            if let Some(window) = window.upgrade() {
                match next {
                    true => window.tabs().select_next_page(),
                    false => window.tabs().select_previous_page(),
                };
            }
            glib::Propagation::Stop
        })
    };
    let weak = Rc::downgrade(term);
    let zoom = move |by: Option<f64>| {
        let weak = weak.clone();
        gtk::CallbackAction::new(move |_, _| {
            if let Some(term) = weak.upgrade() {
                term.zoom(by);
            }
            glib::Propagation::Stop
        })
    };
    let chords = [
        ("<Control>Page_Up", tab(false)),
        ("<Control>Page_Down", tab(true)),
        ("<Control>plus", zoom(Some(ZOOM_STEP))),
        ("<Control>equal", zoom(Some(ZOOM_STEP))),
        ("<Control>minus", zoom(Some(-ZOOM_STEP))),
        ("<Control>0", zoom(None)),
    ];
    for (accel, action) in chords {
        let trigger = gtk::ShortcutTrigger::parse_string(accel);
        keys.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
    }
    term.view.add_controller(keys);
    // The capture phase, as VTE binds Ctrl+scroll to a font scale of its own.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(term);
    wheel.connect_scroll(move |wheel, _, dy| {
        let ctrl = wheel
            .current_event_state()
            .contains(gdk::ModifierType::CONTROL_MASK);
        match weak.upgrade().filter(|_| ctrl) {
            Some(term) => {
                term.zoom(Some(-dy.signum() * ZOOM_STEP));
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
    term.view.add_controller(wheel);
}

/// Run the tab's `violetear-cli attach` once its view has settled on a size, so the replay is drawn
/// at the size it keeps, and tell `ended` the wait status the process ends with.
fn start(term: &Rc<Term>, ended: impl Fn(&Rc<Term>, i32) + 'static) {
    let weak = Rc::downgrade(term);
    term.view.connect_child_exited(move |_, status| {
        if let Some(term) = weak.upgrade() {
            term.ended.set(true);
            ended(&term, status);
        }
    });
    let cli = holder::cli();
    let (argv, env, cwd) =
        holder::command(cli.as_deref(), &term.id, term.library.as_deref(), &term.cwd);
    let weak = Rc::downgrade(term);
    when_laid_out(&term.view, move |view| {
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        // VTE adds these to the environment the tab has anyway.
        let env: Vec<&str> = env.iter().map(String::as_str).collect();
        view.spawn_async(
            vte4::PtyFlags::DEFAULT,
            cwd.as_deref().and_then(Path::to_str),
            &argv,
            &env,
            glib::SpawnFlags::DEFAULT,
            || {},
            -1,
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(pid) => {
                    if let Some(term) = weak.upgrade() {
                        term.pid.set(Some(pid));
                    }
                }
                Err(e) => tracing::warn!("Cannot start the terminal's shell: {e}"),
            },
        );
    });
}

/// Run `then` once `view` is mapped at a size that held for two frames, or at once where it is
/// laid out already. A tab behind another waits until it is first shown. The callback is handed
/// the view rather than holding it, which would be a cycle.
fn when_laid_out(view: &vte4::Terminal, then: impl FnOnce(&vte4::Terminal) + 'static) {
    if view.is_mapped() && view.height() > 0 {
        return then(view);
    }
    let then = Rc::new(Cell::new(Some(then)));
    let wait = move |view: &vte4::Terminal| {
        let (then, last) = (then.clone(), Cell::new((0, 0)));
        view.add_tick_callback(move |view, _| {
            // Hidden again first, so the next map waits afresh.
            if !view.is_mapped() {
                return glib::ControlFlow::Break;
            }
            let size = (view.width(), view.height());
            if size.1 == 0 || last.replace(size) != size {
                return glib::ControlFlow::Continue;
            }
            if let Some(then) = then.take() {
                then(view);
            }
            glib::ControlFlow::Break
        });
    };
    if view.is_mapped() {
        wait(view);
    }
    view.connect_map(wait);
}

/// Give `view` the theme's text, background and sixteen colours and the system's monospace font.
/// VTE's own palette is arithmetic, and a colour read off the widget would not follow Solarized.
fn paint(view: &vte4::Terminal) {
    let dark = adw::StyleManager::default().is_dark();
    let (fg, bg, palette) = crate::theme::terminal_colors(dark);
    let rgba = |hex: &str| gdk::RGBA::parse(hex).ok();
    let parsed: Vec<gdk::RGBA> = palette.iter().filter_map(|hex| rgba(hex)).collect();
    // VTE takes all sixteen or none, and asserts on any other count.
    let palette: Vec<&gdk::RGBA> = match parsed.len() == 16 {
        true => parsed.iter().collect(),
        false => Vec::new(),
    };
    view.set_colors(rgba(fg).as_ref(), rgba(bg).as_ref(), &palette);
    let font = adw::StyleManager::default().monospace_font_name();
    view.set_font(Some(&pango::FontDescription::from_string(&font)));
}

/// What `violetear-cli held` prints, for `VIOLETEAR_BENCH_SHELL`.
#[cfg(feature = "bench")]
pub fn held_listing() -> String {
    holder::listing()
}

/// What a window keeps of its terminals.
#[derive(Default)]
pub struct Terminals {
    open: RefCell<Vec<Rc<Term>>>,
    /// Whether the window has said that its shells are not held, which it says once.
    told_unheld: Cell<bool>,
    /// Whether the window is asking about its shells, which it does once at a time.
    asking: Cell<bool>,
}

impl Terminals {
    /// Whether `child` is the page of one of the shells, which stay in their window.
    pub fn shows(&self, child: &gtk::Widget) -> bool {
        self.open.borrow().iter().any(|t| t.page.child() == *child)
    }
}
