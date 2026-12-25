//! The Info pane's suggested tags, the user's own and words in the desktop's language for what the
//! photo shows (`Library::suggested_tags`), each on a button that adds it. Nothing is written before
//! one is pressed.
//!
//! The tags of a photo go as another one is shown, while the room they took stays until its own are
//! known, so the details under them keep still while the photos are stepped through and move once
//! at most after that.

use crate::content::{State, state};
use crate::item::Item;
use crate::window::Window;
use crate::work::{Later, off_thread};
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How long a photo is shown before its tags are asked for, longer than a held arrow key shows one.
const SETTLE: Duration = Duration::from_millis(150);

pub struct Suggested {
    /// The caption over the tags, shown while there are any.
    pub root: gtk::Box,
    tags: adw::WrapBox,
    buttons: RefCell<Vec<(String, gtk::Button)>>,
    /// The Tags entry, which gets the keyboard back from the last button.
    entry: adw::EntryRow,
    /// The photo they are for and the tags it has, `None` unless one alone is shown.
    of: RefCell<Option<(Item, Vec<String>)>>,
    /// Counts the times they were asked for, so the newest answer alone is taken in.
    asked: Cell<u64>,
    #[cfg(feature = "bench")]
    answered: Cell<u64>,
    soon: Later,
    window: RefCell<Weak<Window>>,
}

impl Suggested {
    pub fn new(entry: &adw::EntryRow) -> Rc<Suggested> {
        let caption = gtk::Label::builder()
            .label("Suggested")
            .xalign(0.0)
            .css_classes(["caption", "dimmed"])
            .build();
        // Narrow padding, as the sidebar's other rows of buttons have it.
        let tags = adw::WrapBox::builder()
            .css_classes(["colibri-compact"])
            .child_spacing(6)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .build();
        root.append(&caption);
        root.append(&tags);
        Rc::new(Suggested {
            root,
            tags,
            buttons: RefCell::default(),
            entry: entry.clone(),
            of: RefCell::default(),
            asked: Cell::new(0),
            #[cfg(feature = "bench")]
            answered: Cell::new(0),
            soon: Later::default(),
            window: RefCell::default(),
        })
    }

    pub fn attach(&self, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
    }

    /// Suggest tags for `item`, or none without one, asking again only for another photo or once
    /// its tags are others.
    pub fn set(self: &Rc<Self>, item: Option<&Item>) {
        let now = item.map(|item| (item.clone(), item.meta().tags));
        if *self.of.borrow() == now {
            return;
        }
        let was = self.of.replace(now.clone());
        // Another photo's go at once, and of this one's those it has got.
        let mut stay = self.shown();
        stay.retain(|tag| match (&was, &now) {
            (Some((was, _)), Some((now, has))) => was == now && !has.contains(tag),
            _ => false,
        });
        let room = (self.root.is_visible()).then(|| self.tags.height());
        self.show(&stay);
        if let Some(room) = room {
            self.tags.set_height_request(room);
            self.root.set_visible(true);
        }
        self.ask();
    }

    /// Ask for the photo's tags once it has been shown for [`SETTLE`], or show none where there are
    /// none to ask for, dropping any answer on its way. It waits for the pane to come to the front,
    /// as the index is held for up to 170 ms in a large library.
    pub fn ask(self: &Rc<Self>) {
        let nth = self.asked.get() + 1;
        self.asked.set(nth);
        self.soon.cancel();
        let on = (self.window.borrow().upgrade()).is_some_and(|w| state(&w) == State::On);
        let item = self.of.borrow().as_ref().map(|(item, _)| item.clone());
        let Some(item) = item.filter(|_| on) else {
            return self.take(&[]);
        };
        if !self.root.parent().is_some_and(|pane| pane.is_mapped()) {
            return;
        }
        let weak = Rc::downgrade(self);
        self.soon.after(SETTLE, move || {
            if let Some(suggested) = weak.upgrade() {
                glib::spawn_future_local(suggested.answer(item, nth));
            }
        });
    }

