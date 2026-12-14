//! Import from a camera or a card (`import` in the core): a dialog that lists the cards and
//! cameras mounted, previews where each photo goes under the name template, and copies or moves
//! them under a progress bar.
//!
//! A card is a mount with a `DCIM` folder, and a camera one that gvfs mounts through gphoto2,
//! read through its FUSE path. The source is scanned once on a worker (`import::Scan`), and each
//! template is planned from that scan once typing pauses, one plan at a time, as a plan hashes the
//! photos that may be duplicates. The library's watcher sees the copies land, so the index is not
//! told.

use crate::moves::{self, Row};
use crate::toasts::Toast;
use crate::window::{Window, name_of};
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::import::{self, Action, Options, Plan, Report, Scan};
use gtk::{gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long typing pauses before the template is planned again.
const SETTLE: Duration = Duration::from_millis(300);

thread_local! {
    /// GIO's volume monitor, which lives only while it is held, so the process holds it.
    static MOUNTS: OnceCell<gio::VolumeMonitor> = const { OnceCell::new() };
}

/// A place a dialog may import from, before it is looked at.
struct Candidate {
    name: String,
    path: PathBuf,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A mount, a source where it holds a `DCIM` folder.
    Card,
    /// A gphoto2 mount, imported whole.
    Camera,
    /// A folder chosen, its `DCIM` taken where it is a card's root.
    Folder,
}

/// A place the dialog imports from: a card's `DCIM`, a camera or a folder.
#[derive(Clone)]
struct Source {
    name: String,
    path: PathBuf,
}

/// Where the dialog is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Choosing, with the plan shown once it lands.
    Choosing,
    /// A move's Import pressed once, waiting for the second press that confirms it.
    Confirming,
    Running,
    /// A run done with failures, which the list shows.
    Failed,
}

pub struct Import {
    dialog: adw::Dialog,
    source: adw::ComboRow,
    names: gtk::StringList,
    /// The sources [`Import::names`] lists, in its order.
    sources: RefCell<Vec<Source>>,
    template: adw::EntryRow,
    /// Where the first photo goes, or why the template names no file.
    example: gtk::Label,
    moving: adw::SwitchRow,
    /// The plan's list, or a status page while there is none.
    pages: gtk::Stack,
    status: adw::StatusPage,
    rows: gio::ListStore,
    summary: gtk::Label,
    progress: gtk::ProgressBar,
    button: gtk::Button,
    library: PathBuf,
    /// The source scanned or being scanned, which picking it again leaves alone.
    scanning: RefCell<Option<PathBuf>>,
    /// Its scan, `None` until it lands.
    scan: RefCell<Option<Arc<Scan>>>,
    /// The plan for the scan and the template shown, `None` while it is planned or cannot be.
    plan: RefCell<Option<Plan>>,
    stage: Cell<Stage>,
    /// Counts the scans asked for, so only the newest lands.
    ticket: Cell<u64>,
    /// Whether a plan is on its way, which plans again as it lands if what it was for changed.
    planning: Cell<bool>,
    soon: RefCell<Option<glib::SourceId>>,
    cancel: Arc<AtomicBool>,
    window: Weak<Window>,
}

/// Open the import dialog, on `folder` where one is given, or bring `folder` into the one open.
pub fn open(window: &Rc<Window>, folder: Option<PathBuf>) {
    let first = folder.map(|path| Candidate {
        name: name_of(&path),
        path,
        kind: Kind::Folder,
    });
    open_on(window, first);
}

/// Open the dialog on the mounted cards and cameras, `first` before them and picked.
fn open_on(window: &Rc<Window>, first: Option<Candidate>) {
    let open = window.importing.borrow().clone();
    if let Some(import) = open {
        if let Some(first) = first {
            import.add(vec![first], true);
        }
        return;
    }
    let Some(library) = window.library() else {
        return window.toast("Open a folder to import into first");
    };
    if window.window.visible_dialog().is_some() {
        return;
    }
    let import = Import::new(window, library.root());
    window.importing.replace(Some(import.clone()));
    let weak = Rc::downgrade(window);
    import.dialog.connect_closed(move |_| {
        if let Some(window) = weak.upgrade() {
            window.importing.take();
        }
    });
    import.dialog.present(Some(&window.window));
    let mounts = MOUNTS.with(|m| m.get_or_init(gio::VolumeMonitor::get).mounts());
    let candidates = first.into_iter().chain(mounts.iter().filter_map(candidate));
    import.add(candidates.collect(), true);
}

