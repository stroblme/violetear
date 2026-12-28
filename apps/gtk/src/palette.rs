//! The palette, after accent's: one dialog over the library's photos (Go to Photo, `Ctrl+E`),
//! the commands (`Ctrl+P`) and the recent libraries (Open Recent, `Ctrl+R`), each matched fuzzily
//! as it is typed, a leading `>` switching to the commands.
//!
//! Open Recent's rows each have a cross that forgets the library, as Delete does on the row
//! highlighted while the entry has nothing after its caret, after accent's.
//!
//! Go to Photo opens on the photos opened lately, which each library keeps in the state
//! directory, and on the rest of the library's photos once a worker has listed them, a list kept
//! until news that may change their names, so a write to a photo's sidecar keeps it. Commands lists the action table's commands that apply to the window
//! as it stands (`Window::sync_front`), those picked lately first.

use crate::actions::{ACTIONS, accels_of, label_of};
use crate::source;
use crate::window::Window;
use crate::work::{Later, off_thread};
use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;
use violetear_core::fuzzy::{self, Corpus};
use violetear_core::{Event, Kind};

/// Beyond this the list stops being scannable.
const MAX_RESULTS: usize = 200;
/// Long enough to swallow a burst of keystrokes, short enough to feel immediate.
const DEBOUNCE: Duration = Duration::from_millis(50);
/// How many rows Page Up and Page Down move by: what the dialog shows at once.
const PAGE: u32 = 10;
/// The rows the list is handed as the dialog opens, a screenful and the one below it, and then
/// each frame until it has them all ([`Palette::grow`]).
const SCREENFUL: u32 = PAGE + 1;
/// The list takes the rest of its rows once the dialog has opened, which libadwaita's spring
/// settles about 400 ms after it is presented.
const GROW_AFTER: Duration = Duration::from_millis(450);
const SIZE: (i32, i32) = (560, 420);
/// How many photos opened lately a library keeps.
const RECENT: usize = 50;
/// The rows that end Open Recent, the ways to a library that is not in it.
const OPENERS: [&str; 3] = ["win.open-folder", "win.open-remote", "win.nextcloud"];

/// Which of its lists the palette shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Photos,
    Commands,
    Libraries,
}

impl Mode {
    /// The header's title, since an empty entry says nothing about the mode.
    fn title(self) -> &'static str {
        match self {
            Mode::Photos => "Go to Photo",
            Mode::Commands => "Run a Command",
            Mode::Libraries => "Open Recent",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Mode::Photos => "Search photos…",
            Mode::Commands => "Run a command…",
            Mode::Libraries => "Search recent libraries…",
        }
    }
}

/// Split a typed query into its mode and the text to search for. Only a leading `>` switches, so
/// a command search does not fall back to photos once the `>` it never needed is deleted.
fn parse_query(raw: &str, opened_in: Mode) -> (Mode, &str) {
    match raw.strip_prefix('>') {
        Some(rest) => (Mode::Commands, rest),
        None => (opened_in, raw),
    }
}

/// Move the highlight with the arrows, a page at a time, or to the ends, from `at` in `n` rows,
/// `None` for a key the entry keeps.
fn step(key: gdk::Key, at: u32, n: u32) -> Option<u32> {
    let last = n.checked_sub(1)?;
    match key {
        gdk::Key::Down | gdk::Key::KP_Down => Some((at + 1).min(last)),
        gdk::Key::Up | gdk::Key::KP_Up => Some(at.saturating_sub(1)),
        gdk::Key::Page_Down | gdk::Key::KP_Page_Down => Some((at + PAGE).min(last)),
        gdk::Key::Page_Up | gdk::Key::KP_Page_Up => Some(at.saturating_sub(PAGE)),
        gdk::Key::Home | gdk::Key::KP_Home => Some(0),
        gdk::Key::End | gdk::Key::KP_End => Some(last),
        _ => None,
    }
}

/// Where each of `corpus` stands in `recent`, newest 0, for [`fuzzy::rank`].
fn places(corpus: &[String], recent: &[String]) -> Vec<Option<usize>> {
    let at: HashMap<&str, usize> = (recent.iter().enumerate())
        .map(|(i, rel)| (rel.as_str(), i))
        .collect();
    corpus
        .iter()
        .map(|rel| at.get(rel.as_str()).copied())
        .collect()
}

