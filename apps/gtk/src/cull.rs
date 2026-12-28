//! Culling from the keyboard, with Lightroom's keys: `0`–`5` set the stars, `P` picks, `X`
//! rejects, `U` lifts either, and `6`–`9` give the red, yellow, green and blue labels.
//!
//! Every edit shows at once on the photos' items and is written by [`write`] on the window's one
//! writer thread, in order, so a slow disk never holds up typing and two quick edits of one photo
//! land as they were made.
//!
//! An edit reaches the partners a closed stack's top stands for in the grid, and in the duplicates
//! or quality tab every RAW+JPEG partner the tab does not list itself, while Preferences say so.

use crate::fade;
use crate::item::Item;
use crate::views::Front;
use crate::window::{Window, photos};
use gtk::{gdk, glib};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use violetear_core::{Flag, Label, Meta, Photo};

/// What a culling key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Stars(u8),
    Flag(Flag),
    Label(Label),
}

impl Edit {
    /// The edit `key` makes alone.
    pub fn of(key: gdk::Key, state: gdk::ModifierType) -> Option<Edit> {
        if !alone(state) {
            return None;
        }
        Some(match key.to_unicode()?.to_ascii_lowercase() {
            c @ '0'..='5' => Edit::Stars(c as u8 - b'0'),
            '6' => Edit::Label(Label::Red),
            '7' => Edit::Label(Label::Yellow),
            '8' => Edit::Label(Label::Green),
            '9' => Edit::Label(Label::Blue),
            'p' => Edit::Flag(Flag::Pick),
            'x' => Edit::Flag(Flag::Reject),
            'u' => Edit::Flag(Flag::None),
            _ => return None,
        })
    }

    /// Make the edit on `meta`, where stars lift a reject and a reject takes the stars.
    pub fn apply(self, meta: &mut Meta) {
        match self {
            Edit::Stars(n) => meta.set_rating(n),
            Edit::Flag(flag) => meta.set_flag(flag),
            Edit::Label(label) => meta.label = Some(label),
        }
    }

    /// What a batch's toast says the edit did to `n` photos.
    fn said(self, n: usize) -> String {
        let photos = photos(n);
        match self {
            Edit::Stars(0) => format!("Removed the stars of {photos}"),
            Edit::Stars(1) => format!("Rated {photos} 1 star"),
            Edit::Stars(stars) => format!("Rated {photos} {stars} stars"),
            Edit::Flag(Flag::Pick) => format!("Picked {photos}"),
            Edit::Flag(Flag::Reject) => format!("Rejected {photos}"),
            Edit::Flag(Flag::None) => format!("Unflagged {photos}"),
            Edit::Label(label) => format!("Labelled {photos} {}", label.name()),
        }
    }
}

/// Whether a key pressed with `state` is pressed alone, as Ctrl, Alt and Super make a chord, which
/// is a command.
pub fn alone(state: gdk::ModifierType) -> bool {
    use gdk::ModifierType as M;
    !state.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK | M::HYPER_MASK)
}

/// Make the culling edit `key` names on `items`, and answer whether it named one. A batch says
/// what it did in a toast with Undo.
pub fn key(window: &Rc<Window>, items: &[Item], key: gdk::Key, state: gdk::ModifierType) -> bool {
    let Some(edit) = Edit::of(key, state) else {
        return false;
    };
    fade::hide(window);
    apply(window, items, edit, false);
    true
}

/// Make `edit` on `items`, and on the partners a closed stack's top among them stands for, as a
/// step of the window's history, and say what it did in a toast with Undo, for a batch of them by
/// how many there are, or with `counted` for any number by how many of them it changed, as a
/// rejection the duplicate and quality views ask for.
pub fn apply(window: &Rc<Window>, items: &[Item], edit: Edit, counted: bool) {
    let metas = changed(window, view(window), items, |meta| edit.apply(meta));
    let before = store(window, metas);
    let n = match counted {
        true => (before.iter())
            .filter(|(item, _)| items.contains(item))
            .count(),
        false if items.len() > 1 => items.len(),
        false => 0,
    };
    let Some(step) = record(window, before) else {
        return;
    };
    if n > 0 {
        window.toast_undo(&edit.said(n), step);
    }
}

