//! What the grid's search bar offers of the search by content: a flat button under its entry that
//! turns the plain words typed into a `shows:`, while the library can be searched so.

use gtk::prelude::*;
use violetear_core::query::by_content;

/// The button, in a revealer that takes no room until there are words to offer.
pub struct Offer {
    pub root: gtk::Revealer,
    pub button: gtk::Button,
    label: gtk::Label,
}

impl Offer {
    pub fn new() -> Offer {
        let label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let button = gtk::Button::builder()
            .child(&label)
            .halign(gtk::Align::Start)
            .margin_top(6)
            .css_classes(["flat"])
            .build();
        // Its name is the label's, which says what is searched for and not how.
        let how = "Searches by what photos show, not by name or tag";
        button.update_property(&[gtk::accessible::Property::Description(how)]);
        let root = gtk::Revealer::builder().child(&button).build();
        Offer {
            root,
            button,
            label,
        }
    }

    /// Offer the plain words of the search `text`, or nothing for `None` or a search without any.
    pub fn set(&self, text: Option<&str>) {
        let words = text.and_then(by_content).map(|(words, _)| words);
        if let Some(words) = &words {
            self.label.set_label(&format!("Photos That Show “{words}”"));
        }
        self.root.set_reveal_child(words.is_some());
    }
}