/// Go to Photo's rows for `query`: with none the photos opened lately and then the rest of
/// `photos`, the library's in its order, and with one every photo ranked by it, the photos opened
/// lately first among equal matches. Before the library's photos are listed the recent ones stand
/// for them.
fn photo_rows(photos: Option<&[String]>, recent: &[String], query: &str) -> Vec<String> {
    let listed: Option<HashSet<&str>> = photos.map(|p| p.iter().map(String::as_str).collect());
    let recent: Vec<String> = (recent.iter())
        .filter(|rel| listed.as_ref().is_none_or(|l| l.contains(rel.as_str())))
        .cloned()
        .collect();
    let corpus = photos.unwrap_or(&recent);
    if query.trim().is_empty() {
        let opened: HashSet<&str> = recent.iter().map(String::as_str).collect();
        let rest = corpus.iter().filter(|rel| !opened.contains(rel.as_str()));
        return (recent.iter().chain(rest))
            .take(MAX_RESULTS)
            .cloned()
            .collect();
    }
    let hits = fuzzy::rank(corpus, &places(corpus, &recent), query, Corpus::Paths);
    (hits.into_iter().take(MAX_RESULTS))
        .map(|i| corpus[i].clone())
        .collect()
}

/// One row of the palette.
enum Row {
    /// A photo by its path in the library.
    Photo(String),
    /// A command of the action table, with its label and its first chord.
    Command {
        action: &'static str,
        label: &'static str,
        accel: &'static str,
    },
    /// A recent library to open, by its address: a folder's path, an `ssh://` address or a
    /// Nextcloud folder's WebDAV address.
    Library(String),
}

impl Row {
    /// What keeps the highlight on its row as the list is ranked again.
    fn key(&self) -> String {
        match self {
            Row::Photo(rel) => rel.clone(),
            Row::Command { action, .. } => action.to_string(),
            Row::Library(address) => address.clone(),
        }
    }
}

/// The palette's memory in a window: the photos opened lately in the library open, the commands
/// picked lately and the library's photos as last listed.
#[derive(Clone, Default)]
pub struct State(Rc<Memory>);

#[derive(Default)]
struct Memory {
    /// The library open, whose recent photos these are.
    root: RefCell<Option<PathBuf>>,
    /// Its photos opened lately, newest first.
    recent: RefCell<Vec<String>>,
    /// The commands picked lately in this window, newest first. Only a pick counts, as a command
    /// run by its chord or a menu is one the reader reaches without the palette.
    picked: RefCell<Vec<&'static str>>,
    /// The library's photos as a worker last listed them, until its news.
    photos: RefCell<Option<Rc<Vec<String>>>>,
    /// The folders hidden from the grid as they were when the photos were listed, which a list
    /// leaves out.
    hidden: RefCell<Vec<String>>,
}

impl State {
    /// Keep the recent photos of the library open before, and take up those of the one at
    /// `root`.
    pub fn open(&self, root: &Path) {
        self.save();
        let recent = std::fs::read_to_string(recent_file(root)).unwrap_or_default();
        let recent = recent.lines().filter(|l| !l.is_empty()).map(str::to_string);
        self.0.recent.replace(recent.collect());
        self.0.root.replace(Some(root.to_path_buf()));
        self.0.photos.take();
    }

    /// Write the recent photos of the library open into the state directory, as the window
    /// closes or opens another. A list that cannot be written is only said in the log, as it is
    /// a convenience.
    pub fn save(&self) {
        let Some(root) = self.0.root.borrow().clone() else {
            return;
        };
        let file = recent_file(&root);
        let text = self.0.recent.borrow().join("\n");
        let written = (file.parent().map_or(Ok(()), std::fs::create_dir_all))
            .and_then(|()| std::fs::write(&file, text));
        if let Err(e) = written {
            tracing::warn!("Cannot keep the recent photos in {}: {e}", file.display());
        }
    }

    /// Forget the library's photos as listed where `event` may have changed their names
    /// ([`keeps`]).
    pub fn heard(&self, event: &Event) {
        let photos = self.0.photos.borrow().clone();
        if !photos.is_some_and(|photos| keeps(&photos, event)) {
            self.0.photos.take();
        }
    }

    /// Whether the library's photos are listed, for `VIOLETEAR_BENCH_PALETTE`.
    #[cfg(feature = "bench")]
    pub fn listed(&self) -> bool {
        self.0.photos.borrow().is_some()
    }

    /// The library's photos as last listed, where the folders hidden then are `hidden` still.
    fn photos(&self, hidden: &[String]) -> Option<Rc<Vec<String>>> {
        let listed = *self.0.hidden.borrow() == hidden;
        self.0.photos.borrow().clone().filter(|_| listed)
    }

