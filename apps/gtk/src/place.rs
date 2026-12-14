//! The Info pane's place buttons: Show on Map for the current photos that have a place, and
//! Clear Place for those whose sidecar holds one.
//!
//! A place in the photo's own EXIF cannot be cleared, since colibri never writes into a photo,
//! and it shows again once the sidecar's is gone.

use crate::item::Item;
use crate::toasts::Toast;
use crate::window::Window;
use colibri_core::Meta;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub struct Place {
    pub root: gtk::Box,
    show: gtk::Button,
    clear: gtk::Button,
    items: RefCell<Vec<Item>>,
    window: RefCell<Weak<Window>>,
}

impl Place {
    pub fn new() -> Rc<Place> {
        let show = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("mark-location-symbolic")
                    .label("_Show on Map")
                    .use_underline(true)
                    .build(),
            )
            .build();
        let clear = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("edit-clear-symbolic")
                    .label("C_lear Place")
                    .use_underline(true)
                    .build(),
            )
            .build();
        let root = gtk::Box::builder()
            .spacing(6)
            .margin_top(12)
            .homogeneous(true)
            .visible(false)
            .build();
        root.append(&show);
        root.append(&clear);
        let place = Rc::new(Place {
            root,
            show,
            clear,
            items: RefCell::default(),
            window: RefCell::default(),
        });
        let weak = Rc::downgrade(&place);
        place.show.connect_clicked(move |_| {
            if let Some(place) = weak.upgrade() {
                place.show_on_map();
            }
        });
        let weak = Rc::downgrade(&place);
        place.clear.connect_clicked(move |_| {
            if let Some(place) = weak.upgrade() {
                place.clear();
            }
        });
        place
    }

    pub fn attach(&self, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
    }

    /// Offer the buttons for `items`: Show on Map where one has a place, and Clear Place where a
    /// sidecar holds one.
    pub fn set(&self, items: &[Item]) {
        let located = items.iter().any(|i| i.photo().exif.gps.is_some());
        let cleared = items.iter().any(|i| i.photo().meta.gps.is_some());
        self.root.set_visible(located);
        self.clear.set_sensitive(cleared);
        self.clear.set_tooltip_text(match cleared {
            true => None,
            false => Some("The place is in the photo itself, which colibri does not change"),
        });
        self.items.replace(items.to_vec());
    }

    /// Show the first photo with a place close up in the Map tab.
    fn show_on_map(&self) {
        let place = (self.items.borrow().iter()).find_map(|i| i.photo().exif.gps);
        if let (Some(window), Some((lat, lon))) = (self.window.borrow().upgrade(), place) {
            crate::map::show_place(&window, lat, lon);
        }
    }

    /// Take the sidecar's place off each photo, with Undo in the toast that says so.
    fn clear(&self) {
        let Some(window) = self.window.borrow().upgrade() else {
            return;
        };
        let metas: Vec<(Item, Meta)> = (self.items.borrow().iter())
            .filter(|item| item.photo().meta.gps.is_some())
            .map(|item| {
                (
                    item.clone(),
                    Meta {
                        gps: None,
                        ..item.meta()
                    },
                )
            })
            .collect();
        let said = match metas.as_slice() {
            [(item, _)] => format!("Cleared the place of {}", name(&item.rel())),
            metas => format!("Cleared the places of {} photos", metas.len()),
        };
        let before = crate::cull::write(&window, metas);
        if before.is_empty() {
            return;
        }
        let weak = Rc::downgrade(&window);
        let toast = Toast::new(&said).button("_Undo", move || {
            if let Some(window) = weak.upgrade() {
                crate::cull::write(&window, before.clone());
            }
        });
        window.toasts.add(toast);
    }
}

fn name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}
