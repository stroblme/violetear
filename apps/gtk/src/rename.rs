//! Batch rename: the current photos named by a template in their folders (`rename` in the core),
//! previewed as the template is typed and undone from the toast that says it is done.
//!
//! The preview is planned on a worker once typing pauses, and the renames run on the window's
//! writer, after the sidecar writes asked for before them, both on the host for a library there.
//! The views follow at once (`Grid::rename`), since the index hears of the new names only from
//! the watcher.

use crate::item::Item;
use crate::moves::{self, Row};
use crate::source::Source;
use crate::window::Window;
use crate::work::{Later, off_thread};
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use violetear_core::Kind;
use violetear_core::rename::{self, Conflict, Plan, Report, TOKENS};

/// How long typing pauses before the preview is planned again.
const SETTLE: Duration = Duration::from_millis(200);

pub struct Rename {
    dialog: adw::Dialog,
    entry: adw::EntryRow,
    /// Why the template cannot be planned, under the entry.
    error: gtk::Label,
    summary: gtk::Label,
    rows: gio::ListStore,
    button: gtk::Button,
    library: Arc<Source>,
    /// The photos to rename, relative to the library.
    rels: Vec<String>,
    /// The plan for the entry's text, `None` while it is being planned or cannot be.
    plan: RefCell<Option<Plan>>,
    /// Counts the plans asked for, so only the newest lands.
    ticket: Cell<u64>,
    soon: Later,
    window: Weak<Window>,
}

/// Open the dialog on the window's current photos, unless another dialog is up.
pub fn open(window: &Rc<Window>) {
    let items = window.current();
    let offered = |l: &Arc<Source>| !items.is_empty() && l.unoffered("win.rename").is_none();
    let Some(library) = window.library().filter(offered) else {
        return;
    };
    if window.window.visible_dialog().is_some() {
        return;
    }
    let rename = Rename::new(window, library, &items);
    window.renaming.replace(Some(rename.clone()));
    let weak = Rc::downgrade(window);
    rename.dialog.connect_closed(move |_| {
        if let Some(window) = weak.upgrade() {
            window.renaming.take();
        }
    });
    rename.dialog.present(Some(&window.window));
    rename.entry.grab_focus();
    rename.replan();
}

impl Rename {
    fn new(window: &Rc<Window>, library: Arc<Source>, items: &[Item]) -> Rc<Rename> {
        let cancel = gtk::Button::with_label("Cancel");
        let button = gtk::Button::builder()
            .label("Rename")
            .sensitive(false)
            .css_classes(["suggested-action"])
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&button);

