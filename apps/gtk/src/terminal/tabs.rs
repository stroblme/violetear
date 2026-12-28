//! Terminal tabs in the window: opened by `Ctrl+J` or a folder's Open in Terminal, ended by Close
//! Tab, let go with the window or the library, and attached again as their library opens.
//!
//! The holder lists a library's shells (`--owner` is its root), and each is written down with its
//! folder as well ([`holder::record`]), so a shell the holder lost, as to a reboot, starts again
//! there. The startup sweep ends the shells of a library no longer among the recent ones.

use super::{Term, holder, open, paint, start};
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gio, glib};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use vte4::TerminalExt;

impl Window {
    /// Open a shell in front, in the library's folder `rel`, at its root for `None`, or at home
    /// without a library, the keyboard on it.
    pub(crate) fn open_terminal(self: &Rc<Self>, rel: Option<&str>) {
        let open = self.library();
        let library = (open.as_ref().and_then(|l| l.local())).map(|l| l.root().to_path_buf());
        let cwd = match &library {
            Some(root) => root.join(rel.unwrap_or_default()),
            None => glib::home_dir(),
        };
        // ponytail: a library elsewhere gets a shell here in the home folder, where accent opens one
        // on the host.
        if open.is_some() && library.is_none() {
            self.toast("Shells run on this machine, so this one starts in your home folder");
        }
        let id = holder::new_id();
        let claim = library.as_ref().and_then(|_| holder::claim(&id).ok());
        let term = wire(self, id, library.clone(), cwd.clone(), None, claim);
        if let Some(root) = &library {
            holder::record(&term.id, root, &cwd);
        }
        self.bring_page(&term.page);
        // From an idle, as the page selected just now is not on screen to take the keyboard yet.
        let view = term.view.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(view) = view.upgrade() {
                view.grab_focus();
            }
        });
    }

    /// The window's terminals, in the order they were opened.
    #[cfg(feature = "bench")]
    pub fn terminals(&self) -> Vec<Rc<Term>> {
        self.terminals.open.borrow().clone()
    }
}

/// A shell's tab, opened behind the one in front and listed with the window's terminals, its
/// folder written down as the shell reports one. Any end of it closes its tab and forgets it, but
/// for an attach that failed on its own account, whose tab stays so its reason can be read, and
/// for a shell that another terminal shows, which lives on there and stays written down.
fn wire(
    window: &Rc<Window>,
    id: String,
    library: Option<PathBuf>,
    cwd: PathBuf,
    title: Option<&str>,
    claim: Option<File>,
) -> Rc<Term> {
    if holder::cli().is_none() && !window.terminals.told_unheld.replace(true) {
        window
            .toast("Shells end with their tab, as violetear-cli is not installed beside violetear");
    }
    let term = open(window, id, library, cwd, title, claim);
    let weak = Rc::downgrade(window);
    start(&term, move |term, status| {
        let code = (status & 0x7f == 0).then_some((status >> 8) & 0xff);
        let Some(window) = weak.upgrade().filter(|_| code != Some(holder::FAILED)) else {
            return;
        };
        // A tab let go is no longer listed, and its page is gone already.
        let listed = (window.terminals.open.borrow().iter()).any(|t| Rc::ptr_eq(t, term));
        if listed {
            if code == Some(holder::TAKEN) {
                unlist(&window, term);
                window.toast("This shell is open in another window");
            } else {
                holder::forget(&term.id);
            }
            window.close_tab(&term.page.child());
        }
    });
    if let Some(root) = term.library.clone() {
        let weak = Rc::downgrade(&term);
        term.view.connect_current_directory_uri_changed(move |_| {
            if let Some(term) = weak.upgrade() {
                holder::record(&term.id, &root, &term.dir());
            }
        });
    }
    window.terminals.open.borrow_mut().push(term.clone());
    term
}