    async fn answer(self: Rc<Self>, item: Item, nth: u64) {
        let window = self.window.borrow().upgrade();
        let Some((library, writes)) = window.and_then(|w| Some((w.library()?, w.writes.clone())))
        else {
            return;
        };
        // The index has the tags the photo shows once their write is done.
        writes.run(|| ()).await;
        if self.asked.get() != nth {
            return;
        }
        let (rel, language) = (item.rel(), language(&glib::language_names()));
        let answer = off_thread("tags", move || {
            library.local().map(|l| l.suggested_tags(&rel, &language))
        });
        let tags = match answer.await.flatten() {
            Some(Ok(tags)) => tags,
            Some(Err(e)) => {
                tracing::warn!("Cannot suggest tags for {}: {e}", item.rel());
                Vec::new()
            }
            None => Vec::new(),
        };
        if self.asked.get() == nth {
            self.take(&tags);
        }
    }

    /// Show the answer `tags`, with no more room than they need.
    fn take(&self, tags: &[String]) {
        #[cfg(feature = "bench")]
        self.answered.set(self.asked.get());
        self.tags.set_height_request(-1);
        self.show(tags);
    }

    /// Put `tags` on the buttons. A tag there already keeps its button, which may be pressed just
    /// now, and the keyboard moves off one that goes to the next that stays, or else to the entry.
    fn show(&self, tags: &[String]) {
        let old = self.buttons.take();
        let mut from = old.iter().skip_while(|(_, button)| !button.is_focus());
        if from.clone().next().is_some() {
            if let Some((_, button)) = from.find(|(tag, _)| tags.contains(tag)) {
                button.grab_focus();
            } else {
                self.entry.grab_focus();
                // The text is selected whole as the entry gets the keyboard, and typing would
                // replace it.
                self.entry.set_position(-1);
            }
        }
        let mut new: Vec<(String, gtk::Button)> = Vec::new();
        for tag in tags {
            let last = new.last().map(|(_, button)| button.clone());
            let button = match old.iter().find(|(there, _)| there == tag) {
                Some((_, button)) => {
                    self.tags.reorder_child_after(button, last.as_ref());
                    button.clone()
                }
                None => {
                    let button = self.button(tag);
                    self.tags.insert_child_after(&button, last.as_ref());
                    button
                }
            };
            new.push((tag.clone(), button));
        }
        for (_, button) in old.iter().filter(|(tag, _)| !tags.contains(tag)) {
            self.tags.remove(button);
        }
        self.buttons.replace(new);
        self.root.set_visible(!tags.is_empty());
    }

    /// A button that adds `tag` and leaves the keyboard where it is, as a rename's tokens do.
    fn button(&self, tag: &str) -> gtk::Button {
        // No `AdwButtonContent`, which cuts a nested tag at its end, the part that names it.
        let content = gtk::Box::builder().spacing(6).build();
        content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        let label = gtk::Label::builder()
            .label(tag)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        content.append(&label);
        let said = format!("Add Tag “{tag}”");
        let button = gtk::Button::builder()
            .child(&content)
            .focus_on_click(false)
            .tooltip_text(&said)
            .css_classes(["flat", "caption"])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&said)]);
        let (window, tag) = (self.window.borrow().clone(), tag.to_string());
        button.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.info.add_tag(&tag);
            }
        });
        button
    }

    /// The tags suggested.
    pub fn shown(&self) -> Vec<String> {
        let buttons = self.buttons.borrow();
        buttons.iter().map(|(tag, _)| tag.clone()).collect()
    }

    /// The tags suggested once the newest answer is in.
    #[cfg(feature = "bench")]
    pub fn settled(&self) -> Option<Vec<String>> {
        (self.answered.get() == self.asked.get()).then(|| self.shown())
    }
}

/// The language of the words, the first of `names` that is one and no "C", or else English.
fn language(names: &[glib::GString]) -> String {
    let mut codes = names.iter().filter_map(|name| name.get(..2));
    let code = codes.find(|code| code.bytes().all(|b| b.is_ascii_lowercase()));
    code.unwrap_or("en").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_are_in_the_first_language_that_is_one() {
        let of = |names: &[&str]| language(&names.iter().map(|&n| n.into()).collect::<Vec<_>>());
        assert_eq!(of(&["de_AT.UTF-8", "de_AT", "de", "en", "C"]), "de");
        assert_eq!(of(&["C.UTF-8", "C"]), "en");
        assert_eq!(of(&["C", "POSIX"]), "en");
        assert_eq!(of(&["C", "fr"]), "fr");
    }
}