    /// Keep the photos `moves` renames, each `(from, to)`, among those opened lately under their
    /// new names, looked up by the names before the renames, so a swap renames each once.
    pub fn renamed(&self, moves: &[(String, String)]) {
        let to: HashMap<&str, &String> = moves.iter().map(|(f, t)| (f.as_str(), t)).collect();
        for rel in self.0.recent.borrow_mut().iter_mut() {
            if let Some(new) = to.get(rel.as_str()) {
                rel.clone_from(new);
            }
        }
    }
}

/// Where the recent photos of the library at `root` are kept: a file named by a hash of its path
/// in the state directory, so nothing is written into the library.
fn recent_file(root: &Path) -> PathBuf {
    state_file(root, "recent")
}

/// Where what the session keeps of the library at `root` under `kind` goes: a file in the state
/// directory's folder `kind`, named by a hash of the library's path.
pub(crate) fn state_file(root: &Path, kind: &str) -> PathBuf {
    let path = root.display().to_string();
    let hash = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, path.as_bytes())
        .map(|h| h[..16].to_string())
        .unwrap_or_default();
    violetear_core::paths::state_dir()
        .join(kind)
        .join(format!("{hash}.txt"))
}

impl Window {
    /// Note that the photo at `rel` was opened, in the loupe or compare, for Go to Photo.
    pub(crate) fn note_opened(&self, rel: &str) {
        let mut recent = self.palette.0.recent.borrow_mut();
        recent.retain(|r| r != rel);
        recent.insert(0, rel.to_string());
        recent.truncate(RECENT);
    }
}

/// An open palette, which its dialog keeps alive until it closes.
pub struct Palette {
    window: Weak<Window>,
    /// The mode it was opened in, which a query without `>` searches.
    mode: Mode,
    dialog: adw::Dialog,
    entry: gtk::SearchEntry,
    model: gio::ListStore,
    slice: gtk::SliceListModel,
    selection: gtk::SingleSelection,
    list: gtk::ListView,
    stack: gtk::Stack,
    /// The commands that applied as it opened, with their labels and first chords.
    commands: Vec<(&'static str, &'static str, &'static str)>,
    /// The recent libraries but the one open, by their addresses, less those forgotten here.
    libraries: RefCell<Vec<String>>,
    /// The library's photos, once listed, and those opened lately.
    photos: RefCell<Option<Rc<Vec<String>>>>,
    recent: Vec<String>,
    picked: Vec<&'static str>,
    /// Every list item set up, whose rows [`Palette::show`] draws again in place.
    drawn: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
    /// What the list shows, so a `search-changed` with no new text keeps the highlight.
    shown: RefCell<String>,
    debounce: Later,
    /// The row picked, run once the dialog has closed and given the keyboard back.
    picked_row: RefCell<Option<Rc<Row>>>,
    /// Whether the row was picked with Shift held, which opens a recent library in the window
    /// it was picked in, as accent's does.
    here: Cell<bool>,
}

/// Open the palette over `window` in `mode` with an empty entry.
pub fn open(window: &Rc<Window>, mode: Mode) -> Rc<Palette> {
    window.sync_front();
    let commands = (ACTIONS.iter())
        .filter(|(action, _, _)| window.listed(action))
        .map(|(action, label, accels)| (*action, *label, accels.first().copied().unwrap_or("")))
        .collect();
    let here = window.library().map(|l| l.address());
    let libraries = (window.shell.config.borrow().recent_libraries.iter())
        .map(|root| root.display().to_string())
        .filter(|address| Some(address) != here.as_ref())
        .collect();
    let model = gio::ListStore::new::<glib::BoxedAnyObject>();
    // A list view makes a widget for each row it holds whatever it shows, so it sees a screenful
    // as the dialog opens and the rest once it has opened.
    let slice = gtk::SliceListModel::new(Some(model.clone()), 0, SCREENFUL);
    let selection = gtk::SingleSelection::new(Some(slice.clone()));
    let list = gtk::ListView::new(Some(selection.clone()), None::<gtk::SignalListItemFactory>);
    list.set_single_click_activate(true);
    // The class the sidebar's rows use: inset rounded pills.
    list.add_css_class("navigation-sidebar");
    let scroller = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .margin_start(6)
        .margin_end(6)
        .margin_bottom(6)
        .child(&list)
        .build();
    let empty = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No Results")
        .vexpand(true)
        .css_classes(["compact"])
        .build();
    let stack = gtk::Stack::builder().vexpand(true).build();
    stack.add_named(&scroller, Some("list"));
    stack.add_named(&empty, Some("empty"));
    let entry = gtk::SearchEntry::builder()
        .placeholder_text(mode.placeholder())
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(12)
        .margin_end(12)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&entry);
    content.append(&stack);
    let toolbar = adw::ToolbarView::builder().content(&content).build();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    let dialog = adw::Dialog::builder()
        .title(mode.title())
        .content_width(SIZE.0)
        .content_height(SIZE.1)
        .child(&toolbar)
        .build();
    let state = &window.palette.0;
    let palette = Rc::new(Palette {
        window: Rc::downgrade(window),
        mode,
        dialog,
        entry,
        model,
        slice,
        selection,
        list,
        stack,
        commands,
        libraries: RefCell::new(libraries),
        photos: RefCell::new(window.palette.photos(&window.hidden())),
        recent: state.recent.borrow().clone(),
        picked: state.picked.borrow().clone(),
        drawn: RefCell::default(),
        shown: RefCell::default(),
        debounce: Later::default(),
        picked_row: RefCell::default(),
        here: Cell::new(false),
    });
    palette.list.set_factory(Some(&palette.factory()));
    palette.connect();
    palette.refresh("");
    if mode == Mode::Photos && palette.photos.borrow().is_none() {
        palette.list_photos(window);
    }
    let weak = Rc::downgrade(&palette);
    glib::timeout_add_local_once(GROW_AFTER, move || {
        if let Some(palette) = weak.upgrade() {
            palette.grow();
        }
    });
    palette.dialog.present(Some(&window.window));
    crate::settings::close_on_outside_press(&palette.dialog);
    palette.entry.grab_focus();
    palette
}

