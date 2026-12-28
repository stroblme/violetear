//! A photo's stars, colour label and flag in one strip, which the grid's cells show under each
//! thumbnail, and compare and survey under each photo after its name, and the icon of its kind.

use gtk::prelude::*;
use violetear_core::{Flag, Kind, Label, Photo};

pub struct Badges {
    pub strip: gtk::Box,
    name: Option<gtk::Label>,
    stars: gtk::Label,
    dot: gtk::Box,
    flag: gtk::Image,
}

impl Badges {
    /// The strip, led by the photo's name with `named`, the name then taking the room the stars
    /// take otherwise.
    pub fn new(named: bool) -> Badges {
        let name = named.then(|| {
            gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build()
        });
        let stars = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(!named)
            .css_classes(["caption", "violetear-stars"])
            .build();
        let dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .visible(false)
            .css_classes(["violetear-dot"])
            .build();
        let flag = gtk::Image::builder().pixel_size(12).visible(false).build();
        let strip = gtk::Box::builder().spacing(6).height_request(18).build();
        if let Some(name) = &name {
            strip.append(name);
        }
        strip.append(&stars);
        strip.append(&dot);
        strip.append(&flag);
        Badges {
            strip,
            name,
            stars,
            dot,
            flag,
        }
    }

    /// Show `photo`'s name, stars, label and flag.
    pub fn show(&self, photo: &Photo) {
        if let Some(name) = &self.name {
            name.set_label(photo.rel.rsplit('/').next().unwrap_or(&photo.rel));
        }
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
    }
}

/// The icon of a photo of `kind`, which the Folders pane, the palette and the loupe's tab show.
pub fn kind_icon(kind: Option<Kind>) -> &'static str {
    match kind {
        Some(Kind::Raw) => "camera-photo-symbolic",
        Some(Kind::Video) => "video-x-generic-symbolic",
        _ => "image-x-generic-symbolic",
    }
}

/// The CSS class of each label's dot.
const LABEL_CLASSES: [&str; 5] = [
    "violetear-red",
    "violetear-yellow",
    "violetear-green",
    "violetear-blue",
    "violetear-purple",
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

/// The label dots in GNOME's palette.
pub fn css() -> &'static str {
    ".violetear-dot { min-width: 10px; min-height: 10px; border-radius: 5px; } \
     .violetear-red { background-color: var(--red-3); } \
     .violetear-yellow { background-color: var(--yellow-4); } \
     .violetear-green { background-color: var(--green-4); } \
     .violetear-blue { background-color: var(--blue-3); } \
     .violetear-purple { background-color: var(--purple-3); }"
}
