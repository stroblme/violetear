//! One process, one config, after accent's `Shell`.
//!
//! The shell holds the config every window applies, so a change made anywhere takes effect in
//! every window at once. It writes the config a second after the last change, takes in a hand
//! edit of `config.toml` as it lands, and answers the command line, a second launch's included.

use crate::content;
use crate::source::Source;
use crate::theme;
use crate::window::Window;
use crate::work::Later;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use violetear_core::config::{Config, ConfigFile};

/// How long a change waits to be written, so a run of picks is one write.
const CONFIG_WRITE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Shell {
    pub config: RefCell<Config>,
    /// What the windows last applied, which the next change is compared with.
    applied: RefCell<Config>,
    file: RefCell<ConfigFile>,
    /// The write [`Shell::save_soon`] has scheduled and not yet done.
    write: Later,
    /// Watches `config.toml` for someone else's edits, kept so it lives as long as the shell.
    monitor: RefCell<Option<gio::FileMonitor>>,
    /// Whether a file that does not parse has been said, until it parses again.
    broken: Cell<bool>,
    /// Whether startup moved a file that did not parse aside, which the first window says.
    aside: Cell<bool>,
    /// The keys of `config.toml` this violetear does not keep that a window has named.
    named: RefCell<Vec<String>>,
    windows: RefCell<Vec<Rc<Window>>>,
    /// The download of content search's model and what shares it (`content.rs`).
    pub(crate) fetching: content::Fetching,
}

impl Shell {
    /// Read the config, put its theme in force and watch the file. In the primary instance only,
    /// as a second launch forwards its command line here and reads nothing.
    pub fn start(self: &Rc<Self>) {
        let (config, broken) = self.file.borrow_mut().load();
        self.aside.set(broken.is_some());
        theme::apply(config.theme);
        self.applied.replace(config.clone());
        self.config.replace(config);
        self.watch();
        // A config that did not parse lists no recent library, which would end every shell.
        if broken.is_none() {
            crate::terminal::sweep(self);
        }
    }

