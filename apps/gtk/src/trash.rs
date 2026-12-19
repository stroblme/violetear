//! Deleting photos, after accent's: Delete or Move to Trash… asks first, then moves the current
//! photos to the Trash through GIO, each with its sidecars, and a closed stack's top with the rest
//! of its stack where Delete Whole Stacks is on (`colibri_core::trash`). A file GIO cannot trash,
//! as on a system mount or in a sandbox without a trash portal, is deleted for good after a second
//! question. A library elsewhere has no Trash of the desktop's, so there one question asks to
//! delete them for good on a host, or into the trash bin of a Nextcloud that keeps one, as
//! accent's remote vault asks. The view in front then steps on from the photos gone, before the
//! watcher's news removes their rows.

use crate::item::Item;
use crate::source::Source;
use crate::views::Front;
use crate::window::{Window, photos};
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Move to Trash… on Delete, pressed alone in a view that names the current photos and lets the
/// key by, as a text being typed into and a loupe tool with the keyboard do not. The action is
/// off where it does not apply.
pub fn connect(window: &Rc<Window>) {
    let keys = gtk::EventControllerKey::new();
    let weak = Rc::downgrade(window);
    keys.connect_key_pressed(move |_, key, _, state| {
        let delete = matches!(key, gdk::Key::Delete | gdk::Key::KP_Delete);
        let views = |w: &Rc<Window>| {
            use Front::*;
            matches!(
                w.front(),
                Grid | Loupe | Compare | Survey | Groups | Quality
            )
        };
        let window = (weak.upgrade()).filter(|w| delete && crate::cull::alone(state) && views(w));
        match window {
            Some(window) => {
                let _ = WidgetExt::activate_action(&window.window, "win.trash", None);
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
    window.tabs.add_controller(keys);
}

/// Ask whether to move the current photos to the Trash, and move them once the user says so. A
/// closed stack's cell stands for its stack in the views that show the grid's cells.
pub fn ask(window: &Rc<Window>) {
    let chosen: Vec<String> = window.current().iter().map(Item::rel).collect();
    let closed = match (window.front(), window.grid()) {
        (Front::Groups | Front::Quality, _) | (_, None) => Vec::new(),
        (_, Some(grid)) => grid.closed(),
    };
    let whole = window.shell.config.borrow().trash_stacks;
    let rels = colibri_core::trash::photos(&chosen, &closed, whole);
    let heading = match &rels[..] {
        [] => return,
        [one] => format!("Move {} to the Trash?", name(one)),
        many => format!("Move {} Photos to the Trash?", many.len()),
    };
    let unsaved = rels.iter().filter(|rel| window.edit.unsaved(rel)).count();
    if let Some(library) = window.library().filter(|l| l.local().is_none()) {
        return ask_elsewhere(window, &library, &chosen, rels, unsaved);
    }
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(body(rels.len(), unsaved))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("trash", "_Move to Trash")]);
    dialog.set_response_appearance("trash", adw::ResponseAppearance::Destructive);
    let weak = Rc::downgrade(window);
    dialog.connect_response(None, move |_, response| {
        if let Some(window) = weak.upgrade().filter(|_| response == "trash") {
            trash(&window, rels.clone());
        }
    });
    dialog.present(Some(&window.window));
}

/// What the question says of `n` photos, `unsaved` of them with edits not saved, which go with
/// them, since an edit is written nowhere until it is saved.
fn body(n: usize, unsaved: usize) -> String {
    let kept = match n {
        1 => "Its ratings and tags go with it, and it can be restored from the Trash.",
        _ => "Their ratings and tags go with them, and they can be restored from the Trash.",
    };
    format!("{kept}{}", lost(n, unsaved))
}

/// What a question adds of `n` photos, `unsaved` of them with edits not saved.
fn lost(n: usize, unsaved: usize) -> String {
    match (n, unsaved) {
        (_, 0) => String::new(),
        (1, _) => " Its edits are not saved and will be lost.".to_string(),
        (_, 1) => " One of them has edits that are not saved, which will be lost.".to_string(),
        (_, u) => format!(" {u} of them have edits that are not saved, which will be lost."),
    }
}

/// Ask whether to delete the photos at `rels` from `library`, a library elsewhere, `chosen` being
/// those picked and the rest of their stacks the others, and delete them once the user says so.
/// A host or a plain WebDAV server keeps no trash, so they go for good, while a Nextcloud that
/// keeps one takes them into it.
fn ask_elsewhere(
    window: &Rc<Window>,
    library: &Source,
    chosen: &[String],
    rels: Vec<String>,
    unsaved: usize,
) {
    let keeps = library.keeps_deleted();
    let place = match library {
        Source::Ssh { url, .. } => url.host.clone(),
        _ => crate::source::host_of(&library.address()).to_string(),
    };
    let (heading, button) = match (keeps, &rels[..]) {
        (false, _) => ("Delete Permanently?".to_string(), "_Delete"),
        (true, [one]) => (
            format!("Move {} to Nextcloud's Trash?", name(one)),
            "_Move to Trash",
        ),
        (true, many) => (
            format!("Move {} Photos to Nextcloud's Trash?", many.len()),
            "_Move to Trash",
        ),
    };
    let body = elsewhere(chosen, rels.len(), &place, keeps);
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(format!("{body}{}", lost(rels.len(), unsaved)))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("delete", button)]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    let weak = Rc::downgrade(window);
    dialog.connect_response(None, move |_, response| {
        if let Some(window) = weak.upgrade().filter(|_| response == "delete") {
            delete_elsewhere(&window, rels.clone(), keeps);
        }
    });
    dialog.present(Some(&window.window));
}

/// What the question of a library elsewhere says of deleting the photos `chosen`, `all` with the
/// rest of their stacks, at `place`, which `keeps` them in its trash bin or deletes them for good.
fn elsewhere(chosen: &[String], all: usize, place: &str, keeps: bool) -> String {
    let stacked = all.saturating_sub(chosen.len());
    let what = match (chosen, stacked) {
        ([one], 0) => format!("{} and its sidecars", name(one)),
        ([one], 1) => format!(
            "{}, the other photo of its stack and their sidecars",
            name(one)
        ),
        ([one], k) => format!(
            "{}, the {k} other photos of its stack and their sidecars",
            name(one)
        ),
        (many, 0) => format!("{} photos and their sidecars", many.len()),
        (many, 1) => format!(
            "{} photos, the other photo of their stacks and their sidecars",
            many.len()
        ),
        (many, k) => format!(
            "{} photos, the {k} other photos of their stacks and their sidecars",
            many.len()
        ),
    };
    match keeps {
        true => format!(
            "{what} will go to the trash on {place}, where they can be restored from Deleted files."
        ),
        false => {
            format!("{what} will be deleted on {place}, which has no trash. This cannot be undone.")
        }
    }
}

/// Delete the photos at `rels` from the library elsewhere on a worker, with one toast for all of
/// them that says whether they went into the trash bin it `keeps`, and one for each file that
/// failed.
fn delete_elsewhere(window: &Rc<Window>, rels: Vec<String>, keeps: bool) {
    let Some(library) = window.library() else {
        return;
    };
    let next = next(window, &rels);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let asked = rels.clone();
        let done = match off_thread("delete", move || library.delete(&asked)).await {
            Some(Ok(done)) => done,
            Some(Err(e)) => return window.toast(&format!("Cannot delete the photos: {e}")),
            None => return,
        };
        let mut deleted = HashSet::new();
        for (rel, gone) in done {
            match gone {
                Ok(()) => drop(deleted.insert(rel)),
                Err(e) => window.toast(&format!("Cannot delete {}: {e}", name(&rel))),
            }
        }
        let gone: Vec<String> = rels.into_iter().filter(|r| deleted.contains(r)).collect();
        if !gone.is_empty() {
            window.toast(&match keeps {
                true => format!("Moved {} to Nextcloud's trash", said(&gone)),
                false => format!("Deleted {}", said(&gone)),
            });
            step(&window, &gone, next);
        }
    });
}