/// `items` and the partners an edit of them made in the view `from` reaches ([`with_partners`]),
/// each with its meta as `change` leaves it.
pub fn changed(
    window: &Window,
    from: Front,
    items: &[Item],
    change: impl Fn(&mut Meta),
) -> Vec<(Item, Meta)> {
    let changed = with_partners(window, from, items).into_iter().map(|item| {
        let mut meta = item.meta();
        change(&mut meta);
        (item, meta)
    });
    changed.collect()
}

/// Whom an edit reaches besides its photos.
#[derive(Debug, PartialEq)]
enum Reach {
    /// The partners a closed stack's top among them hides in the grid.
    Stacks,
    /// The RAW+JPEG partners the duplicates or quality tab keeps of them.
    Tab(Front),
    /// No other photo.
    Alone,
}

/// Whom an edit made in the view `from` reaches, with Edit RAW+JPEG Partners Together `on`: in
/// the duplicates or quality tab, and in compare opened from one, the tab's partners or none,
/// whatever the grid holds, and elsewhere the grid's closed stacks.
fn reach(from: Front, on: bool) -> Reach {
    match from {
        Front::Groups | Front::Quality if on => Reach::Tab(from),
        Front::Groups | Front::Quality => Reach::Alone,
        _ => Reach::Stacks,
    }
}

/// The view an edit made now is made in, the tab compare was opened from while it is in front.
pub fn view(window: &Window) -> Front {
    match window.front() {
        Front::Compare => (window.compare.borrow().as_ref()).map_or(Front::Grid, |c| c.from()),
        front => front,
    }
}

/// `items` with the partners an edit of them made in the view `from` reaches ([`reach`]).
fn with_partners(window: &Window, from: Front, items: &[Item]) -> Vec<Item> {
    let partners = match reach(from, window.shell.config.borrow().cull_partners) {
        Reach::Stacks => return window.with_partners(items),
        Reach::Alone => return items.to_vec(),
        Reach::Tab(Front::Groups) => (window.groups.borrow().as_ref()).map(|g| g.partners(items)),
        Reach::Tab(_) => (window.quality.borrow().as_ref()).map(|q| q.partners(items)),
    };
    let mut all = items.to_vec();
    let mut seen: HashSet<Item> = all.iter().cloned().collect();
    all.extend(
        partners
            .into_iter()
            .flatten()
            .filter(|p| seen.insert(p.clone())),
    );
    all
}

/// The partners among `photos` of each photo `listed` names that has any, by its path: the other
/// files of its folder that share its stem, as a stack pairs them, and that `listed` leaves out,
/// since a photo listed is culled on its own, as the best a group keeps.
pub fn partners(listed: &[String], photos: &[Photo]) -> HashMap<String, Vec<Photo>> {
    let stem = |rel: &str| Path::new(rel).with_extension("");
    let named: HashSet<&str> = listed.iter().map(String::as_str).collect();
    let wanted: HashSet<PathBuf> = listed.iter().map(|rel| stem(rel)).collect();
    let mut by_stem: HashMap<PathBuf, Vec<&Photo>> = HashMap::new();
    for photo in photos.iter().filter(|p| !named.contains(p.rel.as_str())) {
        let key = stem(&photo.rel);
        if wanted.contains(&key) {
            by_stem.entry(key).or_default().push(photo);
        }
    }
    (listed.iter())
        .filter_map(|rel| {
            let others: Vec<Photo> = (by_stem.get(&stem(rel))?.iter())
                .map(|p| (*p).clone())
                .collect();
            (!others.is_empty()).then(|| (rel.clone(), others))
        })
        .collect()
}