/// Wire the terminals into `window`: Open in Terminal, Close Tab, the keyboard a focused shell
/// keeps and the window's going.
pub fn install(window: &Rc<Window>) {
    // Open in Terminal on a folder's row names its folder.
    let here = gio::SimpleAction::new("terminal-here", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(window);
    here.connect_activate(move |_, rel| {
        if let (Some(window), Some(rel)) = (weak.upgrade(), rel.and_then(|v| v.str())) {
            window.open_terminal(Some(rel));
        }
    });
    window.window.add_action(&here);

    // A focused shell keeps the keyboard, so the application's chords are taken away as it gets
    // it and given back as it leaves, and the primary menu's F10 with them, which a program such
    // as mc binds.
    let weak = Rc::downgrade(window);
    window.window.connect_focus_widget_notify(move |win| {
        let focus = gtk::prelude::GtkWindowExt::focus(win);
        let in_terminal = focus.is_some_and(|w| w.is::<vte4::Terminal>());
        if let Some(app) = win.application() {
            crate::actions::sync_accels(&app, in_terminal);
        }
        if let Some(window) = weak.upgrade() {
            window.menu.set_primary(!in_terminal);
        }
    });

    // A window that goes ends the shells of no library, which nothing would attach again, and
    // lets go of the rest. Connected after every question (`Window::give_up` asks about these), so
    // only a window that really closes gets here, and at once, as the process may go with it.
    let weak = Rc::downgrade(window);
    window.window.connect_close_request(move |_| {
        if let Some(window) = weak.upgrade() {
            for term in window.terminals.open.take() {
                if term.library.is_none() && !term.ended.get() {
                    holder::kill(&term.id, true);
                }
            }
        }
        glib::Propagation::Proceed
    });
}

/// Take `term` off the window's terminals.
fn unlist(window: &Window, term: &Rc<Term>) {
    let mut open = window.terminals.open.borrow_mut();
    open.retain(|t| !Rc::ptr_eq(t, term));
}

/// Take `term` off the window's terminals and end its shell, as its tab closes, at once with
/// `wait` ([`holder::kill`]).
fn end(window: &Window, term: &Rc<Term>, wait: bool) {
    unlist(window, term);
    holder::forget(&term.id);
    if !term.ended.get() {
        holder::kill(&term.id, wait);
    }
}

/// Whether the shells of `terms`, about to end, may: `None` once the holder says that each is at
/// its prompt, else what the user answers under `heading` where a program runs in one, as accent
/// asks before it ends a terminal editor.
async fn may_end(window: &Weak<Window>, terms: &[Rc<Term>], heading: &str) -> Option<bool> {
    let listing = off_thread("held shells", holder::listing).await;
    let listing = listing.unwrap_or_default();
    let mut running = (terms.iter())
        .filter(|term| !term.ended.get())
        .filter_map(|term| term.program(&listing));
    let first = running.next()?;
    let body = match running.count() {
        0 => format!("This ends {first}"),
        more => format!("This ends the programs in {} terminals", more + 1),
    };
    let parent = window.upgrade()?.window.clone();
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("close", "_Close")]);
    dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
    Some(dialog.choose_future(Some(&parent)).await == "close")
}

/// Close `term`'s tab once its shell may end ([`may_end`]). A shell that ended meanwhile, or a tab
/// let go, closes whatever the answer.
fn ask_close(window: &Rc<Window>, term: Rc<Term>) {
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let terms = std::slice::from_ref(&term);
        let close = may_end(&weak, terms, "Close Terminal?").await != Some(false);
        let Some(window) = weak.upgrade() else {
            return;
        };
        let listed = (window.terminals.open.borrow().iter()).any(|t| Rc::ptr_eq(t, &term));
        let close = close || !listed || term.ended.get();
        if close && listed {
            end(&window, &term, false);
        }
        if let Some(tabs) = window.view_of(&term.page) {
            tabs.close_page_finish(&term.page, close);
        }
    });
}

/// The shells `window` ends as it goes or shows another library, those of no library, which
/// nothing would attach again, and any that no holder holds.
fn ending(window: &Window) -> Vec<Rc<Term>> {
    let held = holder::cli().is_some();
    (window.terminals.open.borrow().iter())
        .filter(|t| !t.ended.get() && (t.library.is_none() || !held))
        .cloned()
        .collect()
}

/// Whether a shell ends with `window`.
pub fn ends_with(window: &Window) -> bool {
    !ending(window).is_empty()
}

/// End the shells that end with `window`, which is about to close, so the close asks nothing about
/// them.
pub fn end_all(window: &Window) {
    for term in ending(window) {
        end(window, &term, true);
        window.close_tab(&term.page.child());
    }
}

/// Whether `window` is asking about its shells ([`leave`]).
pub fn asks(window: &Window) -> bool {
    window.terminals.asking.get()
}

/// Run `then`, which shows the `library` at an address in `window` or closes it for `None`, once
/// the shells that end for it may ([`may_end`]), at once where none does. It ends nothing itself,
/// so it goes before a question whose answer does, and a Cancel here loses nothing.
pub fn leave(window: &Rc<Window>, library: Option<&str>, then: impl FnOnce(&Rc<Window>) + 'static) {
    let mut ending = ending(window);
    if let Some(address) = library {
        ending.retain(|t| t.library.as_deref() != Some(Path::new(address)));
    }
    let heading = match (library, ending.len()) {
        (_, 0) => return then(window),
        (None, _) => "Close Window?",
        (_, 1) => "Close Terminal?",
        _ => "Close Terminals?",
    };
    if window.terminals.asking.replace(true) {
        return;
    }
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let may = may_end(&weak, &ending, heading).await;
        if let Some(window) = weak.upgrade() {
            window.terminals.asking.set(false);
            if may != Some(false) {
                then(&window);
            }
        }
    });
}