        let entry = adw::EntryRow::builder()
            .title("New Name")
            .text("{name}")
            .build();
        let error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .margin_top(6)
            .css_classes(["caption", "error"])
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&entry);
        group.add(&error);
        let chips = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .build();
        for token in TOKENS {
            chips.append(&chip(&entry, token));
        }
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .margin_top(6)
            .css_classes(["heading"])
            .build();
        let (rows, list) = moves::list();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(18)
            .margin_end(18)
            .margin_bottom(18)
            .margin_top(6)
            .build();
        content.append(&group);
        content.append(&chips);
        content.append(&summary);
        content.append(&list);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title(match items.len() {
                1 => "Rename Photo".to_string(),
                n => format!("Rename {n} Photos"),
            })
            .content_width(520)
            .content_height(600)
            .child(&view)
            .build();

        let rename = Rc::new(Rename {
            dialog,
            entry,
            error,
            summary,
            rows,
            button,
            library,
            rels: items.iter().map(Item::rel).collect(),
            plan: RefCell::default(),
            ticket: Cell::new(0),
            soon: Later::default(),
            window: Rc::downgrade(window),
        });
        let dialog = rename.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        let weak = Rc::downgrade(&rename);
        rename.button.connect_clicked(move |_| {
            if let Some(rename) = weak.upgrade() {
                rename.confirm();
            }
        });
        let weak = Rc::downgrade(&rename);
        rename.entry.connect_entry_activated(move |_| {
            if let Some(rename) = weak.upgrade() {
                rename.confirm();
            }
        });
        let weak = Rc::downgrade(&rename);
        rename.entry.connect_changed(move |_| {
            if let Some(rename) = weak.upgrade() {
                rename.replan_soon();
            }
        });
        rename
    }

    /// Plan the entry's text once typing pauses for [`SETTLE`], Rename waiting for it.
    fn replan_soon(self: &Rc<Self>) {
        self.plan.take();
        self.button.set_sensitive(false);
        let weak = Rc::downgrade(self);
        self.soon.after(SETTLE, move || {
            if let Some(rename) = weak.upgrade() {
                rename.replan();
            }
        });
    }

    /// Plan the entry's text on a worker, which the operation bar shows, and show the newest plan as
    /// it lands.
    fn replan(self: &Rc<Self>) {
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let (library, rels) = (self.library.clone(), self.rels.clone());
        let template = self.entry.text();
        let busy = self.window.upgrade().map(|w| w.busy.start());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let planned = off_thread("rename", move || library.rename_plan(&rels, &template)).await;
            drop(busy);
            if let Some(rename) = weak.upgrade().filter(|r| r.ticket.get() == ticket) {
                match planned {
                    Some(Ok(plan)) => rename.show(plan),
                    Some(Err(e)) => rename.refuse(&e.to_string()),
                    None => rename.refuse("Its worker stopped"),
                }
            }
        });
    }

    /// Show `plan`: each photo with its new name and its conflicts, and Rename while it can run.
    fn show(&self, plan: Plan) {
        self.error.set_visible(false);
        self.entry.remove_css_class("error");
        let photos: Vec<&rename::Move> = (plan.moves.iter())
            .filter(|m| Kind::of(Path::new(&m.from)).is_some())
            .collect();
        let selected: HashSet<&String> = self.rels.iter().collect();
        let new: HashMap<&String, &String> = photos.iter().map(|m| (&m.from, &m.to)).collect();
        let mut said = conflicts(&plan.conflicts);
        // The photos asked for in their order, then the partners that go along.
        let rels = (self.rels.iter()).chain(
            (photos.iter())
                .map(|m| &m.from)
                .filter(|from| !selected.contains(from)),
        );
        let rows = rels.map(|rel| {
            let to = new.get(rel).copied();
            Row {
                from: name(rel).to_string(),
                to: name(to.unwrap_or(rel)).to_string(),
                tag: to.is_none().then_some("Unchanged"),
                dim: to.is_none(),
                error: said.remove(rel.as_str()).map(|said| said.join("\n")),
            }
        });
        moves::fill(&self.rows, rows);
        self.summary
            .set_label(&match (plan.conflicts.len(), photos.len()) {
                (0, 0) => "No new names".to_string(),
                (0, 1) => "1 new name".to_string(),
                (0, n) => format!("{n} new names"),
                (1, _) => "1 conflict".to_string(),
                (n, _) => format!("{n} conflicts"),
            });
        self.button
            .set_sensitive(plan.conflicts.is_empty() && !photos.is_empty());
        self.plan.replace(Some(plan));
    }

    /// Say why the entry's text cannot be planned, under it.
    fn refuse(&self, why: &str) {
        self.error.set_label(why);
        self.error.set_visible(true);
        self.entry.add_css_class("error");
        moves::fill(&self.rows, []);
        self.summary.set_label("");
        self.button.set_sensitive(false);
    }

    /// Rename by the plan shown, if it can run, and close once it has. The plan is taken, so a
    /// second Enter meanwhile runs nothing.
    pub(crate) fn confirm(self: &Rc<Self>) {
        let runnable = |p: &Plan| p.conflicts.is_empty() && !p.moves.is_empty();
        let plan = self.plan.take().filter(runnable);
        let (Some(plan), Some(window)) = (plan, self.window.upgrade()) else {
            return;
        };
        self.button.set_sensitive(false);
        let weak = Rc::downgrade(self);
        let ran = run(&window, plan, Run::New);
        glib::spawn_future_local(async move {
            let ran = ran.await;
            let Some(rename) = weak.upgrade() else {
                return;
            };
            match ran {
                Some(_) => {
                    rename.dialog.close();
                }
                None => rename.replan(),
            }
        });
    }

    /// Type `template` into the entry, as `VIOLETEAR_BENCH_RENAME` does.
    #[cfg(feature = "bench")]
    pub fn set_template(&self, template: &str) {
        self.entry.set_text(template);
    }

    /// Whether the plan shown can run.
    #[cfg(feature = "bench")]
    pub fn ready(&self) -> bool {
        self.button.is_sensitive()
    }
}