/// Offer an import in a toast whenever a card or a camera is mounted while a library is open, or
/// list it in the dialog open. On idle after the window opens, since GIO asks gvfs's volume
/// monitors over D-Bus as it starts one.
pub fn watch(window: &Rc<Window>) {
    let weak = Rc::downgrade(window);
    glib::idle_add_local_once(move || {
        let monitor = MOUNTS.with(|m| m.get_or_init(gio::VolumeMonitor::get).clone());
        monitor.connect_mount_added(move |_, mount| {
            if let (Some(window), Some(found)) = (weak.upgrade(), candidate(mount)) {
                offer(&window, found);
            }
        });
    });
}

/// Look at `found`, a mount just added, on a worker, and offer it where it is a source.
fn offer(window: &Rc<Window>, found: Candidate) {
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let found = off_thread("mounts", move || probe(vec![found])).await;
        let source = found.and_then(|found| found.into_iter().next());
        let (Some(window), Some(source)) = (weak.upgrade(), source) else {
            return;
        };
        let open = window.importing.borrow().clone();
        if let Some(import) = open {
            return import.put(vec![source], false);
        }
        if window.library().is_none() {
            return;
        }
        let weak = Rc::downgrade(&window);
        let said = format!("{} is connected", source.name);
        let toast = Toast::new(&said).button("_Import…", move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Source { name, path } = source.clone();
            let kind = Kind::Folder;
            open_on(&window, Some(Candidate { name, path, kind }));
        });
        window.toasts.add(toast);
    });
}

/// `mount` as a place to import from, a camera where gphoto2 mounts it. One with no local path,
/// as a camera has without gvfs's FUSE daemon, cannot be read.
fn candidate(mount: &gio::Mount) -> Option<Candidate> {
    let root = mount.root();
    let kind = match root.uri_scheme().as_deref() {
        Some("gphoto2") => Kind::Camera,
        _ => Kind::Card,
    };
    Some(Candidate {
        name: mount.name().to_string(),
        path: root.path()?,
        kind,
    })
}

/// The sources among `candidates`, looked at on the disk, which a camera may be slow to answer.
fn probe(candidates: Vec<Candidate>) -> Vec<Source> {
    (candidates.into_iter())
        .filter_map(|Candidate { name, path, kind }| {
            let dcim = path.join("DCIM");
            let path = match kind {
                Kind::Camera => path,
                _ if dcim.is_dir() => dcim,
                Kind::Card => return None,
                Kind::Folder => path,
            };
            Some(Source { name, path })
        })
        .collect()
}

impl Import {
    fn new(window: &Rc<Window>, library: &Path) -> Rc<Import> {
        let config = window.shell.config.borrow().clone();
        let header = adw::HeaderBar::new();
        let choose = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Choose Folder…")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let names = gtk::StringList::new(&[]);
        let source = adw::ComboRow::builder()
            .title("Source")
            .model(&names)
            .build();
        source.add_suffix(&choose);
        let template = adw::EntryRow::builder()
            .title("Folders and Name")
            .text(&config.import_template)
            .build();
        let moving = adw::SwitchRow::builder()
            .title("Move Photos")
            .subtitle("Delete each photo from the source once it is copied")
            .active(config.import_move)
            .build();
        let example = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .margin_top(6)
            .css_classes(["caption", "dimmed"])
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&source);
        group.add(&template);
        group.add(&moving);
        group.add(&example);

        let (rows, list) = moves::list();
        let status = adw::StatusPage::builder()
            .css_classes(["compact"])
            .vexpand(true)
            .build();
        let reading = adw::StatusPage::builder()
            .title("Reading the Photos…")
            .paintable(&adw::SpinnerPaintable::new(None::<&gtk::Widget>))
            .css_classes(["compact"])
            .vexpand(true)
            .build();
        let pages = gtk::Stack::new();
        pages.add_named(&list, Some("photos"));
        pages.add_named(&status, Some("status"));
        pages.add_named(&reading, Some("reading"));
        // While the mounts are looked at.
        pages.set_visible_child_name("reading");
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(18)
            .margin_end(18)
            .margin_top(6)
            .build();
        content.append(&group);
        content.append(&pages);