    /// New Window, the `app.new-window` action the launcher's menu and the palette run, after
    /// accent's: the start screen, as a library with a window of its own would only raise it.
    pub fn install_app_actions(self: &Rc<Self>, app: &adw::Application) {
        let action = gio::SimpleAction::new("new-window", None);
        let shell = Rc::downgrade(self);
        action.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| {
                if let Some(shell) = shell.upgrade() {
                    shell.start_screen(&app);
                }
            }
        ));
        app.add_action(&action);
    }

    /// Present a window on the start screen, the one there is already, as there is only ever one.
    fn start_screen(self: &Rc<Self>, app: &adw::Application) {
        let empty = (self.windows.borrow().iter())
            .find(|w| w.library().is_none() && w.tabs().n_pages() == 0)
            .cloned();
        empty
            .unwrap_or_else(|| self.new_window(app))
            .window
            .present();
    }

    /// Open what the command line names in the window, built if there is none yet: the folder
    /// given, else the library it was last on, if that is still there. `--new-window` presents
    /// the start screen. A folder another window has open raises it, and one the window has no
    /// room for opens in a window of its own (`Window::leave_for`).
    pub fn command_line(
        self: &Rc<Self>,
        app: &adw::Application,
        command_line: &gio::ApplicationCommandLine,
    ) -> glib::ExitCode {
        let args = command_line.arguments();
        if args.iter().any(|arg| arg == "--new-window") {
            self.start_screen(app);
            return glib::ExitCode::SUCCESS;
        }
        let folder = match args.get(1) {
            // A library elsewhere is its address, as typed.
            Some(arg) if elsewhere(&arg.to_string_lossy()) => {
                Some(arg.to_string_lossy().into_owned())
            }
            Some(arg) => match resolve(command_line, arg) {
                // Files hands over every photo picked at once.
                Some(file) if file.is_file() => {
                    let rest = args[2..]
                        .iter()
                        .filter_map(|arg| resolve(command_line, arg));
                    let named: Vec<PathBuf> = std::iter::once(file).chain(rest).collect();
                    let photos = firsts(&named);
                    // A file that is no photo opens to say so.
                    if photos.is_empty() {
                        self.open_file_in(app, &named[0]);
                    }
                    for photo in photos {
                        self.open_file_in(app, photo);
                    }
                    return glib::ExitCode::SUCCESS;
                }
                Some(folder) => Some(folder.display().to_string()),
                None => return glib::ExitCode::FAILURE,
            },
            None => None,
        };
        let open = self.windows.borrow().first().cloned();
        let window = open.clone().unwrap_or_else(|| self.new_window(app));
        // Only a window built here picks up the library it was last on.
        let last = (self.config.borrow().last_library.clone())
            .map(|last| last.display().to_string())
            .filter(|last| open.is_none() && (elsewhere(last) || Path::new(last).is_dir()));
        // Before the opening, which raises the window that takes the library.
        window.window.present();
        if let Some(address) = folder.or(last) {
            window.open_address(&address);
        }
        glib::ExitCode::SUCCESS
    }

    /// Open the recent library at `address` picked in `from`, in a window of its own as any
    /// library opened from a window that has one (`Window::leave_for`), so `from` keeps its
    /// library and its edits (user decision 2026-12-17), or in `from` itself where `here`, as
    /// accent's Shift+Return opens a vault in place of the window's own.
    pub fn open_recent(self: &Rc<Self>, from: &Rc<Window>, address: &str, here: bool) {
        from.here.set(here);
        from.open_address(address);
        from.here.set(false);
    }

    /// Open the photo at `path`, picked in `from` by Open File…, as [`Self::open_file_in`] does.
    pub(crate) fn open_file(self: &Rc<Self>, from: &Window, path: &Path) {
        if let Some(app) = from.window.application().and_downcast::<adw::Application>() {
            self.open_file_in(&app, path);
        }
    }

    /// Open the photo at `path` in the loupe of the window whose library holds it, a window with
    /// no library of its folder's among them, else in a window with no library of its own, the
    /// start screen where one is up (`Window::show_file`).
    fn open_file_in(self: &Rc<Self>, app: &adw::Application, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let windows = self.windows.borrow().clone();
        let holding = windows.iter().find_map(|w| {
            let root = w.library()?.local()?.root().to_path_buf();
            Some((w, rel_in(&root, &path, w.loose.get())?))
        });
        if let Some((window, rel)) = holding {
            window.window.present();
            return window.pick_photo(&rel, true);
        }
        let empty = (windows.iter())
            .find(|w| w.library().is_none() && w.tabs().n_pages() == 0)
            .cloned();
        let window = empty.unwrap_or_else(|| self.new_window(app));
        window.window.present();
        window.show_file(&path);
    }

    /// The window whose view or shell `child` is the page of.
    pub(crate) fn owner_of(&self, child: &gtk::Widget) -> Option<Rc<Window>> {
        (self.windows.borrow().iter())
            .find(|w| w.owns(child))
            .cloned()
    }

    /// The tab view a dragged tab was let go on, in whichever window.
    pub(crate) fn landing(&self) -> Option<adw::TabView> {
        let windows = self.windows.borrow();
        (windows.iter()).find_map(|w| Some(w.landing.borrow().as_ref()?.0.tabs.clone()))
    }

    /// Whether the pointer is over one of the windows, where a tab let go on nothing that takes
    /// it goes back rather than into a window of its own, after accent's. Asked of each window's
    /// surface, as the surface under the pointer on X11 is the drag's icon.
    pub(crate) fn pointer_inside(&self) -> bool {
        let pointer = (gtk::gdk::Display::default())
            .and_then(|display| display.default_seat())
            .and_then(|seat| seat.pointer());
        let Some(pointer) = pointer else {
            return false;
        };
        let windows = self.windows.borrow();
        (windows.iter())
            .filter_map(|w| w.window.surface())
            .any(|surface| {
                surface.device_position(&pointer).is_some_and(|(x, y, _)| {
                    (0.0..f64::from(surface.width())).contains(&x)
                        && (0.0..f64::from(surface.height())).contains(&y)
                })
            })
    }

    /// The library open in each window.
    pub(crate) fn libraries(&self) -> Vec<Arc<Source>> {
        let windows = self.windows.borrow();
        windows.iter().filter_map(|w| w.library()).collect()
    }

    /// The folders the windows' FTP receivers land shots in.
    pub(crate) fn receiving(&self) -> Vec<PathBuf> {
        let windows = self.windows.borrow();
        (windows.iter())
            .filter_map(|w| w.camera.borrow().as_ref()?.receiving())
            .collect()
    }

    /// The window that has the library at `address` open.
    pub(crate) fn window_of(&self, address: &str) -> Option<Rc<Window>> {
        (self.windows.borrow().iter())
            .find(|w| w.is_open(address))
            .cloned()
    }

    /// The window the library at `address`, one elsewhere, is on its way to.
    pub(crate) fn window_awaiting(&self, address: &str) -> Option<Rc<Window>> {
        (self.windows.borrow().iter())
            .find(|w| w.awaits(address))
            .cloned()
    }

    /// A window for a library or a file opened from `from`: the start screen where one is up,
    /// which gives way to it as accent's does, else a new one.
    pub(crate) fn window_beside(self: &Rc<Self>, from: &Window) -> Option<Rc<Window>> {
        let empty = (self.windows.borrow().iter())
            .find(|w| !std::ptr::eq(w.as_ref(), from) && w.library().is_none())
            .filter(|w| w.tabs().n_pages() == 0)
            .cloned();
        let app = from
            .window
            .application()
            .and_downcast::<adw::Application>()?;
        let window = empty.unwrap_or_else(|| self.new_window(&app));
        window.window.present();
        Some(window)
    }

    fn new_window(self: &Rc<Self>, app: &adw::Application) -> Rc<Window> {
        let window = Window::build(app, self);
        let shell = Rc::downgrade(self);
        window.window.connect_close_request(move |closed| {
            if let Some(shell) = shell.upgrade() {
                shell.windows.borrow_mut().retain(|w| w.window != *closed);
            }
            glib::Propagation::Proceed
        });
        if self.aside.take() {
            window.toast("Cannot read config.toml. It is kept as config.toml.broken");
        }
        self.name_unknown(&window);
        self.windows.borrow_mut().push(window.clone());
        // Only the first window drives a drill, as a drill may open others.
        #[cfg(feature = "bench")]
        if self.windows.borrow().len() == 1 {
            crate::bench::install_bench_hooks(&window);
        }
        window
    }

    /// The windows open, for the drills.
    #[cfg(feature = "bench")]
    pub fn windows(&self) -> Vec<Rc<Window>> {
        self.windows.borrow().clone()
    }

    /// Change the config, apply it to every window and write it a second later.
    pub fn update(self: &Rc<Self>, change: impl FnOnce(&mut Config)) {
        change(&mut self.config.borrow_mut());
        self.apply();
        self.save_soon();
    }

    /// Apply the config to every window, each redoing only what moved since the last apply.
    fn apply(self: &Rc<Self>) {
        let config = self.config.borrow().clone();
        let old = self.applied.replace(config.clone());
        // The theme is the display's rather than a window's, so it goes on once.
        if old.theme != config.theme {
            theme::apply(config.theme);
            crate::map::restyle();
        }
        let windows = self.windows.borrow().clone();
        for window in windows {
            window.apply_config(&old, &config);
        }
        // The switch, the end of its download, Restore Defaults and a hand edit all come by here.
        if old.content_search != config.content_search {
            content::share(self);
            self.refresh_prefs();
        }
    }

    /// Set every window's Preferences to the config and to the download under way, and its search
    /// to whether the photos can be searched by content.
    pub(crate) fn refresh_prefs(&self) {
        let windows = self.windows.borrow().clone();
        for window in windows {
            window.refresh_prefs();
        }
    }

    /// The window the user is in, or the first one while they are in none.
    pub(crate) fn front(&self) -> Option<Rc<Window>> {
        let windows = self.windows.borrow();
        let active = windows.iter().find(|w| w.window.is_active());
        active.or(windows.first()).cloned()
    }

    /// Give every window's terminals the theme's colours again, as the system turns light or dark.
    pub fn repaint_terminals(&self) {
        for window in self.windows.borrow().iter() {
            crate::terminal::repaint(window);
        }
    }

    /// Write the config a second after the last change, one write for a run of them.
    fn save_soon(self: &Rc<Self>) {
        let shell = Rc::downgrade(self);
        self.write.after(CONFIG_WRITE, move || {
            if let Some(shell) = shell.upgrade() {
                shell.save();
            }
        });
    }

    /// Do a write [`Self::save_soon`] still has waiting, and the windows' sidecar writes on
    /// their way, now, and stop a download, as the process is ending.
    pub fn flush(&self) {
        if self.write.cancel() {
            self.save();
        }
        for window in self.windows.borrow().iter() {
            window.writes.flush();
        }
        self.fetching.end();
    }

    /// Write the config, unless the file holds a change not taken in yet, which
    /// [`Self::file_changed`] merges or says cannot be read.
    fn save(&self) {
        match self.file.borrow_mut().save(&self.config.borrow()) {
            Ok(true) => {}
            Ok(false) => tracing::debug!("config.toml changed on disk, so the write waits for it"),
            Err(e) => tracing::warn!("Cannot save the config: {e}"),
        }
    }

    /// Watch `config.toml` for someone else's edits; [`ConfigFile::reread`] tells them from the
    /// echo of violetear's own writes.
    fn watch(self: &Rc<Self>) {
        let file = gio::File::for_path(self.file.borrow().path());
        let monitor = match file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            Ok(monitor) => monitor,
            Err(e) => return tracing::warn!("Cannot watch config.toml: {e}"),
        };
        let shell = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, event| {
            // The settled write, and the rename an atomic save lands as: an in-place write is
            // seen half done before that.
            let settled = matches!(
                event,
                gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Created
            );
            if let Some(shell) = shell.upgrade().filter(|_| settled) {
                shell.file_changed();
            }
        });
        self.monitor.replace(Some(monitor));
    }

    /// Take in a hand edit under the changes not yet written, applying only what moved. A file
    /// that does not parse is said once, keeps the running settings and holds every write back
    /// until it parses again.
    fn file_changed(self: &Rc<Self>) {
        let ours = self.config.borrow().clone();
        let reread = self.file.borrow_mut().reread(&ours);
        match reread {
            // Back to the text violetear last had, so what changed meanwhile can be written now.
            Ok(None) => {
                if self.broken.replace(false) {
                    self.save_soon();
                }
            }
            Ok(Some(taken)) => {
                self.broken.set(false);
                self.config.replace(taken.config);
                self.apply();
                let windows = self.windows.borrow().clone();
                let window = (windows.iter().find(|w| w.window.is_active())).or(windows.first());
                if let Some(window) = window {
                    self.name_unknown(window);
                }
                for window in windows {
                    window.refresh_prefs();
                }
                match taken.unwritten {
                    true => self.save_soon(),
                    // A write still waiting has nothing left of ours to carry.
                    false => {
                        self.write.cancel();
                    }
                }
            }
            Err(e) => {
                if self.broken.replace(true) {
                    return;
                }
                tracing::warn!("{e}; keeping the running settings, and not writing the file");
                let windows = self.windows.borrow();
                let window = (windows.iter().find(|w| w.window.is_active())).or(windows.first());
                if let Some(window) = window {
                    window.toast("Cannot read config.toml. Fix the file to save your changes");
                }
            }
        }
    }

    /// Name in `window` the keys of `config.toml` this violetear does not keep and has not named
    /// yet, as an older build reads a newer one's, before a write drops them.
    fn name_unknown(&self, window: &Window) {
        let mut named = self.named.borrow_mut();
        let new: Vec<String> = (self.file.borrow().unknown().into_iter())
            .filter(|key| !named.contains(key))
            .collect();
        if !new.is_empty() {
            let keys = new.join(", ");
            window.toast(&format!(
                "Unknown keys in config.toml go with its next save: {keys}"
            ));
            named.extend(new);
        }
    }
}

