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
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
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
        // ponytail: a shell on the host waits for a later phase, so a library elsewhere gets one
        // here in the home folder.
        if open.is_some() && library.is_none() {
            self.toast("Shells run on this machine, so this one starts in your home folder");
        }
        let term = wire(self, holder::new_id(), library.clone(), cwd.clone(), None);
        if let Some(root) = &library {
            holder::record(&term.id, root, &cwd);
        }
        self.tabs.set_selected_page(&term.page);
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

    /// Open the photo at `rel` in the loupe, showing its folder in the grid first where the grid
    /// does not list it, with no search to leave it out, or the top of the closed stack that
    /// hides it, which stands for it.
    pub(crate) fn reveal(self: &Rc<Self>, rel: &str) {
        let Some(grid) = self.grid() else {
            return;
        };
        if let Some(position) = grid.shown_at(rel) {
            return self.open_loupe(position);
        }
        grid.search.set_text("");
        self.show_folder(rel.rsplit_once('/').map_or("", |(folder, _)| folder));
        // Once the grid's answer lists it, from an idle, as the store is still being changed and
        // the stacks are laid out after it.
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let (weak, slot, wanted) = (Rc::downgrade(self), handler.clone(), rel.to_string());
        let id = grid.store.connect_items_changed(move |_, _, _, _| {
            let (weak, slot, wanted) = (weak.clone(), slot.clone(), wanted.clone());
            glib::idle_add_local_once(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let Some(grid) = window.grid() else {
                    return;
                };
                if let Some(at) = grid.shown_at(&wanted)
                    && let Some(id) = slot.take()
                {
                    grid.store.disconnect(id);
                    window.open_loupe(at);
                }
            });
        });
        handler.replace(Some(id));
        // A photo the grid never lists is given up on.
        let store = grid.store.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(5), move || {
            if let (Some(store), Some(id)) = (store.upgrade(), handler.take()) {
                store.disconnect(id);
            }
        });
    }
}

/// A shell's tab, opened behind the one in front and listed with the window's terminals, its
/// folder written down as the shell reports one. Any end of it closes its tab and forgets it, but
/// for an attach that failed on its own account, whose tab stays so its reason can be read.
fn wire(
    window: &Rc<Window>,
    id: String,
    library: Option<PathBuf>,
    cwd: PathBuf,
    title: Option<&str>,
) -> Rc<Term> {
    if holder::cli().is_none() && !window.terminals.told_unheld.replace(true) {
        window.toast("Shells end with their tab, as colibri-cli is not installed beside colibri");
    }
    let term = open(window, id, library, cwd, title);
    let weak = Rc::downgrade(window);
    start(&term, move |term, status| {
        let failed = status & 0x7f == 0 && (status >> 8) & 0xff == holder::FAILED;
        let Some(window) = weak.upgrade().filter(|_| !failed) else {
            return;
        };
        // A tab let go is no longer listed, and its page is gone already.
        let listed = (window.terminals.open.borrow().iter()).any(|t| Rc::ptr_eq(t, term));
        if listed {
            // ponytail: an attach another window took the shell over from ends with 0 too, which
            // forgets a live shell until it next reports a folder.
            holder::forget(&term.id);
            window.tabs.close_page(&term.page);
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

    // Close Tab ends the tab's shell, the × and Ctrl+W alike, asking first where a program runs
    // in it, while a tab let go is listed no longer and ends nothing.
    let weak = Rc::downgrade(window);
    window.tabs.connect_close_page(move |_, page| {
        let Some(window) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let term = (window.terminals.open.borrow().iter())
            .find(|t| &t.page == page)
            .cloned();
        match term {
            Some(term) if !term.ended.get() && holder::cli().is_some() => {
                ask_close(&window, term);
                glib::Propagation::Stop
            }
            Some(term) => {
                end(&window, &term);
                glib::Propagation::Proceed
            }
            None => glib::Propagation::Proceed,
        }
    });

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
    // lets go of the rest. Connected after the question about unsaved edits, so only a window
    // that really closes gets here, and at once, as the process may go with it.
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

/// Take `term` off the window's terminals and end its shell, as its tab closes.
fn end(window: &Window, term: &Rc<Term>) {
    window
        .terminals
        .open
        .borrow_mut()
        .retain(|t| !Rc::ptr_eq(t, term));
    holder::forget(&term.id);
    if !term.ended.get() {
        holder::kill(&term.id, false);
    }
}

/// Close `term`'s tab once the holder says its shell is at its prompt, or once the user agrees
/// where a program runs in it, which closing ends, as accent asks before it ends a terminal
/// editor. A shell that ended meanwhile, or a tab let go, closes whatever the answer.
fn ask_close(window: &Rc<Window>, term: Rc<Term>) {
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let listing = off_thread("held shells", holder::listing).await;
        let running = holder::running(&listing.unwrap_or_default(), &term.id);
        let mut close = true;
        if let Some(program) = running.filter(|_| !term.ended.get()) {
            let Some(parent) = weak.upgrade().map(|w| w.window.clone()) else {
                return;
            };
            let dialog = adw::AlertDialog::builder()
                .heading("Close Terminal?")
                .body(format!(
                    "{program} is still running, and closing the terminal ends it"
                ))
                .close_response("cancel")
                .default_response("cancel")
                .build();
            dialog.add_responses(&[("cancel", "_Cancel"), ("close", "_Close")]);
            dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
            close = dialog.choose_future(Some(&parent)).await == "close";
        }
        let Some(window) = weak.upgrade() else {
            return;
        };
        let listed = (window.terminals.open.borrow().iter()).any(|t| Rc::ptr_eq(t, &term));
        let close = close || !listed || term.ended.get();
        if close && listed {
            end(&window, &term);
        }
        window.tabs.close_page_finish(&term.page, close);
    });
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
        window.tabs.close_page(&term.page);
    }
}

/// Attach again, each in a tab behind the one in front, the shells of the library at `root` that
/// no tab shows yet: those the holder keeps, oldest first, then those written down that it lost,
/// which start again in the folder they were last in. Each attaches once it is first shown, so
/// its screen is replayed at the size it keeps.
pub fn reattach(window: &Rc<Window>, root: &Path) {
    let (weak, nth, root) = (
        Rc::downgrade(window),
        window.opened.get(),
        root.to_path_buf(),
    );
    glib::spawn_future_local(async move {
        let found = off_thread("held shells", || (holder::listing(), holder::recorded()));
        let Some((listing, recorded)) = found.await else {
            return;
        };
        let Some(window) = weak.upgrade().filter(|w| w.opened.get() == nth) else {
            return;
        };
        let held = holder::held_of(&listing, &root);
        let lost: Vec<_> = (recorded.into_iter())
            .filter(|r| r.root == root && !held.iter().any(|h| h.id == r.id))
            .map(|r| (r.id, String::new(), r.dir))
            .collect();
        let held = (held.into_iter()).map(|h| (h.id, h.title, root.clone()));
        for (id, title, dir) in held.chain(lost) {
            let shown = (window.terminals.open.borrow().iter()).any(|t| t.id == id);
            if !shown {
                let title = Some(title.as_str()).filter(|t| !t.is_empty());
                wire(&window, id, Some(root.clone()), dir, title);
            }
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
        // no colibri-cli.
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