/// Write `metas` as [`store`] does, as a step of the window's history, and answer its id, `None`
/// where nothing changed.
pub fn write(window: &Rc<Window>, metas: Vec<(Item, Meta)>) -> Option<u64> {
    let before = store(window, metas);
    record(window, before)
}

/// Keep the write that left the photos of `before` as they are now as a step of the window's
/// history, whose undo writes the fields it changed back and whose redo writes them again, each
/// over what the photo holds by then ([`walked`]), neither a step of its own.
fn record(window: &Rc<Window>, before: Vec<(Item, Meta)>) -> Option<u64> {
    if before.is_empty() {
        return None;
    }
    let steps: Vec<(Item, Meta, Meta)> = (before.into_iter())
        .map(|(item, old)| {
            let now = item.meta();
            (item, old, now)
        })
        .collect();
    let back = steps.clone();
    Some(window.record(
        move |window| drop(store(window, walked(&back, true))),
        move |window| drop(store(window, walked(&steps, false))),
    ))
}

/// What each photo of `steps`, with what it held before and after its step, holds once the step
/// is walked back, or forward again where `back` is unset: the fields the step changed laid over
/// what it holds now, so a change made since to any other field, as another tool's, stays.
fn walked(steps: &[(Item, Meta, Meta)], back: bool) -> Vec<(Item, Meta)> {
    (steps.iter())
        .map(|(item, before, after)| {
            let (from, to) = if back {
                (after, before)
            } else {
                (before, after)
            };
            (
                item.clone(),
                violetear_core::sidecar::merged(&item.meta(), from, to),
            )
        })
        .collect()
}

