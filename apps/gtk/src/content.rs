//! Search by Content's switch (Preferences), the download it starts, of the model that finds
//! photos by what they show, and the one model the local libraries of every window then share.
//!
//! The search is on while the config's `content_search` is and the model's files are there
//! ([`on`]). The key turns true only once each file has come and its hash fits, so a download that
//! never ended leaves the switch off, and a cache cleared since turns it off without a download of
//! its own. There is one download a process, which every window's row shows as on. A window tells
//! by its [`State`] whether its library can be searched so, and has its grid and map look again as
//! that changes ([`Window::look_again`]).

use crate::shell::Shell;
use crate::source::Source;
use crate::window::Window;
use crate::work::Serial;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use violetear_core::Query;
use violetear_core::config::Config;
use violetear_core::content::{self, MODEL, Release, dir};
pub use violetear_core::query::{ranks, shows};
use violetear_dav::download::{File, download};

/// The model a drill fetches from a server of its own in place of [`MODEL`].
#[cfg(feature = "bench")]
pub static STAND_IN: std::sync::OnceLock<Release> = std::sync::OnceLock::new();

/// The model to fetch.
fn model() -> Release {
    #[cfg(feature = "bench")]
    if let Some(model) = STAND_IN.get() {
        return *model;
    }
    MODEL
}

/// How much the model downloads, as "380 MB".
pub fn size() -> String {
    format!("{} MB", (MODEL.bytes() as f64 / 1e6).round())
}

/// Whether content search is on, which takes the model's files too.
pub fn on(config: &Config) -> bool {
    config.content_search && model().there(&dir()) == [true; 3]
}

/// Whether a window's library can be searched by content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// It lies elsewhere, or is a file's folder, which get no vectors.
    Never,
    Off,
    /// The model is on its way.
    Downloading,
    /// The model is being opened for it ([`share`]), after which the window looks again.
    Opening,
    /// The store of its photos' vectors did not attach ([`unattached`]).
    Unattached,
    On,
}

/// Whether the library of `window` can be searched by content now.
pub fn state(window: &Window) -> State {
    let fetching = &window.shell.fetching;
    let here = window.library().is_some_and(|l| l.local().is_some()) && !window.loose.get();
    let opened = || fetching.model.lock().is_ok_and(|model| model.is_some());
    if !here {
        State::Never
    } else if fetching.stop.borrow().is_some() {
        State::Downloading
    } else if !on(&window.shell.config.borrow()) {
        State::Off
    } else if fetching.sharing.get() > 0 {
        State::Opening
    } else if unattached(window).is_some() {
        State::Unattached
    } else if opened() {
        State::On
    } else {
        // Its files are there and do not open, which the log says.
        State::Off
    }
}

/// Why the store of the vectors of the library of `window` did not attach, `None` where it did.
pub fn unattached(window: &Window) -> Option<String> {
    let library = window.library()?;
    let root = library.local()?.root();
    window.shell.fetching.unattached.borrow().get(root).cloned()
}

/// The download under way, and the model once it is there.
#[derive(Default)]
pub struct Fetching {
    /// What stops it, `None` while none runs.
    stop: RefCell<Option<Arc<AtomicBool>>>,
    /// The thread the downloads run on, one after another, so one that was stopped has let go of
    /// its file before the next starts, and [`share`]'s work after them.
    thread: OnceCell<Serial>,
    /// How many times [`share`] is at work.
    sharing: Cell<usize>,
    /// Why the store of vectors did not attach, by the root of each library it did not to as
    /// [`share`] last gave them the model.
    unattached: RefCell<HashMap<PathBuf, String>>,
    /// The model while content search is on, which that thread alone changes.
    model: Arc<Mutex<Option<Arc<content::Model>>>>,
}

impl Fetching {
    /// Whether the switch shows on, as it does while the download runs.
    pub fn shows_on(&self, config: &Config) -> bool {
        self.stop.borrow().is_some() || on(config)
    }