/// A button that types `token` into `entry` at its cursor, in place of what is selected there.
/// It never takes the keyboard, so the cursor stays where it was.
fn chip(entry: &adw::EntryRow, token: &'static str) -> gtk::Button {
    let chip = gtk::Button::builder()
        .label(token)
        .focus_on_click(false)
        .css_classes(["monospace"])
        .build();
    let entry = entry.downgrade();
    chip.connect_clicked(move |_| {
        if let Some(entry) = entry.upgrade() {
            entry.delete_selection();
            let mut at = entry.position();
            entry.insert_text(token, &mut at);
            entry.set_position(at);
        }
    });
    chip
}

/// What keeps each photo from its new name, by its path.
fn conflicts(conflicts: &[Conflict]) -> HashMap<&str, Vec<String>> {
    let mut said: HashMap<&str, Vec<String>> = HashMap::new();
    for conflict in conflicts {
        match conflict {
            Conflict::Shared { to, from } => {
                for rel in from {
                    let others: Vec<&str> = (from.iter())
                        .filter(|f| *f != rel)
                        .take(3)
                        .map(|f| name(f))
                        .collect();
                    let others = match from.len() - 1 {
                        n if n > others.len() => format!("{n} other photos"),
                        _ => others.join(", "),
                    };
                    let shared = format!("{} is the new name of {others} too", name(to));
                    said.entry(rel).or_default().push(shared);
                }
            }
            Conflict::Taken { to, from } => {
                let taken = format!("{} is taken by a file that stays", name(to));
                said.entry(from).or_default().push(taken);
            }
            Conflict::Partner { to, from } => {
                let partner = format!(
                    "{} stays under the new name and would stack with it",
                    name(to)
                );
                said.entry(from).or_default().push(partner);
            }
        }
    }
    said
}

/// The file name of `rel`.
fn name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// What a run of a plan is: a rename asked for, or one undone or made again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    New,
    Undo,
    Redo,
}

/// The renames the window's writer made, each by its number, and how many of them the views have
/// followed, so a sidecar write asked for before the views followed one finds its photo under the
/// new name on the writer ([`renamed`]).
#[derive(Default)]
pub struct Ledger {
    /// The number of the last rename asked for.
    pub asked: Cell<u64>,
    /// The number of the last rename the views followed, or that failed.
    followed: Cell<u64>,
    made: Made,
}

/// The moves of each rename the writer made, by its number.
pub type Made = Arc<Mutex<Vec<(u64, Vec<(String, String)>)>>>;

impl Ledger {
    /// What a write asked for now takes to the writer to find its photos there ([`renamed`]).
    pub fn now(&self) -> (u64, Made) {
        (self.followed.get(), self.made.clone())
    }
}

/// `rel` under the names the renames made after the `followed`th give it, as a write asked for
/// before the views followed them finds its photo, run on the writer after those renames. The
/// renames no later write needs are let go, since every later one was asked for after them.
pub fn renamed(made: &Made, followed: u64, rel: &str) -> String {
    let mut made = made.lock().unwrap_or_else(PoisonError::into_inner);
    made.retain(|(n, _)| *n > followed);
    let mut rel = rel.to_string();
    for (_, moves) in made.iter() {
        if let Some((_, to)) = moves.iter().find(|(from, _)| *from == rel) {
            rel.clone_from(to);
        }
    }
    rel
}

/// Make `plan`'s renames on the window's writer, after the sidecar writes asked for before them,
/// have the views follow and say so in a toast. A new rename is a step of the window's history
/// too, whose Undo the toast offers. Answers the plan that runs the renames back, `None` where
/// they failed, which a toast says too. The writer has them from the call on, so a write asked for
/// next comes after them, and the operation bar shows until they have landed.
fn run(window: &Rc<Window>, plan: Plan, how: Run) -> impl Future<Output = Option<Plan>> + use<> {
    let moves: Vec<(String, String)> = (plan.moves.iter())
        .map(|m| (m.from.clone(), m.to.clone()))
        .collect();
    let n = window.renames.asked.get() + 1;
    window.renames.asked.set(n);
    let (made, landed) = (window.renames.made.clone(), moves.clone());
    let ran = window.library().map(|library| {
        if let Some(grid) = window.grid() {
            grid.rename_asked(&moves);
        }
        window.writes.run(move || {
            let ran = library.rename(&plan);
            if ran.is_ok() {
                made.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((n, landed));
            }
            ran
        })
    });
    let (window, busy) = (window.clone(), window.busy.start());
    async move {
        let ran = ran?.await;
        drop(busy);
        if let Some(grid) = window.grid() {
            grid.rename_ran(&moves);
        }
        // The news of a long run may all have come before its end.
        window.refresh_soon();
        land(&window, ran, &moves, n, how)
    }
}

