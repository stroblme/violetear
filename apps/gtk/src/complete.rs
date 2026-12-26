//! The library's tags offered in a list under the Info pane's Tags entry while one is typed there,
//! going by what stands after the last comma.
//!
//! The list looks as the palette's does, but the pointer resting on a row picks none, since Enter
//! without a pick saves what is typed, and it never takes the keyboard from the entry.

use crate::info::tags_in;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// How many tags the list has at most.
const MOST: usize = 8;

pub struct Completion {
    entry: adw::EntryRow,
    popover: gtk::Popover,
    list: gtk::ListBox,
    /// The library's tags, the most used first, as they were when the entry got the keyboard.
    known: RefCell<Vec<String>>,
    window: RefCell<Weak<Window>>,
}

impl Completion {
    pub fn new(entry: &adw::EntryRow) -> Rc<Completion> {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .build();
        let popover = gtk::Popover::builder()
            .child(&list)
            .autohide(false)
            .can_focus(false)
            .has_arrow(false)
            .halign(gtk::Align::Start)
            .position(gtk::PositionType::Bottom)
            .build();
        popover.set_parent(entry);
        let parted = popover.clone();
        entry.connect_destroy(move |_| parted.unparent());
        let completion = Rc::new(Completion {
            entry: entry.clone(),
            popover,
            list,
            known: RefCell::default(),
            window: RefCell::default(),
        });
        completion.connect();
        completion
    }

    pub fn attach(&self, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(completion) = weak.upgrade() {
                completion.take(row);
            }
        });
        // Before the entry, which moves its caret by Down and Up and is left by Escape.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let open = weak.upgrade().filter(|c| c.popover.is_visible());
            match open.is_some_and(|completion| completion.key(key)) {
                true => glib::Propagation::Stop,
                false => glib::Propagation::Proceed,
            }
        });
        self.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_enter(move |_| {
            if let Some(completion) = weak.upgrade() {
                glib::spawn_future_local(completion.ask());
            }
        });
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(completion) = weak.upgrade() {
                completion.close();
            }
        });
        self.entry.add_controller(focus);
    }

    /// Ask the library for its tags, which a keystroke then goes through without asking again.
    async fn ask(self: Rc<Self>) {
        let library = self.window.borrow().upgrade().and_then(|w| w.library());
        let Some(library) = library else {
            return;
        };
        match off_thread("tags", move || library.tags()).await {
            Some(Ok(tags)) => drop(self.known.replace(tags)),
            Some(Err(e)) => tracing::warn!("Cannot list the library's tags: {e}"),
            None => {}
        }
    }

    /// List the tags for what is typed by now, or close the list where there are none.
    pub fn offer(&self) {
        self.list.remove_all();
        for tag in matching(&self.known.borrow(), &self.entry.text()) {
            let label = gtk::Label::builder()
                .label(tag)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build();
            self.list.append(&label);
        }
        if self.list.first_child().is_none() {
            return self.close();
        }
        self.popover.set_width_request(self.entry.width());
        self.popover.popup();
    }

    pub fn close(&self) {
        self.popover.popdown();
    }

    /// What `key` does with the list open, and whether that was all it is for.
    fn key(&self, key: gdk::Key) -> bool {
        use gdk::Key;
        let picked = self.list.selected_row();
        let at = picked.as_ref().map(|row| row.index());
        match key {
            Key::Down | Key::KP_Down => {
                if let Some(next) = self.list.row_at_index(at.map_or(0, |at| at + 1)) {
                    self.list.select_row(Some(&next));
                }
            }
            // From the first row back to what is typed.
            Key::Up | Key::KP_Up => {
                let above = at.and_then(|at| self.list.row_at_index(at - 1));
                self.list.select_row(above.as_ref());
            }
            Key::Return | Key::KP_Enter | Key::ISO_Enter => match picked {
                Some(row) => self.take(&row),
                None => {
                    self.close();
                    return false;
                }
            },
            Key::Escape => self.close(),
            _ => return false,
        }
        true
    }

    /// Put the tag of `row` in place of what is typed after the last comma, and go on after a comma
    /// of its own, which closes the list.
    fn take(&self, row: &gtk::ListBoxRow) {
        let Some(tag) = row.child().and_downcast::<gtk::Label>().map(|l| l.label()) else {
            return;
        };
        let text = self.entry.text();
        let start = text.rfind(',').map_or(0, |comma| comma + 1);
        let space = if start > 0 { " " } else { "" };
        let mut at = text[..start].chars().count() as i32;
        self.entry.delete_text(at, -1);
        self.entry.insert_text(&format!("{space}{tag}, "), &mut at);
        self.entry.set_position(-1);
    }

    /// The tags listed, none while the list is closed, for the tags drill.
    #[cfg(feature = "bench")]
    pub fn shown(&self) -> Vec<String> {
        let rows = (0..).map_while(|at| self.list.row_at_index(at));
        rows.filter(|_| self.popover.is_visible())
            .filter_map(|row| Some(row.child().and_downcast::<gtk::Label>()?.label().into()))
            .collect()
    }

    /// The middle of the first tag listed, in the window's coordinates, for the tags drill.
    #[cfg(feature = "bench")]
    pub fn first(&self) -> Option<(f64, f64)> {
        let row = self.list.row_at_index(0)?;
        let at = row.compute_bounds(&self.popover)?;
        let popup = self.popover.surface().and_downcast::<gdk::Popup>()?;
        let (x, y) = self.popover.surface_transform();
        Some((
            f64::from(popup.position_x()) + x + f64::from(at.x() + at.width() / 2.0),
            f64::from(popup.position_y()) + y + f64::from(at.y() + at.height() / 2.0),
        ))
    }
}

/// The first [`MOST`] of the tags `known` in which a word begins with what `text` holds after its
/// last comma, whatever the case, but for those `text` holds already. A nested tag's parts are
/// words of it too, and what is typed may span them, as `places/be` does.
fn matching<'a>(known: &'a [String], text: &str) -> Vec<&'a str> {
    let piece = text.rsplit(',').next().unwrap_or_default();
    let piece = piece.trim().to_lowercase();
    if piece.is_empty() {
        return Vec::new();
    }
    let has = tags_in(text);
    let begins = |tag: &str| {
        let tag = tag.to_lowercase();
        (tag.match_indices(&piece)).any(|(at, _)| !tag[..at].ends_with(char::is_alphanumeric))
    };
    (known.iter())
        .filter(|tag| !has.contains(tag) && begins(tag))
        .map(String::as_str)
        .take(MOST)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_matches_the_start_of_any_word_of_a_tag() {
        let known = ["places/beach", "Golden Gate", "Über/Bern", "sea", "gate"].map(String::from);
        let found = |text: &str| matching(&known, text);
        assert_eq!(found("be"), ["places/beach", "Über/Bern"]);
        assert_eq!(found("sea, places/BE"), ["places/beach"]);
        assert_eq!(found("ü"), ["Über/Bern"]);
        assert_eq!(found("gat"), ["Golden Gate", "gate"], "the most used first");
        assert_eq!(
            found("gate"),
            ["Golden Gate"],
            "but not what is there already"
        );
        assert_eq!(found("ach"), [""; 0]);
        for nothing in ["", "sea,", "sea, "] {
            assert_eq!(found(nothing), [""; 0]);
        }
        let many: Vec<String> = (0..20).map(|n| format!("tag {n}")).collect();
        assert_eq!(matching(&many, "t").len(), MOST);
    }
}