    fn stop(&self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    fn thread(&self) -> Serial {
        (self.thread)
            .get_or_init(|| Serial::new("violetear-content"))
            .clone()
    }

    /// Stop it and wait until it has let go of its file, as the process is ending.
    pub fn end(&self) {
        self.stop();
        if let Some(thread) = self.thread.get() {
            thread.flush();
        }
    }
}

/// Have the local libraries open search by content while it is on, all with one model, and none
/// while it is off, which lets go of the model. It works off the main loop, as the model's 91 MB
/// are read to open it and a library may be busy with a query, and the windows look again after.
pub fn share(shell: &Rc<Shell>) {
    let on = on(&shell.config.borrow());
    // It was never on, so no library has a model.
    if !on && shell.fetching.thread.get().is_none() {
        return;
    }
    let open: Vec<Arc<Source>> = (shell.libraries().into_iter())
        .filter(|open| open.local().is_some())
        .collect();
    let model = shell.fetching.model.clone();
    let work = move || {
        let mut model = model.lock().unwrap_or_else(PoisonError::into_inner);
        if !on {
            model.take();
        } else if model.is_none() {
            let opened = content::Model::open(&dir()).map(Arc::new);
            *model = opened
                .inspect_err(|e| tracing::warn!("Cannot open the search model: {e}"))
                .ok();
        }
        let mut unattached = HashMap::new();
        for library in open.iter().filter_map(|open| open.local()) {
            if let Err(e) = library.set_content(model.clone()) {
                let root = library.root();
                tracing::warn!("Cannot search {} by content: {e}", root.display());
                unattached.insert(root.to_path_buf(), e.to_string());
            }
        }
        unattached
    };
    let thread = shell.fetching.thread();
    shell.fetching.sharing.update(|n| n + 1);
    let shell = Rc::downgrade(shell);
    glib::spawn_future_local(async move {
        let unattached = thread.run(work).await.unwrap_or_default();
        if let Some(shell) = shell.upgrade() {
            shell.fetching.unattached.replace(unattached);
            shell.fetching.sharing.update(|n| n - 1);
            shell.refresh_prefs();
        }
    });
}

/// Turn content search off, stopping a download under way and keeping the files that are there.
pub fn switch_off(shell: &Rc<Shell>) {
    shell.fetching.stop();
    shell.update(|c| c.content_search = false);
    shell.refresh_prefs();
}

/// Turn content search on in `window`, whose operation bar shows the download of what is missing
/// and offers to stop it.
pub fn switch_on(window: &Rc<Window>) {
    let shell = window.shell.clone();
    if shell.fetching.stop.borrow().is_some() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    shell.fetching.stop.replace(Some(stop.clone()));
    // Off until the files are there, also where a cleared cache left the key on.
    shell.update(|c| c.content_search = false);
    shell.refresh_prefs();
    let busy = Rc::new(window.busy.start());
    busy.stoppable(glib::clone!(
        #[weak]
        shell,
        move || switch_off(&shell)
    ));
    let (tx, mut rx) = futures_channel::mpsc::unbounded::<f64>();
    let filled = Rc::downgrade(&busy);
    glib::spawn_future_local(async move {
        while let Ok(fraction) = rx.recv().await {
            if let Some(busy) = filled.upgrade() {
                busy.fill(fraction);
            }
        }
    });
    let thread = shell.fetching.thread();
    let flag = stop.clone();
    glib::spawn_future_local(async move {
        let fetched = thread.run(move || fetch(&flag, &tx)).await;
        drop(busy);
        // Stopped, which put the switch back already.
        if stop.load(Ordering::Relaxed) {
            return;
        }
        shell.fetching.stop.take();
        match fetched {
            Some(Ok(())) => shell.update(|c| c.content_search = true),
            Some(Err(e)) => say(&shell, &format!("Cannot download the search model: {e}")),
            None => say(&shell, "Cannot download the search model"),
        }
        shell.refresh_prefs();
    });
}

/// Fetch the files that are not there yet, telling `tx` how much of them all has come.
fn fetch(
    stop: &AtomicBool,
    tx: &futures_channel::mpsc::UnboundedSender<f64>,
) -> violetear_api::Result<()> {
    let model = model();
    let mut come = 0;
    for (name, size, blake3) in model.files {
        let url = &format!("{}{name}", model.from);
        let file = File { url, size, blake3 };
        download(&file, &dir().join(name), stop, |bytes| {
            come += bytes;
            let _ = tx.unbounded_send(come as f64 / model.bytes() as f64);
        })?;
    }
    Ok(())
}

impl Window {
    /// Offer the search by content or not, and ask again for what a search by content finds, as
    /// vectors have landed or it went on or off.
    pub(crate) fn look_again(&self) {
        let Some(grid) = self.grid() else {
            return;
        };
        grid.sync_offer();
        if shows(&Query::parse(&grid.search.text())) {
            grid.refresh();
            if let Some(map) = self.map.borrow().clone() {
                map.refresh();
            }
        }
    }
}

/// Say `why` in the window in front, over its Preferences where they are still open.
fn say(shell: &Shell, why: &str) {
    let Some(window) = shell.front() else {
        return;
    };
    let dialog = window.window.visible_dialog();
    match dialog.and_downcast::<adw::PreferencesDialog>() {
        Some(prefs) => {
            prefs.add_toast(adw::Toast::builder().title(why).use_markup(false).build());
        }
        None => window.toast(why),
    }
}