/// Close Tab ends the tab's shell, the × and Ctrl+W alike, asking first where a program runs in
/// it, while a tab let go is listed no longer and ends nothing. Each pane asks it of a tab of its
/// own closing (`panes.rs`).
pub fn close_page(window: &Rc<Window>, page: &adw::TabPage) -> glib::Propagation {
    let term = (window.terminals.open.borrow().iter())
        .find(|t| &t.page == page)
        .cloned();
    match term {
        Some(term) if !term.ended.get() => {
            ask_close(window, term);
            glib::Propagation::Stop
        }
        Some(term) => {
            end(window, &term, false);
            glib::Propagation::Proceed
        }
        None => glib::Propagation::Proceed,
    }
}

/// Let go of the shells of every library but the one at `root`, which `window` is about to show,
/// ending those of no library. A library elsewhere has no shells of its own (`None`).
pub fn let_go(window: &Window, root: Option<&Path>) {
    let gone: Vec<Rc<Term>> = {
        let mut open = window.terminals.open.borrow_mut();
        let (kept, gone) =
            (open.drain(..)).partition(|t| root.is_some() && t.library.as_deref() == root);
        *open = kept;
        gone
    };
    for term in gone {
        if term.library.is_none() && !term.ended.get() {
            holder::kill(&term.id, false);
        }
        window.close_tab(&term.page.child());
    }
}

/// Attach again, each in a tab behind the one in front, the shells of the library at `root` that
/// no tab shows yet: those the holder keeps, oldest first, then those written down that it lost,
/// which start again in the folder they were last in. Each attaches once it is first shown, so
/// its screen is replayed at the size it keeps. One that another terminal shows or another
/// violetear process lists ([`holder::claim`]) stays there, and is looked at a second time in case
/// that was a window closed just now.
pub fn reattach(window: &Rc<Window>, root: &Path) {
    let (weak, nth, root) = (
        Rc::downgrade(window),
        window.opened.get(),
        root.to_path_buf(),
    );
    glib::spawn_future_local(async move {
        for again in [true, false] {
            let found = off_thread("held shells", || (holder::listing(), holder::recorded()));
            let Some((listing, recorded)) = found.await else {
                return;
            };
            let Some(window) = weak.upgrade().filter(|w| w.opened.get() == nth) else {
                return;
            };
            let listed = |id: &str| (window.terminals.open.borrow().iter()).any(|t| t.id == id);
            let held = holder::held_of(&listing, &root);
            let lost: Vec<_> = (recorded.into_iter())
                .filter(|r| r.root == root && !held.iter().any(|h| h.id == r.id))
                .map(|r| (r.id, String::new(), r.dir))
                .collect();
            let mut elsewhere = held.iter().any(|h| h.attached && !listed(&h.id));
            let held =
                (held.into_iter().filter(|h| !h.attached)).map(|h| (h.id, h.title, root.clone()));
            for (id, title, dir) in held.chain(lost) {
                if listed(&id) {
                    continue;
                }
                let claim = holder::claim(&id);
                if matches!(claim, Err(TryLockError::WouldBlock)) {
                    elsewhere = true;
                    continue;
                }
                let title = Some(title.as_str()).filter(|t| !t.is_empty());
                wire(&window, id, Some(root.clone()), dir, title, claim.ok());
            }
            if !again || !elsewhere {
                return;
            }
            drop(window);
            glib::timeout_future_seconds(1).await;
        }
    });
}

/// End the shells written down for a library no longer among the recent ones, which nothing
/// would attach again, as `shell` starts, and forget them with those the holder lost. Only
/// shells this state directory wrote down go, so a run on another one leaves them alone.
pub fn sweep(shell: &Rc<crate::shell::Shell>) {
    let weak = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        // The holder is asked only where a shell is written down, so a start without any runs
        // no violetear-cli.
        let found = off_thread("held shells", || {
            let recorded = holder::recorded();
            (!recorded.is_empty()).then(|| (holder::listing(), recorded))
        });
        let (Some(Some((listing, recorded))), Some(shell)) = (found.await, weak.upgrade()) else {
            return;
        };
        // Read now, so a library opened meanwhile counts as recent.
        let recent = shell.config.borrow().recent_libraries.clone();
        for (id, held) in holder::swept(&listing, &recorded, &recent) {
            if held {
                tracing::info!("Ending the held shell {id} of a library no longer recent");
                holder::kill(&id, false);
            }
            holder::forget(&id);
        }
    });
}

/// Give every terminal of `window` the theme's colours again.
pub fn repaint(window: &Window) {
    for term in window.terminals.open.borrow().iter() {
        paint(&term.view);
    }
}

/// The terminal that has the keyboard in `window`.
pub fn focused(window: &Window) -> Option<Rc<Term>> {
    let focus = gtk::prelude::GtkWindowExt::focus(&window.window)?;
    let open = window.terminals.open.borrow();
    open.iter()
        .find(|t| focus == *t.view.upcast_ref::<gtk::Widget>())
        .cloned()
}