/// Have the views follow `moves`, the renames of the `n`th run asked for, as `ran` says whether
/// they landed, and say so as [`run`] does.
fn land(
    window: &Rc<Window>,
    ran: Option<violetear_api::Result<Report>>,
    moves: &[(String, String)],
    n: u64,
    how: Run,
) -> Option<Plan> {
    let ledger = &window.renames;
    let followed = || ledger.followed.set(ledger.followed.get().max(n));
    let report = match ran {
        Some(Ok(report)) => report,
        failed => {
            let why = match failed {
                Some(Err(e)) => e.to_string(),
                _ => "its worker stopped".to_string(),
            };
            window.toast(&match how {
                Run::New | Run::Redo => format!("Cannot rename the photos: {why}"),
                Run::Undo => format!("Cannot undo the rename: {why}"),
            });
            followed();
            return None;
        }
    };
    follow(window, moves);
    followed();
    let photos = moves
        .iter()
        .filter(|(from, _)| Kind::of(Path::new(from)).is_some());
    let photos = crate::window::photos(photos.count());
    match how {
        Run::Undo => window.toast(&format!("Undid the rename of {photos}")),
        Run::Redo => window.toast(&format!("Renamed {photos}")),
        Run::New => {
            #[cfg(feature = "bench")]
            crate::bench::renamed(window, report.undo.clone());
            let step = record(window, report.undo.clone());
            window.toast_undo(&format!("Renamed {photos}"), step);
        }
    }
    Some(report.undo)
}

/// Keep a rename as a step of the window's history, `back` being the plan that runs it back. Its
/// undo and its redo each run the plan that reverses the run before, a run still on its way
/// leaving the next one nothing to do. A run that fails keeps its plan and puts the step back, so
/// the same walk tries it again.
fn record(window: &Rc<Window>, back: Plan) -> u64 {
    let back = Rc::new(RefCell::new(Some(back)));
    let id = Rc::new(Cell::new(0));
    let flip = |how: Run| {
        let (back, id) = (back.clone(), id.clone());
        move |window: &Rc<Window>| {
            let Some(plan) = back.take() else {
                return;
            };
            let ran = run(window, plan.clone(), how);
            let (window, back, id) = (window.clone(), back.clone(), id.get());
            glib::spawn_future_local(async move {
                let ran = ran.await;
                if ran.is_none() {
                    window.walk_failed(id, how == Run::Undo);
                }
                back.replace(ran.or(Some(plan)));
            });
        }
    };
    let step = window.record(flip(Run::Undo), flip(Run::Redo));
    id.set(step);
    step
}

/// Run `plan`, a rename's undo, as no step of the window's history.
#[cfg(feature = "bench")]
pub fn undo(window: &Rc<Window>, plan: Plan) {
    glib::spawn_future_local(run(window, plan, Run::Undo));
}

/// Have the grid, the photo views, the Folders pane and the Info pane follow the photos `moves`
/// renamed.
fn follow(window: &Window, moves: &[(String, String)]) {
    if let Some(grid) = window.grid() {
        grid.rename(moves);
    }
    for loupe in window.loupes.borrow().iter() {
        loupe.renamed(moves);
    }
    if let Some(compare) = window.compare.borrow().clone() {
        compare.renamed(moves);
    }
    if let Some(survey) = window.survey.borrow().clone() {
        survey.renamed(moves);
    }
    window.edit.renamed(moves);
    window.palette.renamed(moves);
    window.folders.rename(moves);
    // Retitles the loupes' tabs after their photos' new names.
    window.loupe_moved();
    window.sync_info();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write asked for before the views followed two renames, a swap and then a move of the
    /// swapped photo, finds each photo where both left it, and once they followed the first, where
    /// the second left it.
    #[test]
    fn a_write_finds_its_photo_where_the_renames_not_followed_left_it() {
        let made = Made::default();
        let moves = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(f, t)| (f.to_string(), t.to_string()))
                .collect()
        };
        made.lock()
            .unwrap()
            .push((1, moves(&[("a", "b"), ("b", "a")])));
        made.lock().unwrap().push((2, moves(&[("a", "c")])));
        assert_eq!([renamed(&made, 0, "a"), renamed(&made, 0, "b")], ["b", "c"]);
        assert_eq!(renamed(&made, 1, "a"), "c");
        assert_eq!(renamed(&made, 2, "a"), "a");
        assert!(made.lock().unwrap().is_empty(), "every rename was let go");
    }
}