/// Give each item its meta at once, and write what changed into their sidecars on the window's
/// writer, as no step of the window's history. Each write carries the fields it changes, which
/// land over what the sidecar says by then, so another tool's change to any other field stays and
/// shows on the photo once it lands. A write that fails puts the photo back as it was, unless it
/// changed again meanwhile, and says why. The answer is what each changed photo held before.
pub fn store(window: &Rc<Window>, metas: Vec<(Item, Meta)>) -> Vec<(Item, Meta)> {
    let Some(library) = window.library() else {
        return Vec::new();
    };
    let mut before = Vec::new();
    let mut jobs = Vec::new();
    for (item, meta) in metas {
        let old = item.meta();
        if old == meta {
            continue;
        }
        item.set_meta(meta.clone());
        item.writing();
        jobs.push((item.rel(), old.clone(), meta));
        before.push((item, old));
    }
    if jobs.is_empty() {
        return before;
    }
    let wrote: Vec<Meta> = jobs.iter().map(|(_, _, meta)| meta.clone()).collect();
    let (written, weak) = (before.clone(), Rc::downgrade(window));
    let busy = window.busy.start();
    // A rename on its way to the writer moves the photos before these writes reach them.
    let (followed, made) = window.renames.now();
    // Asked for before anything else runs, so a window that closes next waits for it.
    let landed = window.writes.run(move || {
        (jobs.into_iter())
            .map(|(rel, old, meta)| {
                let rel = crate::rename::renamed(&made, followed, &rel);
                (library.edit_meta(&rel, &old, &meta), rel)
            })
            .collect::<Vec<_>>()
    });
    glib::spawn_future_local(async move {
        let landed = landed.await.unwrap_or_default();
        drop(busy);
        let window = weak.upgrade();
        let ticket = (window.as_ref().and_then(|w| w.grid())).map_or(0, |g| g.ticket());
        for (item, _) in &written {
            item.landed(ticket);
        }
        let Some(window) = window else {
            return;
        };
        // A query asked before the write may land after it with the old values, so the views
        // ask once more.
        window.refresh_soon();
        let mut failed = Vec::new();
        for (((item, old), meta), (landed, rel)) in written.iter().zip(&wrote).zip(landed) {
            let now = match landed {
                Ok(now) => now,
                Err(e) => {
                    failed.push((rel, e));
                    old.clone()
                }
            };
            if item.meta() == *meta && now != *meta {
                item.set_meta(now);
            }
        }
        if let Some((rel, e)) = failed.first() {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            let more = match failed.len() {
                1 => String::new(),
                n => format!(" and {} more", n - 1),
            };
            window.toast(&format!("Cannot save the metadata of {name}{more}: {e}"));
        }
    });
    before
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdk::{Key, ModifierType as M};

    #[test]
    fn a_photos_partners_share_its_folder_and_its_stem() {
        let photo = |rel: &str| Photo {
            rel: rel.to_string(),
            kind: violetear_core::Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Default::default(),
        };
        let photos = ["a/IMG_1.JPG", "a/IMG_1.CR3", "a/IMG_10.JPG", "b/IMG_1.CR3"];
        let photos = photos.into_iter().chain(["a/IMG_2.JPG", "a/IMG_2.tif"]);
        let photos: Vec<Photo> = photos.map(photo).collect();
        let listed = ["a/IMG_1.JPG", "a/IMG_10.JPG", "a/IMG_2.JPG", "a/IMG_2.tif"];
        let found = partners(&listed.map(String::from), &photos);
        let rels = |rel: &str| found[rel].iter().map(|p| p.rel.clone()).collect::<Vec<_>>();
        assert_eq!(rels("a/IMG_1.JPG"), ["a/IMG_1.CR3"]);
        assert!(
            !found.contains_key("a/IMG_10.JPG"),
            "a stem that only begins alike"
        );
        assert!(
            !found.contains_key("a/IMG_2.JPG"),
            "a partner listed is culled alone"
        );
    }

    /// A rating's undo and redo write the rating alone, so a label another tool set since stays.
    #[test]
    fn a_step_walks_its_own_fields_alone() {
        let rated = |stars| Meta {
            rating: Some(stars),
            ..Meta::default()
        };
        let item = Item::new(Photo {
            rel: "a.jpg".to_string(),
            kind: violetear_core::Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Meta {
                label: Some(Label::Red),
                ..rated(3)
            },
        });
        let steps = [(item, rated(2), rated(3))];
        let labelled = |stars| Meta {
            label: Some(Label::Red),
            ..rated(stars)
        };
        assert_eq!(walked(&steps, true)[0].1, labelled(2));
        assert_eq!(walked(&steps, false)[0].1, labelled(3));
    }

    #[test]
    fn a_tabs_edit_reaches_its_partners_or_none_and_elsewhere_the_closed_stacks() {
        assert_eq!(reach(Front::Groups, true), Reach::Tab(Front::Groups));
        let off = reach(Front::Quality, false);
        assert_eq!(off, Reach::Alone, "switched off, whatever the grid holds");
        assert_eq!(reach(Front::Grid, false), Reach::Stacks);
        assert_eq!(reach(Front::Loupe, true), Reach::Stacks);
    }

    #[test]
    fn lightrooms_keys_cull_alone() {
        assert_eq!(Edit::of(Key::_3, M::empty()), Some(Edit::Stars(3)));
        assert_eq!(Edit::of(Key::KP_0, M::empty()), Some(Edit::Stars(0)));
        assert_eq!(
            Edit::of(Key::_8, M::empty()),
            Some(Edit::Label(Label::Green))
        );
        assert_eq!(
            Edit::of(Key::P, M::SHIFT_MASK),
            Some(Edit::Flag(Flag::Pick))
        );
        assert_eq!(Edit::of(Key::u, M::empty()), Some(Edit::Flag(Flag::None)));
        assert_eq!(
            Edit::of(Key::_1, M::CONTROL_MASK),
            None,
            "a chord is a command"
        );
        assert_eq!(Edit::of(Key::a, M::empty()), None);
    }
}
