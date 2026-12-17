//! The rows of the duplicates and similar photos tab, and what goes into them: a group's heading
//! and button over its tiles, the photos of each group, what a tile says under a photo's name and
//! which photos Reject All but the Best rejects.

use super::Groups;
use crate::item::Item;
use crate::tile::Tile;
use colibri_core::Photo;
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::{Rc, Weak};

/// A row of the list: the group's heading, its Reject All but the Best button, its tiles and its
/// Show More button under them.
pub(super) struct Row {
    pub root: gtk::Box,
    pub title: gtk::Label,
    pub subtitle: gtk::Label,
    pub tiles: gtk::FlowBox,
    pub more: gtk::Button,
    pub shown: RefCell<Vec<Rc<Tile>>>,
    /// The group bound, which the button rejects in and a click on a tile picks in.
    pub group: Rc<Cell<Option<usize>>>,
}

/// A row's widgets, its buttons rejecting in or showing more of the group the row is bound to
/// through `groups`.
pub(super) fn row(groups: &Weak<Groups>) -> Row {
    let title = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let subtitle = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["dimmed"])
        .build();
    let reject = gtk::Button::builder()
        .label("Reject All but the Best")
        .tooltip_text("Keep the Highest Rated Photo and Reject the Rest (B)")
        .build();
    let header = gtk::Box::builder().spacing(12).build();
    header.append(&title);
    header.append(&subtitle);
    header.append(&reject);
    let tiles = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .max_children_per_line(64)
        .column_spacing(6)
        .row_spacing(6)
        .build();
    // Never taking the keyboard, which stays with the photos.
    let more = gtk::Button::builder()
        .halign(gtk::Align::Start)
        .focus_on_click(false)
        .build();
    let root = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(6)
        .build();
    root.append(&header);
    root.append(&tiles);
    root.append(&more);
    let row = Row {
        root,
        title,
        subtitle,
        tiles,
        more,
        shown: RefCell::default(),
        group: Rc::default(),
    };
    let (weak, group) = (groups.clone(), row.group.clone());
    reject.connect_clicked(move |_| {
        if let (Some(groups), Some(at)) = (weak.upgrade(), group.get()) {
            groups.keep_best(at);
        }
    });
    let (weak, group) = (groups.clone(), row.group.clone());
    row.more.connect_clicked(move |_| {
        if let (Some(groups), Some(at)) = (weak.upgrade(), group.get()) {
            groups.show_more(at);
        }
    });
    row
}

/// A find's groups, each photo as its path and, for similar ones, how many bits it lies from its
/// group's first.
pub(super) type Found = Vec<Vec<(String, Option<u32>)>>;

/// `groups` of paths with the photos `photos` holds under them, a path the index no longer holds
/// left out, and a group left with one photo with it.
pub(super) fn with_photos(groups: &Found, photos: Vec<Photo>) -> Vec<Vec<(Photo, Option<u32>)>> {
    let mut photos: HashMap<String, Photo> =
        photos.into_iter().map(|p| (p.rel.clone(), p)).collect();
    (groups.iter())
        .map(|group| {
            (group.iter())
                .filter_map(|(rel, distance)| Some((photos.remove(rel)?, *distance)))
                .collect::<Vec<_>>()
        })
        .filter(|group| group.len() > 1)
        .collect()
}

/// What a find reads its groups from, as one number: each photo's path, size and mtime, which a
/// sidecar's change leaves as they were, and `salt`.
pub(super) fn fingerprint(photos: &[Photo], salt: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    for photo in photos {
        (&photo.rel, photo.size, photo.mtime_ns).hash(&mut hasher);
    }
    hasher.finish()
}

/// What a tile says under a photo's folder: its size, in the decimal units GNOME uses, and how far
/// it lies from its group's first.
pub(super) fn details(photo: &Photo, distance: Option<u32>) -> String {
    let size = glib::format_size(photo.size).to_string();
    match distance {
        Some(0) | None => size,
        Some(1) => format!("{size} · 1 bit"),
        Some(bits) => format!("{size} · {bits} bits"),
    }
}

/// Every item of a group but the one to keep, its highest rated, a rejected photo counting as
/// unrated, then the largest file of those, then the oldest and then the first.
pub(super) fn all_but_best(items: &[Item]) -> Vec<Item> {
    let best = (items.iter().enumerate())
        .rev()
        .max_by_key(|(_, item)| {
            let p = item.photo();
            (p.meta.rating.unwrap_or(0), p.size, Reverse(p.mtime_ns))
        })
        .map(|(at, _)| at);
    (items.iter().enumerate())
        .filter(|(at, _)| Some(*at) != best)
        .map(|(_, item)| item.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use colibri_core::{Kind, Meta};

    fn item(rel: &str, rating: Option<u8>) -> Item {
        sized(rel, rating, 1, 1)
    }

    fn sized(rel: &str, rating: Option<u8>, size: u64, mtime_ns: i64) -> Item {
        Item::new(Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size,
            mtime_ns,
            exif: Default::default(),
            meta: Meta {
                rating,
                ..Meta::default()
            },
        })
    }

    #[test]
    fn the_details_leave_the_folder_to_its_own_line() {
        let photo = sized("Trips/Alps/IMG_1.JPG", None, 2_300_000, 1)
            .photo()
            .clone();
        let size = glib::format_size(photo.size).to_string();
        assert_eq!(details(&photo, Some(3)), format!("{size} · 3 bits"));
        assert_eq!(details(&photo, None), size);
    }

    #[test]
    fn a_find_reads_the_same_until_a_file_changes_not_a_sidecar() {
        let photos = |rating, size| [sized("a.jpg", rating, size, 1).photo().clone()];
        let read = fingerprint(&photos(None, 1), ());
        assert_eq!(fingerprint(&photos(Some(3), 1), ()), read, "a cull");
        assert_ne!(fingerprint(&photos(None, 2), ()), read, "the file changed");
        assert_ne!(fingerprint(&photos(None, 1), 10), read, "another distance");
    }

    #[test]
    fn the_best_is_the_highest_rated_then_the_largest_then_the_oldest() {
        let rels = |items: Vec<Item>| items.iter().map(Item::rel).collect::<Vec<_>>();
        let rated = [item("a", Some(2)), item("b", Some(4)), item("c", Some(4))];
        assert_eq!(rels(all_but_best(&rated)), ["a", "c"]);
        let unrated = [item("a", None), item("b", None)];
        assert_eq!(rels(all_but_best(&unrated)), ["b"]);
        let copies = [
            sized("unrated", None, 2000, 1),
            sized("smaller", Some(1), 500, 1),
            sized("original", Some(1), 1000, 2),
            sized("newer", Some(1), 1000, 3),
        ];
        assert_eq!(rels(all_but_best(&copies)), ["unrated", "smaller", "newer"]);
    }
}
