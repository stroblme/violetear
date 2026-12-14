//! Culling from the keyboard, with Lightroom's keys: `0`–`5` set the stars, `P` picks, `X`
//! rejects, `U` lifts either, and `6`–`9` give the red, yellow, green and blue labels.
//!
//! Every edit shows at once on the photos' items and is written by [`write`] on the window's one
//! writer thread, in order, so a slow disk never holds up typing and two quick edits of one photo
//! land as they were made.

use crate::fade;
use crate::item::Item;
use crate::toasts::Toast;
use crate::window::Window;
use colibri_core::{Flag, Label, Meta};
use gtk::{gdk, glib};
use std::rc::Rc;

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

    /// Make the edit on `meta`. Stars lift a reject and a reject takes the stars, since a
    /// sidecar keeps both in `xmp:Rating` as darktable writes it.
    pub fn apply(self, meta: &mut Meta) {
        match self {
            Edit::Stars(n) => {
                meta.rating = (n > 0).then_some(n);
                if meta.flag == Flag::Reject {
                    meta.flag = Flag::None;
                }
            }
            Edit::Flag(flag) => {
                meta.flag = flag;
                if flag == Flag::Reject {
                    meta.rating = None;
                }
            }
            Edit::Label(label) => meta.label = Some(label),
        }
    }

    /// What a batch's toast says the edit did to `n` photos.
    fn said(self, n: usize) -> String {
        let photos = match n {
            1 => "1 photo".to_string(),
            n => format!("{n} photos"),
        };
        match self {
            Edit::Stars(0) => format!("Removed the stars of {photos}"),
            Edit::Stars(1) => format!("Rated {photos} 1 star"),
            Edit::Stars(stars) => format!("Rated {photos} {stars} stars"),
            Edit::Flag(Flag::Pick) => format!("Picked {photos}"),
            Edit::Flag(Flag::Reject) => format!("Rejected {photos}"),
            Edit::Flag(Flag::None) => format!("Unflagged {photos}"),
            Edit::Label(label) => format!("Labelled {photos} {}", label_name(label)),
        }
    }
}

/// Whether a key pressed with `state` is pressed alone, as Ctrl, Alt and Super make a chord, which
/// is a command.
pub fn alone(state: gdk::ModifierType) -> bool {
    use gdk::ModifierType as M;
    !state.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK | M::HYPER_MASK)
}

/// A label's name as the toasts and the Info pane say it.
pub fn label_name(label: Label) -> &'static str {
    match label {
        Label::Red => "red",
        Label::Yellow => "yellow",
        Label::Green => "green",
        Label::Blue => "blue",
        Label::Purple => "purple",
    }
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
    let metas = window.with_partners(items).into_iter().map(|item| {
        let mut meta = item.meta();
        edit.apply(&mut meta);
        (item, meta)
    });
    let before = store(window, metas.collect());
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
        let weak = Rc::downgrade(window);
        let toast = Toast::new(&edit.said(n)).button("_Undo", move || {
            if let Some(window) = weak.upgrade() {
                window.undo_step(step);
            }
        });
        window.toasts.add(toast);
    }
}

/// Write `metas` as [`store`] does, as a step of the window's history, and answer its id, `None`
/// where nothing changed.
pub fn write(window: &Rc<Window>, metas: Vec<(Item, Meta)>) -> Option<u64> {
    let before = store(window, metas);
    record(window, before)
}

/// Keep the write that left the photos of `before` as they are now as a step of the window's
/// history, whose undo writes `before` back and whose redo writes them as they are now, neither
/// a step of its own.
fn record(window: &Rc<Window>, before: Vec<(Item, Meta)>) -> Option<u64> {
    if before.is_empty() {
        return None;
    }
    let after: Vec<(Item, Meta)> = (before.iter())
        .map(|(item, _)| (item.clone(), item.meta()))
        .collect();
    Some(window.record(
        move |window| drop(store(window, before.clone())),
        move |window| drop(store(window, after.clone())),
    ))
}

/// Give each item its meta at once, and write those that changed into their sidecars on the
/// window's writer, as no step of the window's history. A write that fails puts the photo back as
/// it was, unless it changed again meanwhile, and says why. The answer is what each changed photo
/// held before.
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
        jobs.push((item.rel(), meta.clone()));
        before.push((item, old));
    }
    if jobs.is_empty() {
        return before;
    }
    let (writes, written, weak) = (window.writes.clone(), before.clone(), Rc::downgrade(window));
    glib::spawn_future_local(async move {
        let failed = writes
            .run(move || {
                (jobs.into_iter())
                    .filter_map(|(rel, meta)| match library.set_meta(&rel, &meta) {
                        Ok(()) => None,
                        Err(e) => Some((rel, meta, e)),
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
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
        for (rel, meta, _) in &failed {
            let back = written.iter().find(|(item, _)| item.rel() == *rel);
            if let Some((item, old)) = back.filter(|(item, _)| item.meta() == *meta) {
                item.set_meta(old.clone());
            }
        }
        if let Some((rel, _, e)) = failed.first() {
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

    #[test]
    fn stars_lift_a_reject_and_a_reject_takes_the_stars() {
        let mut meta = Meta {
            rating: Some(4),
            ..Meta::default()
        };
        Edit::Flag(Flag::Reject).apply(&mut meta);
        assert_eq!((meta.rating, meta.flag), (None, Flag::Reject));
        Edit::Stars(2).apply(&mut meta);
        assert_eq!((meta.rating, meta.flag), (Some(2), Flag::None));
        Edit::Flag(Flag::Pick).apply(&mut meta);
        assert_eq!((meta.rating, meta.flag), (Some(2), Flag::Pick));
    }
}