/// Move the photos at `rels` to the Trash with their sidecars, with one toast for all of them,
/// and ask before deleting for good what GIO cannot trash.
fn trash(window: &Rc<Window>, rels: Vec<String>) {
    let Some(root) = (window.library()).and_then(|l| Some(l.local()?.root().to_path_buf())) else {
        return;
    };
    let next = next(window, &rels);
    let window = window.clone();
    glib::spawn_future_local(async move {
        let (from, listed) = (root.clone(), rels.clone());
        let files = off_thread("trash", move || colibri_core::trash::files(&from, &listed)).await;
        let files = match files {
            Some(Ok(files)) => files,
            Some(Err(e)) => return window.toast(&format!("Cannot move to the Trash: {e}")),
            None => return,
        };
        let (mut moved, mut refused) = (Vec::new(), Vec::new());
        for path in files {
            match gio::File::for_path(&path)
                .trash_future(glib::Priority::DEFAULT)
                .await
            {
                Ok(()) => moved.push(path),
                // What a system mount, as /tmp, or a sandbox without a trash portal answers, where
                // the only delete left is the permanent one, which is asked about.
                Err(e) if e.matches(gio::IOErrorEnum::NotSupported) => refused.push(path),
                Err(e) => window.toast(&format!(
                    "Cannot move {} to the Trash: {}",
                    file_name(&path),
                    e.message()
                )),
            }
        }
        let gone = among(&root, &rels, &moved);
        if !gone.is_empty() {
            window.toast(&format!("Moved {} to the Trash", said(&gone)));
            step(&window, &gone, next.clone());
        }
        if !refused.is_empty() {
            confirm_delete(&window, root, rels, refused, next);
        }
    });
}