impl Palette {
    /// Wire the entry, the list and the dialog. The dialog's closing lets go of the palette and
    /// runs the row picked, if one was.
    fn connect(self: &Rc<Self>) {
        let kept = RefCell::new(Some(self.clone()));
        self.dialog.connect_closed(move |_| {
            if let Some(palette) = kept.take()
                && let Some(row) = palette.picked_row.take()
            {
                palette.run(&row);
            }
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_search_changed(move |entry| {
            if let Some(palette) = weak.upgrade() {
                palette.typed(&entry.text());
            }
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |_| {
            if let Some(palette) = weak.upgrade() {
                palette.pick(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |list, _| {
            // A click, whose Shift the signal leaves out.
            let seat = list.display().default_seat();
            let held = seat
                .and_then(|seat| seat.keyboard())
                .map(|k| k.modifier_state());
            let shift = held.is_some_and(|held| held.contains(gdk::ModifierType::SHIFT_MASK));
            if let Some(palette) = weak.upgrade() {
                palette.pick(shift);
            }
        });
        // `GtkSearchEntry` eats the first Escape to empty itself, so Escape is caught on its way
        // down, and Home and End go to the list's ends while the entry is empty.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(palette) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter
                    if state.contains(gdk::ModifierType::SHIFT_MASK) =>
                {
                    palette.pick(true);
                    glib::Propagation::Stop
                }
                gdk::Key::Escape => {
                    palette.dialog.close();
                    glib::Propagation::Stop
                }
                gdk::Key::Home | gdk::Key::KP_Home | gdk::Key::End | gdk::Key::KP_End
                    if !palette.entry.text().is_empty() =>
                {
                    glib::Propagation::Proceed
                }
                gdk::Key::Delete | gdk::Key::KP_Delete => palette.delete(),
                _ => palette.walk(key),
            }
        });
        self.dialog.add_controller(keys);
    }

    /// Move the highlight for a list key, a row not handed to the list yet handed over with the
    /// rows above it.
    fn walk(&self, key: gdk::Key) -> glib::Propagation {
        let Some(to) = step(key, self.selection.selected(), self.model.n_items()) else {
            return glib::Propagation::Proceed;
        };
        if to >= self.slice.size() {
            self.slice.set_size(to + 1);
        }
        self.selection.set_selected(to);
        self.list.scroll_to(to, gtk::ListScrollFlags::NONE, None);
        glib::Propagation::Stop
    }

    /// Rank the list again for `raw` once typing pauses, the title following a typed `>` at once.
    fn typed(self: &Rc<Self>, raw: &str) {
        if *self.shown.borrow() == raw {
            return;
        }
        self.shown.replace(raw.to_string());
        let mode = parse_query(raw, self.mode).0;
        self.entry.set_placeholder_text(Some(mode.placeholder()));
        self.dialog.set_title(mode.title());
        let (weak, raw) = (Rc::downgrade(self), raw.to_string());
        self.debounce.after(DEBOUNCE, move || {
            if let Some(palette) = weak.upgrade() {
                palette.refresh(&raw);
                // A new query shows its first row, the one Enter picks.
                if palette.model.n_items() > 0 {
                    palette.list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
                }
            }
        });
    }

    /// Show the rows `raw` asks for.
    fn refresh(&self, raw: &str) {
        let (mode, query) = parse_query(raw, self.mode);
        // No result is no answer while the library's photos are still being listed.
        let waiting = mode == Mode::Photos && self.photos.borrow().is_none();
        let rows: Vec<Row> = match mode {
            Mode::Photos => {
                let photos = self.photos.borrow().clone();
                photo_rows(photos.as_deref().map(Vec::as_slice), &self.recent, query)
                    .into_iter()
                    .map(Row::Photo)
                    .collect()
            }
            Mode::Commands => {
                let labels: Vec<&str> = self.commands.iter().map(|(_, label, _)| *label).collect();
                let picked: Vec<String> = self.picked.iter().map(|a| a.to_string()).collect();
                let actions: Vec<String> = (self.commands.iter())
                    .map(|(action, _, _)| action.to_string())
                    .collect();
                let recent = places(&actions, &picked);
                (fuzzy::rank(&labels, &recent, query, Corpus::Words).into_iter())
                    .map(|i| {
                        let (action, label, accel) = self.commands[i];
                        Row::Command {
                            action,
                            label,
                            accel,
                        }
                    })
                    .collect()
            }
            Mode::Libraries => self.library_rows(query),
        };
        self.show(rows.into_iter().map(Rc::new).collect(), waiting);
    }

    /// Open Recent's rows: the recent libraries ranked by `query`, then the ways to one that is
    /// not among them, which are never filtered out, one the query names leading instead.
    fn library_rows(&self, query: &str) -> Vec<Row> {
        let opener = |action: &'static str| Row::Command {
            action,
            label: label_of(action),
            accel: accels_of(action).first().copied().unwrap_or(""),
        };
        let named = |action: &&str| {
            !query.trim().is_empty()
                && !fuzzy::rank(&[label_of(action)], &[], query, Corpus::Words).is_empty()
        };
        let (lead, end): (Vec<&str>, Vec<&str>) = OPENERS.into_iter().partition(named);
        let libraries = self.libraries.borrow();
        let hits = fuzzy::rank(&libraries, &[], query, Corpus::Paths);
        let libraries = hits.into_iter().map(|i| Row::Library(libraries[i].clone()));
        (lead.into_iter().map(opener))
            .chain(libraries)
            .chain(end.into_iter().map(opener))
            .collect()
    }

    /// Put `rows` in the list, the first highlighted, or the empty page unless the answer is still
    /// `waiting`. The objects listed take the first rows and are drawn again where they are, and
    /// only the rows past them are spliced in or out, since a list view makes a widget anew for
    /// each object it is handed (accent's `palette::present`).
    fn show(&self, rows: Vec<Rc<Row>>, waiting: bool) {
        let (found, listed) = (rows.len() as u32, self.model.n_items());
        let kept = listed.min(found);
        let mut rows = rows.into_iter();
        for (i, row) in (0..kept).zip(rows.by_ref()) {
            if let Some(object) = self.model.item(i).and_downcast::<glib::BoxedAnyObject>() {
                object.replace(row);
            }
        }
        let added: Vec<glib::BoxedAnyObject> = rows.map(glib::BoxedAnyObject::new).collect();
        // A slice still growing, or waiting for the dialog to open, hands these over anyway.
        let pace = added.len() as u32 > SCREENFUL && self.slice.size() == u32::MAX;
        if pace {
            self.slice.set_size(kept.max(SCREENFUL));
        }
        self.model.splice(kept, listed - kept, &added);
        if let Some(factory) = self.list.factory() {
            self.drawn.borrow_mut().retain(|item| {
                let Some(item) = item.upgrade() else {
                    return false;
                };
                factory.emit_by_name::<()>("bind", &[&item]);
                true
            });
        }
        if pace {
            self.grow();
        }
        if found > 0 {
            self.selection.set_selected(0);
        }
        self.stack
            .set_visible_child_name(match found == 0 && !waiting {
                true => "empty",
                false => "list",
            });
    }

    /// Hand the list a screenful more of its rows each frame until it has them all.
    fn grow(&self) {
        let slice = self.slice.clone();
        self.list.add_tick_callback(move |_, _| {
            if slice.size() >= slice.model().map_or(0, |model| model.n_items()) {
                slice.set_size(u32::MAX);
                return glib::ControlFlow::Break;
            }
            let slice = slice.clone();
            glib::idle_add_local_once(move || {
                slice.set_size(slice.size().saturating_add(SCREENFUL));
            });
            glib::ControlFlow::Continue
        });
    }

    /// List the library's photos on a worker, keep them in the window until its news and rank
    /// them for what is typed by then, the highlight staying on its row.
    fn list_photos(self: &Rc<Self>, window: &Window) {
        let Some(library) = window.library() else {
            return;
        };
        let (weak, hidden) = (Rc::downgrade(self), window.hidden());
        glib::spawn_future_local(async move {
            let found = off_thread("palette", move || library.rels()).await;
            let Some(Ok(photos)) = found else {
                return;
            };
            let photos = Rc::new(photos);
            let Some(palette) = weak.upgrade() else {
                return;
            };
            if let Some(window) = palette.window.upgrade() {
                window.palette.0.photos.replace(Some(photos.clone()));
                window.palette.0.hidden.replace(hidden);
            }
            palette.photos.replace(Some(photos));
            let raw = palette.entry.text();
            if parse_query(&raw, palette.mode).0 != Mode::Photos {
                return;
            }
            let kept = palette.selected().map(|row| row.key());
            palette.refresh(&raw);
            let at = (0..palette.model.n_items())
                .find(|&at| palette.row(at).map(|r| r.key()) == kept && kept.is_some());
            if let Some(at) = at {
                palette.slice.set_size(palette.slice.size().max(at + 1));
                palette.selection.set_selected(at);
            }
        });
    }

    fn row(&self, at: u32) -> Option<Rc<Row>> {
        let object = self.model.item(at).and_downcast::<glib::BoxedAnyObject>()?;
        let row = object.borrow::<Rc<Row>>().clone();
        Some(row)
    }

    fn selected(&self) -> Option<Rc<Row>> {
        self.row(self.selection.selected())
    }

    /// Close on the highlighted row, which runs once the dialog has given the keyboard back, a
    /// library in place of the window's own where `here`.
    fn pick(&self, here: bool) {
        if let Some(row) = self.selected() {
            self.here.set(here);
            self.picked_row.replace(Some(row));
            self.dialog.close();
        }
    }

    /// Forget the highlighted recent library on Delete, unless the entry's text takes the key.
    fn delete(&self) -> glib::Propagation {
        let (text, caret) = (self.entry.text(), self.entry.position());
        if !delete_is_free(&text, caret, self.entry.selection_bounds().is_some()) {
            return glib::Propagation::Proceed;
        }
        match self.selected().as_deref() {
            Some(Row::Library(address)) => {
                self.forget(address);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// Take `address` out of the recent libraries and out of the list, the highlight staying
    /// where it was, and give the keyboard back to the entry, which a click on a cross takes.
    fn forget(&self, address: &str) {
        if let Some(window) = self.window.upgrade() {
            window.forget(Path::new(address));
        }
        self.libraries.borrow_mut().retain(|a| a != address);
        let at = self.selection.selected();
        self.refresh(&self.entry.text());
        if at < self.model.n_items() {
            self.selection.set_selected(at);
        }
        self.entry.grab_focus();
    }

    /// Open the photo, run the command or open the library `row` names.
    fn run(&self, row: &Row) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        match row {
            Row::Photo(rel) => window.pick_photo(rel, true),
            Row::Command { action, .. } => {
                let mut picked = window.palette.0.picked.borrow_mut();
                picked.retain(|a| a != action);
                picked.insert(0, action);
                drop(picked);
                if let Ok((name, target)) = gio::Action::parse_detailed_name(action) {
                    let _ = WidgetExt::activate_action(&window.window, &name, target.as_ref());
                }
            }
            Row::Library(address) => window.shell.open_recent(&window, address, self.here.get()),
        }
    }

    /// A row: an icon, a name, a dimmed place, and a command's chord or a library's cross at its
    /// end.
    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let Some(palette) = weak.upgrade() {
                palette.drawn.borrow_mut().push(item.downgrade());
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let name = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            let place = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::Middle)
                .css_classes(["dimmed"])
                .build();
            let keys = adw::ShortcutLabel::new("");
            keys.add_css_class("dimmed");
            keys.add_css_class("caption");
            // A cross, as the empty state's rows have, which leaves the keyboard in the entry.
            let forget = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text("Remove from Recents")
                .valign(gtk::Align::Center)
                .focusable(false)
                .focus_on_click(false)
                .css_classes(["flat", "circular"])
                .build();
            let (palette, item_ref) = (weak.clone(), item.downgrade());
            forget.connect_clicked(move |_| {
                let row = item_ref.upgrade().and_then(|item| item.item());
                let row = row.and_downcast::<glib::BoxedAnyObject>();
                let row = row.map(|object| object.borrow::<Rc<Row>>().clone());
                if let (Some(palette), Some(Row::Library(address))) =
                    (palette.upgrade(), row.as_deref())
                {
                    palette.forget(address);
                }
            });
            row.append(&gtk::Image::new());
            row.append(&name);
            row.append(&place);
            row.append(&keys);
            row.append(&forget);
            item.set_child(Some(&row));
        });
        factory.connect_bind(move |_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(object) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let Some(row) = item.child().and_downcast::<gtk::Box>() else {
                return;
            };
            let icon = row.first_child().and_downcast::<gtk::Image>();
            let name = icon.as_ref().and_then(|i| i.next_sibling());
            let place = name.as_ref().and_then(|n| n.next_sibling());
            let forget = row.last_child();
            let keys = forget.as_ref().and_then(|f| f.prev_sibling());
            let (Some(icon), Some(name), Some(place), Some(keys), Some(forget)) = (
                icon,
                name.and_downcast::<gtk::Label>(),
                place.and_downcast::<gtk::Label>(),
                keys.and_downcast::<adw::ShortcutLabel>(),
                forget,
            ) else {
                return;
            };
            let shown = object.borrow::<Rc<Row>>().clone();
            let (glyph, title, under, accel) = match &*shown {
                // The name first and its folder after, as a library full of `IMG_0001.JPG` is
                // unreadable the other way round.
                Row::Photo(rel) => {
                    let (folder, file) = rel.rsplit_once('/').unwrap_or(("", rel));
                    let glyph = crate::badges::kind_icon(Kind::of(Path::new(rel)));
                    (glyph, file.to_string(), folder.to_string(), "")
                }
                Row::Command { label, accel, .. } => ("", label.to_string(), String::new(), *accel),
                // As the start page lists it, beside an icon of where it is.
                Row::Library(address) => {
                    let (name, place) = (source::name_of(address), source::place_of(address));
                    (source::icon_of(address), name, place, "")
                }
            };
            icon.set_icon_name(Some(glyph));
            icon.set_visible(!glyph.is_empty());
            name.set_text(&title);
            place.set_text(&under);
            keys.set_accelerator(accel);
            keys.set_visible(!accel.is_empty());
            forget.set_visible(matches!(&*shown, Row::Library(_)));
        });
        factory
    }