        let summary = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .build();
        let progress = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .show_text(true)
            .visible(false)
            .build();
        let button = gtk::Button::builder()
            .label("Import")
            .valign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        let bottom = gtk::Box::builder()
            .spacing(18)
            .margin_start(18)
            .margin_end(18)
            .margin_top(12)
            .margin_bottom(18)
            .build();
        bottom.append(&summary);
        bottom.append(&progress);
        bottom.append(&button);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));
        view.add_bottom_bar(&bottom);
        let dialog = adw::Dialog::builder()
            .title("Import Photos")
            .content_width(620)
            .content_height(680)
            .child(&view)
            .build();
        let import = Rc::new(Import {
            dialog,
            source,
            names,
            sources: RefCell::default(),
            template,
            example,
            moving,
            pages,
            status,
            rows,
            summary,
            progress,
            button,
            library: library.to_path_buf(),
            scanning: RefCell::default(),
            scan: RefCell::default(),
            plan: RefCell::default(),
            stage: Cell::new(Stage::Choosing),
            ticket: Cell::new(0),
            planning: Cell::new(false),
            soon: RefCell::default(),
            cancel: Arc::default(),
            window: Rc::downgrade(window),
        });
        import.connect(&choose);
        import.show_stage();
        import
    }

    fn connect(self: &Rc<Self>, choose: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.source.connect_selected_notify(move |_| {
            if let Some(import) = weak.upgrade() {
                import.rescan();
            }
        });
        let weak = Rc::downgrade(self);
        self.template.connect_changed(move |_| {
            if let Some(import) = weak.upgrade() {
                import.replan_soon();
            }
        });
        let weak = Rc::downgrade(self);
        self.moving.connect_active_notify(move |_| {
            if let Some(import) = weak.upgrade() {
                import.unconfirm();
                import.show_stage();
            }
        });
        let weak = Rc::downgrade(self);
        self.button.connect_clicked(move |_| {
            if let Some(import) = weak.upgrade() {
                import.pressed();
            }
        });
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            if let Some(import) = weak.upgrade() {
                import.choose();
            }
        });
    }

    /// Look at `candidates` on a worker and list those that are sources, picking the first of
    /// them where `pick` is set.
    fn add(self: &Rc<Self>, candidates: Vec<Candidate>, pick: bool) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = off_thread("mounts", move || probe(candidates)).await;
            if let Some(import) = weak.upgrade() {
                import.put(found.unwrap_or_default(), pick);
            }
        });
    }

    /// List `found`, picking the first of them where `pick` is set, and say so where there is no
    /// source at all.
    fn put(self: &Rc<Self>, found: Vec<Source>, pick: bool) {
        let at = self.sources.borrow().len() as u32;
        let names: Vec<&str> = found.iter().map(|s| s.name.as_str()).collect();
        self.sources.borrow_mut().extend(found.iter().cloned());
        self.names.splice(at, 0, &names);
        if pick && !found.is_empty() {
            self.source.set_selected(at);
        }
        // The first source listed is picked by the row itself.
        self.rescan();
        if self.sources.borrow().is_empty() {
            self.say(
                "camera-photo-symbolic",
                "No Card or Camera Found",
                "Connect a camera or insert a card, or choose a folder to import from",
            );
        }
    }

    /// Ask for a folder to import from and pick it.
    fn choose(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder()
            .title("Choose a Folder to Import From")
            .build()
            .select_folder(
                Some(&window.window),
                gio::Cancellable::NONE,
                move |chosen| match chosen {
                    Ok(folder) => {
                        if let (Some(import), Some(path)) = (weak.upgrade(), folder.path()) {
                            let name = name_of(&path);
                            import.add(
                                vec![Candidate {
                                    name,
                                    path,
                                    kind: Kind::Folder,
                                }],
                                true,
                            );
                        }
                    }
                    // Dismissing the chooser lands here too, so this is not worth a message.
                    Err(e) => tracing::debug!("select folder: {e}"),
                },
            );
    }

    /// Scan the source picked on a worker, then plan it, unless it is the one scanned already.
    fn rescan(self: &Rc<Self>) {
        let source = (self.sources.borrow())
            .get(self.source.selected() as usize)
            .cloned();
        let Some(source) = source else {
            return;
        };
        if self.scanning.borrow().as_ref() == Some(&source.path) {
            return;
        }
        self.scanning.replace(Some(source.path.clone()));
        self.unconfirm();
        self.scan.take();
        self.plan.take();
        self.show_stage();
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        self.source.set_subtitle(&source.path.display().to_string());
        self.pages.set_visible_child_name("reading");
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let path = source.path.clone();
            let scanned = off_thread("import scan", move || Scan::read(&path)).await;
            let Some(import) = weak.upgrade().filter(|i| i.ticket.get() == ticket) else {
                return;
            };
            match scanned {
                Some(Ok(scan)) => {
                    import.scan.replace(Some(Arc::new(scan)));
                    import.replan();
                }
                failed => {
                    // Picking it again tries again.
                    import.scanning.take();
                    let why = match failed {
                        Some(Err(e)) => format!("Cannot read {}: {e}", source.name),
                        _ => "Its worker stopped".to_string(),
                    };
                    import.say("dialog-warning-symbolic", "Cannot Read the Photos", &why);
                }
            }
        });
    }

    /// Plan the template once typing pauses for [`SETTLE`], Import waiting for it.
    fn replan_soon(self: &Rc<Self>) {
        self.unconfirm();
        self.plan.take();
        self.show_stage();
        if let Some(id) = self.soon.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(import) = weak.upgrade() {
                import.soon.take();
                import.replan();
            }
        });
        self.soon.replace(Some(id));
    }

    /// Plan the scan by the template on a worker, unless a plan is on its way already, which
    /// plans again as it lands if the source or the template changed meanwhile.
    fn replan(self: &Rc<Self>) {
        let Some(scan) = self.scan.borrow().clone() else {
            return;
        };
        if self.planning.replace(true) {
            return;
        }
        let (library, template) = (self.library.clone(), self.template.text().to_string());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (planned_scan, planned_template) = (scan.clone(), template.clone());
            let planned = off_thread("import plan", move || {
                planned_scan.plan(&library, &planned_template)
            })
            .await;
            let Some(import) = weak.upgrade() else {
                return;
            };
            import.planning.set(false);
            let same_scan = (import.scan.borrow().as_ref()).is_some_and(|s| Arc::ptr_eq(s, &scan));
            if !same_scan || import.template.text() != template {
                return import.replan();
            }
            match planned {
                Some(Ok(plan)) => import.show(plan),
                Some(Err(e)) => import.refuse(&e.to_string()),
                None => import.refuse("Its worker stopped"),
            }
        });
    }

    /// Show `plan`: where the first photo goes, each photo with its destination, and the counts.
    fn show(&self, plan: Plan) {
        self.template.remove_css_class("error");
        self.example.remove_css_class("error");
        self.example.add_css_class("dimmed");
        let rel = |path: &Path| {
            let rel = path.strip_prefix(&self.library).unwrap_or(path);
            rel.display().to_string()
        };
        let named = |path: &Path| name_of(path);
        match plan.files.first() {
            Some(first) => self.example.set_label(&format!(
                "{} goes to {}",
                named(&first.source),
                rel(&first.dest)
            )),
            None => self.example.set_label(""),
        }
        let rows = plan.files.iter().map(|item| Row {
            from: named(&item.source),
            to: rel(&item.dest),
            tag: match item.action {
                Action::Copy => None,
                Action::Suffixed => Some("Renamed"),
                Action::Duplicate => Some("Duplicate"),
            },
            dim: item.action == Action::Duplicate,
            error: None,
        });
        moves::fill(&self.rows, rows);
        if plan.files.is_empty() {
            self.say(
                "folder-pictures-symbolic",
                "No Photos",
                "This source holds no photos to import",
            );
        } else {
            self.pages.set_visible_child_name("photos");
        }
        self.plan.replace(Some(plan));
        self.show_stage();
    }

    /// Say why the template cannot be planned, under it.
    fn refuse(&self, why: &str) {
        self.template.add_css_class("error");
        self.example.remove_css_class("dimmed");
        self.example.add_css_class("error");
        self.example.set_label(why);
        self.plan.take();
        self.show_stage();
    }

    /// The status page in place of the list, saying `title` and `description`.
    fn say(&self, icon: &str, title: &str, description: &str) {
        self.status.set_icon_name(Some(icon));
        self.status.set_title(title);
        self.status.set_description(Some(description));
        self.pages.set_visible_child_name("status");
    }

    /// Set the button, the summary and what can be changed as the stage has them.
    fn show_stage(&self) {
        let stage = self.stage.get();
        let plan = self.plan.borrow();
        let copies = plan.as_ref().map_or(0, |p| p.copies + p.suffixed);
        let choosing = matches!(stage, Stage::Choosing | Stage::Confirming);
        for row in [
            self.source.upcast_ref::<gtk::Widget>(),
            self.template.upcast_ref(),
            self.moving.upcast_ref(),
        ] {
            row.set_sensitive(choosing);
        }
        self.dialog.set_can_close(stage != Stage::Running);
        self.progress.set_visible(stage == Stage::Running);
        self.summary.set_visible(stage != Stage::Running);
        self.summary.remove_css_class("warning");
        for class in ["suggested-action", "destructive-action"] {
            self.button.remove_css_class(class);
        }
        // In header capitals, as a button's label is.
        let photos = match copies {
            1 => "1 Photo".to_string(),
            n => format!("{n} Photos"),
        };
        let (label, class) = match stage {
            Stage::Choosing if self.moving.is_active() => {
                (format!("Move {photos}"), "suggested-action")
            }
            Stage::Choosing if copies > 0 => (format!("Import {photos}"), "suggested-action"),
            Stage::Choosing => ("Import".to_string(), "suggested-action"),
            Stage::Confirming => (format!("Move {photos}"), "destructive-action"),
            Stage::Running => ("Cancel".to_string(), ""),
            Stage::Failed => ("Close".to_string(), ""),
        };
        self.button.set_label(&label);
        if !class.is_empty() {
            self.button.add_css_class(class);
        }
        self.button.set_sensitive(!choosing || copies > 0);
        match (stage, plan.as_ref()) {
            (Stage::Confirming, _) => {
                self.summary.add_css_class("warning");
                self.summary
                    .set_label("Moving deletes the originals from the source once they are copied");
            }
            (Stage::Choosing, Some(plan)) => self.summary.set_label(&said(plan)),
            (Stage::Choosing, None) => self.summary.set_label(""),
            _ => {}
        }
    }

    /// Back from a move's first press, as anything it was asked for changes.
    fn unconfirm(&self) {
        if self.stage.get() == Stage::Confirming {
            self.stage.set(Stage::Choosing);
        }
    }

    /// What the button does in each stage. A move asks for a second press first.
    fn pressed(self: &Rc<Self>) {
        match self.stage.get() {
            Stage::Choosing if self.moving.is_active() => {
                self.stage.set(Stage::Confirming);
                self.show_stage();
            }
            Stage::Choosing | Stage::Confirming => self.start(),
            Stage::Running => {
                // The copies on their way finish first.
                self.cancel.store(true, Ordering::Relaxed);
                self.button.set_sensitive(false);
            }
            Stage::Failed => {
                self.dialog.close();
            }
        }
    }

    /// Run the plan shown on a worker, its progress on the bar, keeping its template and mode in
    /// the config.
    pub(crate) fn start(self: &Rc<Self>) {
        let plan = self.plan.borrow().clone();
        let (Some(plan), Some(window)) = (plan, self.window.upgrade()) else {
            return;
        };
        if plan.copies + plan.suffixed == 0 {
            return;
        }
        let move_files = self.moving.is_active();
        let template = self.template.text().to_string();
        window.shell.update(|c| {
            c.import_template = template;
            c.import_move = move_files;
        });
        self.cancel.store(false, Ordering::Relaxed);
        self.progress.set_fraction(0.0);
        let total = plan.copies + plan.suffixed;
        self.progress.set_text(Some(&format!("0 of {total}")));
        self.stage.set(Stage::Running);
        self.show_stage();
        let (tx, mut rx) = futures_channel::mpsc::unbounded::<(usize, usize)>();
        let bar = self.progress.downgrade();
        glib::spawn_future_local(async move {
            while let Ok((done, total)) = rx.recv().await {
                if let Some(bar) = bar.upgrade() {
                    bar.set_fraction(done as f64 / total.max(1) as f64);
                    bar.set_text(Some(&format!("{done} of {total}")));
                }
            }
        });
        let (cancel, weak) = (self.cancel.clone(), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let ran = off_thread("import", move || {
                let progress = |done, total| {
                    let _ = tx.unbounded_send((done, total));
                };
                import::run(&plan, Options { move_files }, progress, &cancel)
            })
            .await;
            if let Some(import) = weak.upgrade() {
                import.done(ran, move_files);
            }
        });
    }

    /// Say what a run did in a toast, and close, or list what failed.
    fn done(&self, ran: Option<colibri_core::Result<Report>>, moved: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let report = match ran {
            Some(Ok(report)) => report,
            failed => {
                let why = match failed {
                    Some(Err(e)) => e.to_string(),
                    _ => "its worker stopped".to_string(),
                };
                window.toast(&format!("Cannot import the photos: {why}"));
                self.stage.set(Stage::Choosing);
                return self.show_stage();
            }
        };
        let duplicates = self.plan.borrow().as_ref().map_or(0, |p| p.duplicates);
        window.toast(&reported(&report, duplicates, moved));
        #[cfg(feature = "bench")]
        crate::bench::imported(&report, duplicates);
        if report.failed.is_empty() {
            self.stage.set(Stage::Choosing);
            self.show_stage();
            self.dialog.close();
            return;
        }
        let plan = self.plan.borrow();
        let dest = |source: &Path| {
            let item = plan
                .iter()
                .flat_map(|p| &p.files)
                .find(|i| i.source == source);
            item.map(|i| {
                i.dest
                    .strip_prefix(&self.library)
                    .unwrap_or(&i.dest)
                    .display()
                    .to_string()
            })
        };
        let rows = report.failed.iter().map(|(source, e)| Row {
            from: name_of(source),
            to: dest(source).unwrap_or_default(),
            tag: None,
            dim: false,
            error: Some(e.to_string()),
        });
        moves::fill(&self.rows, rows);
        self.pages.set_visible_child_name("photos");
        self.summary.set_label(&format!(
            "{} imported, {} could not be",
            photos(report.copied),
            report.failed.len()
        ));
        drop(plan);
        self.stage.set(Stage::Failed);
        self.show_stage();
    }

    /// What the plan shown copies and skips as duplicates, once it has landed, as
    /// `COLIBRI_BENCH_IMPORT` waits for.
    #[cfg(feature = "bench")]
    pub fn planned(&self) -> Option<(usize, usize)> {
        let plan = self.plan.borrow();
        plan.as_ref().map(|p| (p.copies + p.suffixed, p.duplicates))
    }
}

/// `n` photos, said.
fn photos(n: usize) -> String {
    match n {
        1 => "1 photo".to_string(),
        n => format!("{n} photos"),
    }
}

/// What `plan` copies, said under the list.
fn said(plan: &Plan) -> String {
    let mut said = format!(
        "{} to import, {}",
        photos(plan.copies + plan.suffixed),
        glib::format_size(plan.bytes)
    );
    if plan.duplicates > 0 {
        said += &format!(", {} already in the library", plan.duplicates);
    }
    said
}

/// What a run did, said in its toast.
fn reported(report: &Report, duplicates: usize, moved: bool) -> String {
    let verb = if moved { "Moved" } else { "Imported" };
    let mut said = format!("{verb} {}", photos(report.copied));
    if report.cancelled {
        said += " before the import was cancelled";
    } else if duplicates > 0 {
        said += &format!(", skipped {duplicates} already in the library");
    }
    if !report.failed.is_empty() {
        said += &format!(", {} failed", report.failed.len());
    }
    said
}