/// Ask before deleting for good `refused`, the files of the photos at `rels` GIO could not
/// trash, since nothing brings them back.
fn confirm_delete(
    window: &Rc<Window>,
    root: PathBuf,
    rels: Vec<String>,
    refused: Vec<PathBuf>,
    next: Option<Item>,
) {
    let named = among(&root, &rels, &refused);
    let (what, it) = match named.len() {
        0 => (format!("{} sidecars", refused.len()), "them"),
        1 => (said(&named), "it"),
        _ => (said(&named), "them"),
    };
    let dialog = adw::AlertDialog::builder()
        .heading("Delete Permanently?")
        .body(format!(
            "{what} cannot be moved to the Trash on this system. Deleting {it} cannot be undone."
        ))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("delete", "_Delete")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    let weak = Rc::downgrade(window);
    dialog.connect_response(None, move |_, response| {
        if let Some(window) = weak.upgrade().filter(|_| response == "delete") {
            delete(
                &window,
                root.clone(),
                rels.clone(),
                refused.clone(),
                next.clone(),
            );
        }
    });
    dialog.present(Some(&window.window));
}

/// Delete the files `paths` of the photos at `rels` for good, on a worker, with one toast for
/// all of them.
fn delete(
    window: &Rc<Window>,
    root: PathBuf,
    rels: Vec<String>,
    paths: Vec<PathBuf>,
    next: Option<Item>,
) {
    let window = window.clone();
    glib::spawn_future_local(async move {
        let done = off_thread("delete", move || {
            (paths.into_iter())
                .map(|path| (std::fs::remove_file(&path), path))
                .collect::<Vec<_>>()
        })
        .await;
        let mut deleted = Vec::new();
        for (answer, path) in done.unwrap_or_default() {
            match answer {
                Ok(()) => deleted.push(path),
                Err(e) => window.toast(&format!("Cannot delete {}: {e}", file_name(&path))),
            }
        }
        let gone = among(&root, &rels, &deleted);
        if !gone.is_empty() {
            window.toast(&format!("Deleted {}", said(&gone)));
            step(&window, &gone, next);
        }
    });
}

