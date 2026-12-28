//! Opening a library: a folder here, or one elsewhere by its address, after edits not saved in
//! the library open are given up and its sidecar writes have landed, and putting it in the
//! window's place for the views (`views.rs`) and the recent libraries.

use crate::events;
use crate::source::Source;
use crate::window::{Window, name_of};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use violetear_core::Library;

/// A library elsewhere on its way to a window for as long as this is held, so a second pick of it
/// raises that window and connects no second time.
pub(crate) struct Connecting {
    all: Rc<RefCell<Vec<String>>>,
    address: String,
}

impl Drop for Connecting {
    fn drop(&mut self) {
        let mut all = self.all.borrow_mut();
        if let Some(at) = all.iter().position(|a| *a == self.address) {
            all.remove(at);
        }
    }
}

impl Window {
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
        self.leave_for(&root.display().to_string(), move |window| {
            window.open_now(&root)
        });
    }

    /// Open the library at `address`, a folder's path, an `ssh://` address or a Nextcloud
    /// folder's WebDAV address, as the recent libraries and the command line name them.
    pub(crate) fn open_address(self: &Rc<Self>, address: &str) {
        if violetear_api::ssh::is_remote(address) {
            crate::connect::ask(self, Some(address), true);
        } else if crate::shell::elsewhere(address) {
            crate::nextcloud::open(self, address);
        } else {
            self.open(Path::new(address));
        }
    }

    /// Note that the library at `address` is on its way here, until the answer is dropped.
    pub(crate) fn connecting_to(&self, address: &str) -> Connecting {
        self.connecting.borrow_mut().push(address.to_string());
        Connecting {
            all: self.connecting.clone(),
            address: address.to_string(),
        }
    }

    /// Whether the library at `address` is on its way here.
    pub(crate) fn awaits(&self, address: &str) -> bool {
        self.connecting.borrow().iter().any(|a| a == address)
    }

    /// Run `go` to open the library at `address`, unless another window has it open or connects
    /// to it, which comes up instead as one library never has two windows, this one going where
    /// it holds nothing (accent's "one vault never has two windows"), or this one connects to it
    /// already. The answer is whether such a window has it. A library opened from a window that has
    /// another lands in a window of its own (`show_source`), so `go` runs at once, and so it does
    /// for the same library, which keeps its edits, and where none is open, as at startup, so the
    /// first frame already shows the library, once a program in a shell that ends for it may.
    /// Where [`Window::here`] asks for it in place of the library open, `go` waits until that and
    /// the edits not saved are given up and the sidecar writes on their way have landed. For a
    /// library elsewhere `go` always runs at once, as all of this comes as it lands
    /// (`show_source`), since a program, an edit or a shot may come while it connects.
    pub(crate) fn leave_for(
        self: &Rc<Self>,
        address: &str,
        go: impl Fn(&Rc<Self>) + 'static,
    ) -> bool {
        if self.awaits(address) {
            return true;
        }
        let open = (self.shell.window_of(address)).filter(|w| !Rc::ptr_eq(w, self));
        if let Some(open) = open.or_else(|| self.shell.window_awaiting(address)) {
            self.replace.set(false);
            open.window.present();
            if self.library().is_none() && self.tabs().n_pages() == 0 {
                // A window that shows a dialog closes that alone.
                if let Some(dialog) = self.window.visible_dialog() {
                    dialog.force_close();
                }
                self.window.close();
            }
            return true;
        }
        // A folder a second launch names while the window asks what to give up, a window that
        // closes among them, opens in a window of its own, so the question stands as it was.
        if self.asks() && !crate::shell::elsewhere(address) && !self.is_open(address) {
            if let Some(beside) = self.shell.window_beside(self) {
                go(&beside);
            }
            return false;
        }
        let replace = self.here.get() && self.library().is_some() && !self.is_open(address);
        if crate::shell::elsewhere(address) {
            self.replace.set(replace);
            go(self);
            return false;
        }
        if !replace {
            // Whatever an ask before decided for a library that never landed.
            self.replace.set(false);
            match (self.is_open(address), self.library()) {
                // The same library opened again has its views made anew, the Camera tab's among
                // them.
                (true, _) => crate::terminal::leave(self, Some(address), |window| {
                    crate::camera::leave(window, go);
                }),
                (false, None) => crate::terminal::leave(self, Some(address), go),
                (false, _) => go(self),
            }
            return false;
        }
        self.give_up(Some(address), move |window| {
            window.replace.set(true);
            go(window);
        });
        false
    }

    /// Run `then`, which closes the window for `None` or shows the `library` at an address in
    /// place of the one open, once the user gives up what goes with that: the programs in shells,
    /// the edits not saved and the shots that cannot be saved, asked about in this order and each
    /// only where there is one. None of them goes before the last answer, so a Cancel at any
    /// question keeps them all.
    pub(crate) fn give_up(
        self: &Rc<Self>,
        library: Option<&str>,
        then: impl FnOnce(&Rc<Self>) + 'static,
    ) {
        if self.giving_up.borrow().strong_count() > 0 {
            return;
        }
        // Held by the questions, and gone with the last of them or a Cancel.
        let asking = Rc::new(());
        self.giving_up.replace(Rc::downgrade(&asking));
        let closes = library.is_none();
        crate::terminal::leave(self, library, move |window| {
            let weak = Rc::downgrade(window);
            window.edit.ask_to_discard(move || {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                window.once_written(move |window| {
                    crate::camera::leave(window, move |window| {
                        drop(asking);
                        window.edit.discard_all();
                        if closes {
                            crate::terminal::end_all(window);
                        }
                        then(window);
                    });
                });
            });
        });
    }

    /// Whether a question about what the window gives up waits for its answer.
    pub(crate) fn asks(&self) -> bool {
        self.giving_up.borrow().strong_count() > 0 || crate::terminal::asks(self)
    }

    /// Run `then` once the sidecar writes on their way have landed, at once where there are none,
    /// as the main loop never waits for them.
    pub(crate) fn once_written(self: &Rc<Self>, then: impl FnOnce(&Rc<Self>) + 'static) {
        if self.writes.is_idle() {
            return then(self);
        }
        let (weak, writes) = (Rc::downgrade(self), self.writes.clone());
        glib::spawn_future_local(async move {
            writes.run(|| ()).await;
            if let Some(window) = weak.upgrade() {
                window.once_written(then);
            }
        });
    }

    /// Put `source`, the library open connected again, in its place with its `events`, keeping
    /// the views, which ask the new link from now on.
    pub(crate) fn reconnected(
        self: &Rc<Self>,
        source: Source,
        events: std::sync::mpsc::Receiver<violetear_core::Event>,
    ) {
        self.put_library(source, events);
        self.refresh_soon();
    }

    /// Make `source` the library open with its `events`, counted in `opened` so an answer asked
    /// of the one before is dropped. The one before goes here, its worker with it.
    fn put_library(
        self: &Rc<Self>,
        source: Source,
        events: std::sync::mpsc::Receiver<violetear_core::Event>,
    ) {
        self.opened.set(self.opened.get() + 1);
        // The pass and the walk of the library before never say they ended, as its events no
        // longer land.
        self.count_batch(0, 0);
        self.walking.take();
        self.library.replace(Some(Arc::new(source)));
        events::start(self, events, self.opened.get());
        crate::content::share(&self.shell);
    }

    /// Open the canonical folder `root` as [`Self::open`] says, once the edits made in the library
    /// before have reached it.
    fn open_now(self: &Rc<Self>, root: &Path) {
        let root = root.to_path_buf();
        self.once_written(move |window| window.open_written(&root));
    }

    fn open_written(self: &Rc<Self>, root: &Path) {
        let name = name_of(root);
        match Library::open(root) {
            Ok((library, events)) => {
                // Stopped here where it goes, as a long query such as the duplicates scan may
                // hold it, and the same library's new worker waits for its old one.
                let goes = self.replace.get() || self.is_open(&root.display().to_string());
                let open = self.library.borrow().clone();
                if let Some(old) = open.as_deref().and_then(Source::local).filter(|_| goes) {
                    old.stop();
                }
                self.show_source(Source::Local(library), events)
            }
            Err(e) => self.toast(&format!("Cannot open {name}: {e}")),
        }
    }

    /// Whether the library open is the one at `address`, which a window with no library never
    /// has, as the folder of its file is no library.
    pub(crate) fn is_open(&self, address: &str) -> bool {
        let open = self.library.borrow();
        !self.loose.get() && open.as_ref().is_some_and(|open| open.address() == address)
    }

    /// Show the photo at `path` in the loupe of this window, which has no library, stepping
    /// through the photos of its folder, read from the folder with no index on disk and watched
    /// for what another tool changes there (`Library::loose`), as accent's window without a vault
    /// shows a file (user decision 2026-12-19). The views over a whole library are not offered (`actions::Facts`).
    pub(crate) fn show_file(self: &Rc<Self>, path: &Path) {
        let name = name_of(path);
        let (Some(folder), Some(rel)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return self.toast(&format!("Cannot open {name}"));
        };
        if violetear_core::Kind::of(path).is_none() || !path.is_file() {
            return self.toast(&format!("Cannot open {name}: it is not a photo or a video"));
        }
        let ino = |path: &Path| std::fs::metadata(path).map(|m| m.ino()).ok();
        let asked = ino(path);
        let (library, events) = match Library::loose(folder) {
            Ok(opened) => opened,
            Err(e) => return self.toast(&format!("Cannot open {name}: {e}")),
        };
        // The opening may have put a stopped rename back, and the photo then has its old name.
        let names = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let back = (names.filter(|_| !path.exists()))
            .find(|entry| ino(&entry.path()) == asked)
            .and_then(|entry| entry.file_name().into_string().ok());
        self.loose.set(true);
        self.put_library(Source::Local(library), events);
        self.title
            .set_subtitle(&crate::source::place_of(&folder.display().to_string()));
        self.show_library();
        self.pick_photo(back.as_deref().unwrap_or(rel), true);
    }

    /// Show `source`, opened with its `events`, in place of the library before it where
    /// [`Window::replace`] asks for that or none is open, else in a window of its own, and make
    /// it the newest recent library and the one reopened at startup. A connection that lands
    /// once another window has opened the library is let go and that window raised. One that lands
    /// here first asks about what it ends ([`Self::give_up`]) and is let go by a Cancel, or with a
    /// toast where the window asks something already.
    pub(crate) fn show_source(
        self: &Rc<Self>,
        source: Source,
        events: std::sync::mpsc::Receiver<violetear_core::Event>,
    ) {
        let address = source.address();
        let same = self.is_open(&address);
        let here = same || self.library().is_none() || self.replace.get();
        let taken = !same && self.shell.window_of(&address).is_some();
        if !crate::shell::elsewhere(&address) || !here || taken {
            return self.land(source, events);
        }
        // Not left behind by a Cancel, for the next library to land.
        self.replace.set(false);
        if self.asks() {
            let name = source.name();
            return self.toast(&format!("Cannot open {name} while a question is open"));
        }
        let land = move |window: &Rc<Self>| {
            window.replace.set(true);
            window.land(source, events);
        };
        match same {
            // Its edits stay, as the same library opened again keeps them.
            true => crate::terminal::leave(self, Some(&address), land),
            false => self.give_up(Some(&address), land),
        }
    }

    /// [`Self::show_source`] with nothing left to ask.
    fn land(
        self: &Rc<Self>,
        source: Source,
        events: std::sync::mpsc::Receiver<violetear_core::Event>,
    ) {
        let (name, address) = (source.name(), source.address());
        if let Some(open) = self
            .shell
            .window_of(&address)
            .filter(|w| !Rc::ptr_eq(w, self))
        {
            open.window.present();
            return;
        }
        let replace = self.replace.take();
        if self.library().is_some() && !self.is_open(&address) && !replace {
            if let Some(window) = self.shell.window_beside(self) {
                window.show_source(source, events);
            }
            return;
        }
        self.loose.set(false);
        // Until its first walk has landed, which a large library or one elsewhere takes a while
        // for.
        self.loading.replace(Some(self.busy.start()));
        self.connection_up();
        self.palette.open(Path::new(&address));
        self.put_library(source, events);
        self.title.set_title(&name);
        self.title.set_subtitle(&crate::source::place_of(&address));
        self.window.set_title(Some(&name));
        self.show_library();
        self.shell.update(|c| c.touch_library(Path::new(&address)));
    }

    /// Take `root` out of the recent libraries.
    pub(crate) fn forget(&self, root: &Path) {
        self.shell.update(|c| c.forget_library(root));
    }

    /// Ask for a photo and open it without a library (`Shell::open_file`).
    pub(crate) fn choose_file(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder().title("Open File").build().open(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(file) => {
                    if let (Some(window), Some(path)) = (weak.upgrade(), file.path()) {
                        window.shell.open_file(&window, &path);
                    }
                }
                Err(e) => tracing::debug!("open file: {e}"),
            },
        );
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
}