    /// Type `query` into the entry, as `VIOLETEAR_BENCH_PALETTE` does.
    #[cfg(feature = "bench")]
    pub fn type_query(&self, query: &str) {
        self.entry.set_text(query);
    }

    /// The rows listed, as each reads, and whether the library's photos are listed yet, for
    /// `VIOLETEAR_BENCH_PALETTE`.
    #[cfg(feature = "bench")]
    pub fn rows(&self) -> (Vec<String>, bool) {
        let rows = (0..self.model.n_items()).filter_map(|at| self.row(at));
        let rows = rows.map(|row| match &*row {
            Row::Photo(rel) => rel.clone(),
            Row::Command { label, .. } => label.to_string(),
            Row::Library(address) => address.clone(),
        });
        (rows.collect(), self.photos.borrow().is_some())
    }

    /// Whether the rows shown answer the query typed, which the entry hands on after a pause of
    /// its own and the palette ranks after another.
    #[cfg(feature = "bench")]
    pub fn settled(&self) -> bool {
        *self.shown.borrow() == self.entry.text() && !self.debounce.waiting()
    }

    /// The entry's text, for `VIOLETEAR_BENCH_RECENT`.
    #[cfg(feature = "bench")]
    pub fn text(&self) -> String {
        self.entry.text().to_string()
    }