/// Whether `address` names a library elsewhere, over ssh or WebDAV, and not a folder here.
pub fn elsewhere(address: &str) -> bool {
    violetear_api::ssh::is_remote(address)
        || address.starts_with("https://")
        || address.starts_with("http://")
}

/// The first photo of each folder among `paths`, in the order named, which a window with no
/// library opens on each, as it steps through the rest of its folder.
fn firsts(paths: &[PathBuf]) -> Vec<&Path> {
    let mut folders = std::collections::HashSet::new();
    (paths.iter())
        .filter(|path| violetear_core::Kind::of(path).is_some() && folders.insert(path.parent()))
        .map(PathBuf::as_path)
        .collect()
}

/// Where `path` lies in the library at `root`, with `/` between folders, or in the folder of a
/// window with no library where `loose`, which holds its own photos alone.
pub(crate) fn rel_in(root: &Path, path: &Path, loose: bool) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?.to_str()?;
    (!rel.is_empty() && !(loose && rel.contains('/'))).then(|| rel.to_string())
}

/// The folder or the file `arg` names, resolved against the launching process's directory, or
/// `None`, said on stderr, for anything else.
fn resolve(command_line: &gio::ApplicationCommandLine, arg: &std::ffi::OsStr) -> Option<PathBuf> {
    let Some(path) = command_line.create_file_for_arg(arg).path() else {
        eprintln!("Cannot resolve {}", arg.to_string_lossy());
        return None;
    };
    match path.canonicalize() {
        Ok(found) if found.is_dir() || found.is_file() => Some(found),
        Ok(_) => {
            eprintln!(
                "Cannot open {}: it is not a folder or a file",
                path.display()
            );
            None
        }
        Err(e) => {
            eprintln!("Cannot open {}: {e}", path.display());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo of a library opens in its window, and one of a window with no library only where it
    /// lies in that window's folder itself.
    #[test]
    fn a_file_opens_where_its_library_or_its_folder_is() {
        let root = Path::new("/photos");
        let deep = Path::new("/photos/2025/a.jpg");
        assert_eq!(rel_in(root, deep, false).as_deref(), Some("2025/a.jpg"));
        assert_eq!(rel_in(root, deep, true), None);
        assert_eq!(
            rel_in(root, Path::new("/photos/a.jpg"), true).as_deref(),
            Some("a.jpg")
        );
        assert_eq!(rel_in(root, Path::new("/elsewhere/a.jpg"), false), None);
    }

    #[test]
    fn photos_named_together_open_a_window_a_folder_on_the_first() {
        let named = [
            "/a/2.jpg",
            "/b/1.CR3",
            "/a/1.jpg",
            "/a/notes.txt",
            "/c/clip.mp4",
        ];
        let named = named.map(PathBuf::from);
        let firsts: Vec<&Path> = firsts(&named);
        assert_eq!(
            firsts,
            ["/a/2.jpg", "/b/1.CR3", "/c/clip.mp4"].map(Path::new)
        );
    }
}