/// Step the view in front on from the photos `gone`: the loupe shows `next`, or goes back to the
/// grid with none left, the grid selects it, and compare and survey drop what they showed of them.
fn step(window: &Rc<Window>, gone: &[String], next: Option<Item>) {
    // Their edits went with them, as the question said, so closing the window asks about none.
    window.edit.gone(gone);
    let gone: HashSet<String> = gone.iter().cloned().collect();
    match window.front() {
        Front::Loupe => match (window.loupe(), next) {
            (Some(loupe), Some(next)) => {
                loupe.show(&next);
                window.loupe_moved();
            }
            _ => window.grid_with(None),
        },
        Front::Grid => {
            if let (Some(grid), Some(next)) = (window.grid(), next) {
                grid.select(&next);
            }
        }
        Front::Compare => {
            if let Some(compare) = window.compare.borrow().clone() {
                compare.gone(&gone);
            }
        }
        Front::Survey => {
            if let Some(survey) = window.survey.borrow().clone() {
                survey.gone(&gone);
            }
        }
        _ => {}
    }
}

/// The photo the grid or the loupe steps on to once the photos at `rels` are gone.
fn next(window: &Window, rels: &[String]) -> Option<Item> {
    let grid = window.grid()?;
    let order: Vec<String> = grid.items().map(|i| i.rel()).collect();
    grid.store.item(after(&order, rels)? as u32).and_downcast()
}

/// Where in `order` the photo after the last of `gone` stands, passing over the rest of them, or
/// the one before the first of them where none is after.
fn after(order: &[String], gone: &[String]) -> Option<usize> {
    let gone: HashSet<&str> = gone.iter().map(String::as_str).collect();
    let stays = |at: &usize| !gone.contains(order[*at].as_str());
    let first = (0..order.len()).find(|at| !stays(at))?;
    let last = (0..order.len()).rev().find(|at| !stays(at))?;
    (last + 1..order.len())
        .find(stays)
        .or_else(|| (0..first).rev().find(stays))
}

/// Those of the photos at `rels` under `root` whose own file `paths` holds.
fn among(root: &Path, rels: &[String], paths: &[PathBuf]) -> Vec<String> {
    let paths: HashSet<&PathBuf> = paths.iter().collect();
    (rels.iter())
        .filter(|rel| paths.contains(&root.join(rel)))
        .cloned()
        .collect()
}

/// How a toast or a question names the photos at `rels`: one by its name, several by their
/// number.
fn said(rels: &[String]) -> String {
    match rels {
        [one] => name(one).to_string(),
        many => photos(many.len()),
    }
}

fn name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_views_step_on_past_the_last_photo_gone() {
        let order: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();
        let gone = |rels: &[&str]| {
            after(
                &order,
                &rels.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(gone(&["b", "d"]), Some(4));
        assert_eq!(gone(&["c"]), Some(3));
        assert_eq!(gone(&["d", "e"]), Some(2), "the one before at the end");
        assert_eq!(gone(&["a", "b", "c", "d", "e"]), None);
        assert_eq!(gone(&["x"]), None, "a partner a closed stack hid");
    }

    #[test]
    fn a_library_elsewhere_names_the_stacks_and_where_they_go() {
        let one = ["a/IMG_1.JPG".to_string()];
        assert_eq!(
            elsewhere(&one, 1, "box", false),
            "IMG_1.JPG and its sidecars will be deleted on box, which has no trash. This cannot be undone."
        );
        assert_eq!(
            elsewhere(&one, 3, "cloud.example", true),
            "IMG_1.JPG, the 2 other photos of its stack and their sidecars will go to the trash on \
             cloud.example, where they can be restored from Deleted files."
        );
        let two = ["a".to_string(), "b".to_string()];
        assert!(
            elsewhere(&two, 3, "box", false)
                .starts_with("2 photos, the other photo of their stacks")
        );
    }

    #[test]
    fn the_question_names_the_edits_lost() {
        assert!(!body(1, 0).contains("edits") && !body(3, 0).contains("edits"));
        assert!(body(1, 1).ends_with(" Its edits are not saved and will be lost."));
        assert!(body(3, 1).contains(" One of them has edits that are not saved"));
        assert!(body(3, 2).contains(" 2 of them have edits that are not saved"));
    }
}