    /// Pick the highlighted row, as Enter does.
    #[cfg(feature = "bench")]
    pub fn enter(&self) {
        self.pick(false);
    }
}

/// Whether Delete in an entry holding `text`, with its caret at `caret` and text `selected` or
/// not, is free for the list: with nothing selected and nothing after the caret to delete.
fn delete_is_free(text: &str, caret: i32, selected: bool) -> bool {
    !selected && caret as usize >= text.chars().count()
}

/// Whether the library's photos `listed` are still all its photos by name after `event`: news
/// of a photo they hold, as a write to its sidecar brings, keeps them, while a photo removed or
/// one they do not hold changes them. A folder made or moved, a walk's end and the rest keep them,
/// as each photo they move comes with news of its own.
// ponytail: looks the photo up a name at a time, 50,000 comparisons for each photo's news in a
// library of 50,000; a set beside the list if a large cull feels it.
fn keeps(listed: &[String], event: &Event) -> bool {
    match event {
        Event::Changed(rel) => listed.contains(rel),
        Event::Removed(_) => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A burst of sidecar writes keeps Go to Photo's list, a photo come or gone does not.
    #[test]
    fn only_news_of_a_listed_photo_keeps_the_list() {
        let listed = ["a/IMG_1.JPG".to_string()];
        assert!(keeps(&listed, &Event::Changed("a/IMG_1.JPG".to_string())));
        assert!(!keeps(&listed, &Event::Changed("a/IMG_2.JPG".to_string())));
        assert!(!keeps(&listed, &Event::Removed("a/IMG_1.JPG".to_string())));
        assert!(keeps(
            &listed,
            &Event::Analysed {
                measured: 16,
                left: 0,
                vectors_only: false
            }
        ));
    }

    #[test]
    fn delete_forgets_a_library_only_with_nothing_after_the_caret() {
        assert!(delete_is_free("", 0, false));
        assert!(delete_is_free("lisböa", 6, false), "counted in characters");
        assert!(!delete_is_free("lisbon", 3, false));
        assert!(!delete_is_free("lisbon", 6, true));
    }

    #[test]
    fn only_a_leading_angle_switches_to_the_commands() {
        assert_eq!(parse_query("", Mode::Photos), (Mode::Photos, ""));
        assert_eq!(parse_query(">ren", Mode::Photos), (Mode::Commands, "ren"));
        assert_eq!(parse_query("a>b", Mode::Photos), (Mode::Photos, "a>b"));
        assert_eq!(
            parse_query("lis", Mode::Libraries),
            (Mode::Libraries, "lis")
        );
    }

    #[test]
    fn the_list_keys_step_a_row_a_page_and_to_the_ends() {
        assert_eq!(step(gdk::Key::Down, 0, 25), Some(1));
        assert_eq!(step(gdk::Key::Up, 0, 25), Some(0));
        assert_eq!(step(gdk::Key::Page_Down, 20, 25), Some(24));
        assert_eq!(step(gdk::Key::End, 0, 25), Some(24));
        assert_eq!(step(gdk::Key::a, 0, 25), None);
        assert_eq!(step(gdk::Key::Down, 0, 0), None);
    }

    #[test]
    fn go_to_photo_leads_with_the_photos_opened_lately() {
        let library: Vec<String> = ["a/one.jpg", "a/two.jpg", "b/three.jpg"]
            .map(String::from)
            .into();
        let recent = ["b/three.jpg", "gone.jpg"].map(String::from);
        // Before the library is listed the recent photos stand for it.
        assert_eq!(photo_rows(None, &recent, ""), ["b/three.jpg", "gone.jpg"]);
        // Once it is, a photo gone from it leaves the recent ones, and the rest follow in order.
        let library = Some(library.as_slice());
        assert_eq!(
            photo_rows(library, &recent, ""),
            ["b/three.jpg", "a/one.jpg", "a/two.jpg"]
        );
        assert_eq!(photo_rows(library, &recent, "two"), ["a/two.jpg"]);
        // Among photos matched alike, the one opened lately leads.
        assert_eq!(
            photo_rows(library, &recent, "jpg"),
            ["b/three.jpg", "a/one.jpg", "a/two.jpg"]
        );
    }

    #[test]
    fn the_photos_opened_lately_follow_a_rename() {
        let state = State::default();
        state
            .0
            .recent
            .replace(["p1", "p2", "q"].map(String::from).into());
        let swap = [("p1", "p2"), ("p2", "p1")].map(|(f, t)| (f.to_string(), t.to_string()));
        state.renamed(&swap);
        assert_eq!(*state.0.recent.borrow(), ["p2", "p1", "q"]);
    }
}
