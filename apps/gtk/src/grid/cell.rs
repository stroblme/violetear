//! A cell of the grid: the thumbnail, a RAW or video badge over its corner, and a strip under it
//! with the stars, the colour label's dot and the flag. A rejected photo is dimmed.
//!
//! The strip sits under the thumbnail rather than over it, so it reads in the theme's own colours
//! on any photo, light or dark. Only the badge lies over the photo, on Adwaita's `.osd` pill.

use super::thumbs::Thumbs;
use crate::item::Item;
use colibri_core::{Flag, Kind, Label};
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// The thumbnail's square, in logical pixels.
pub const THUMB: i32 = 168;

/// The cells' factory. Each cell follows the photo it shows through its list item's `item`, so
/// the handlers it puts on one photo come off before it shows the next.
pub fn factory(thumbs: &Rc<Thumbs>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let thumbs = thumbs.clone();
    factory.connect_setup(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = Rc::new(Cell::new());
        list_item.set_child(Some(&cell.root));
        let shown: RefCell<Option<(Item, Vec<glib::SignalHandlerId>)>> = RefCell::default();
        let thumbs = thumbs.clone();
        list_item.connect_item_notify(move |list_item| {
            if let Some((old, handlers)) = shown.take() {
                for handler in handlers {
                    old.disconnect(handler);
                }
                thumbs.unbound(&old);
            }
            let Some(item) = list_item.item().and_downcast::<Item>() else {
                return;
            };
            cell.show(&item);
            cell.show_thumbnail(&item);
            let weak = Rc::downgrade(&cell);
            let redraw = move |item: &Item| {
                if let Some(cell) = weak.upgrade() {
                    cell.show(item);
                }
            };
            let weak = Rc::downgrade(&cell);
            let repaint = move |item: &Item| {
                if let Some(cell) = weak.upgrade() {
                    cell.show_thumbnail(item);
                }
            };
            let handlers = vec![
                item.connect_revision_notify(redraw),
                item.connect_thumbnail_notify(repaint.clone()),
                item.connect_missing_notify(repaint),
            ];
            thumbs.bound(&item);
            shown.replace(Some((item, handlers)));
        });
    });
    factory
}

struct Cell {
    root: gtk::Box,
    /// The thumbnail's square, tinted while it waits for one.
    frame: gtk::Overlay,
    /// A `GtkImage` draws its paintable fitted into its pixel size, whatever the thumbnail's own
    /// size, where a `GtkPicture` would ask for that.
    picture: gtk::Image,
    /// Over a photo that has no thumbnail.
    broken: gtk::Image,
    badge: gtk::Label,
    stars: gtk::Label,
    dot: gtk::Box,
    flag: gtk::Image,
}

impl Cell {
    fn new() -> Cell {
        let picture = gtk::Image::builder().pixel_size(THUMB).build();
        let broken = gtk::Image::builder()
            .icon_name("image-missing-symbolic")
            .pixel_size(48)
            .visible(false)
            .css_classes(["dimmed"])
            .build();
        let badge = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(6)
            .margin_top(6)
            .visible(false)
            .css_classes(["osd", "colibri-badge", "caption-heading"])
            .build();
        let frame = gtk::Overlay::builder()
            .child(&picture)
            .width_request(THUMB)
            .height_request(THUMB)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["colibri-thumb"])
            .build();
        frame.add_overlay(&broken);
        frame.add_overlay(&badge);

        let stars = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["caption", "colibri-stars"])
            .build();
        let dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .css_classes(["colibri-dot"])
            .build();
        let flag = gtk::Image::builder().pixel_size(12).visible(false).build();
        let strip = gtk::Box::builder().spacing(6).height_request(18).build();
        strip.append(&stars);
        strip.append(&dot);
        strip.append(&flag);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_start(4)
            .margin_end(4)
            .margin_top(4)
            .margin_bottom(2)
            .halign(gtk::Align::Center)
            .build();
        root.append(&frame);
        root.append(&strip);
        Cell {
            root,
            frame,
            picture,
            broken,
            badge,
            stars,
            dot,
            flag,
        }
    }

    /// The photo's metadata: stars, label, flag, badge and the dimming of a reject.
    fn show(&self, item: &Item) {
        let photo = item.photo();
        let meta = &photo.meta;
        self.stars
            .set_label(&"★".repeat(usize::from(meta.rating.unwrap_or(0))));
        for class in LABEL_CLASSES {
            self.dot.remove_css_class(class);
        }
        self.dot.set_visible(meta.label.is_some());
        if let Some(label) = meta.label {
            self.dot.add_css_class(label_class(label));
        }
        let (icon, tip) = match meta.flag {
            Flag::Pick => (Some("object-select-symbolic"), "Picked"),
            Flag::Reject => (Some("window-close-symbolic"), "Rejected"),
            Flag::None => (None, ""),
        };
        self.flag.set_icon_name(icon);
        self.flag.set_tooltip_text(Some(tip));
        self.flag.set_visible(icon.is_some());
        let badge = match photo.kind {
            Kind::Raw => Some("RAW"),
            Kind::Video => Some("Video"),
            Kind::Image => None,
        };
        self.badge.set_label(badge.unwrap_or_default());
        self.badge.set_visible(badge.is_some());
        match meta.flag == Flag::Reject {
            true => self.root.add_css_class("colibri-rejected"),
            false => self.root.remove_css_class("colibri-rejected"),
        }
        let name = photo.rel.rsplit('/').next().unwrap_or(&photo.rel);
        self.root.set_tooltip_text(Some(name));
    }

    /// The thumbnail, a placeholder while it is on its way, or the broken-image sign.
    fn show_thumbnail(&self, item: &Item) {
        let texture = item.thumbnail();
        self.picture.set_paintable(texture.as_ref());
        self.broken.set_visible(item.missing());
        match texture.is_some() {
            true => self.frame.remove_css_class("colibri-loading"),
            false => self.frame.add_css_class("colibri-loading"),
        }
    }
}

/// The CSS class of each label's dot.
const LABEL_CLASSES: [&str; 5] = [
    "colibri-red",
    "colibri-yellow",
    "colibri-green",
    "colibri-blue",
    "colibri-purple",
];

pub fn label_class(label: Label) -> &'static str {
    LABEL_CLASSES[match label {
        Label::Red => 0,
        Label::Yellow => 1,
        Label::Green => 2,
        Label::Blue => 3,
        Label::Purple => 4,
    }]
}

/// The cells' CSS: the placeholder's tint, the label dots in GNOME's palette, the badge and the
/// dimmed reject.
pub fn css() -> &'static str {
    ".colibri-thumb { border-radius: 6px; } \
     .colibri-loading { background-color: alpha(currentColor, 0.06); } \
     .colibri-badge { padding: 0 6px; border-radius: 9px; } \
     .colibri-rejected { opacity: 0.4; } \
     .colibri-dot { min-width: 10px; min-height: 10px; border-radius: 5px; } \
     .colibri-red { background-color: var(--red-3); } \
     .colibri-yellow { background-color: var(--yellow-4); } \
     .colibri-green { background-color: var(--green-4); } \
     .colibri-blue { background-color: var(--blue-3); } \
     .colibri-purple { background-color: var(--purple-3); }"
}

/// What a cell's thumbnail is read at: its square at the display's scale.
pub fn edge(scale: i32) -> u32 {
    (THUMB * scale.max(1)) as u32
}
