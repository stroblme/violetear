//! A photo as the duplicate, similar and quality views show it: its thumbnail over its name, its
//! folder, a line of details, chips saying why it is listed and its stars, label and flag, dimmed while it
//! is rejected and outlined while it is the one the keys act on.
//!
//! A tile is bound to an item and unbound again as its list reuses it, following the item's
//! changes in between, and asks for the item's thumbnail from the view's [`Thumbs`]. Its
//! thumbnail's [`Square`] is a grid cell's too.

use crate::badges::Badges;
use crate::grid::thumbs::Thumbs;
use crate::item::Item;
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use violetear_core::Flag;

/// The thumbnail's square, in logical pixels, smaller than a grid cell's.
pub const THUMB: i32 = 144;

/// A photo's thumbnail in its square, tinted while it waits for one, or the broken-image sign
/// where it has none, as the grid's cells and the tiles show it.
pub struct Square {
    pub frame: gtk::Overlay,
    /// Over the frame, which measures none of its overlays, as a `GtkPicture` asks for its
    /// thumbnail's own size. Its margins leave it the photo as fitted, whose corners it rounds.
    picture: gtk::Picture,
    /// Over a photo that has no thumbnail.
    broken: gtk::Image,
}

impl Square {
    /// A square `edge` logical pixels across.
    pub fn new(edge: i32) -> Square {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            .overflow(gtk::Overflow::Hidden)
            .build();
        let broken = gtk::Image::builder()
            .icon_name("image-missing-symbolic")
            .pixel_size(48)
            .visible(false)
            .css_classes(["dimmed"])
            .build();
        let frame = gtk::Overlay::builder()
            .width_request(edge)
            .height_request(edge)
            .halign(gtk::Align::Center)
            .css_classes(["violetear-thumb"])
            .build();
        // The first two overlays, where the grid drill finds them (`Grid::cells`).
        frame.add_overlay(&picture);
        frame.add_overlay(&broken);
        Square {
            frame,
            picture,
            broken,
        }
    }

    /// Make the square `edge` logical pixels across, into which [`show`](Self::show) then fits its
    /// thumbnail.
    pub fn set_edge(&self, edge: i32) {
        self.frame.set_size_request(edge, edge);
    }

    /// How many logical pixels the square is across.
    pub fn edge(&self) -> i32 {
        self.frame.width_request()
    }

    /// Show `item`'s thumbnail, the tint while it is on its way, or the broken-image sign, and
    /// answer how far the photo lies in from the square's sides and from its top and bottom.
    pub fn show(&self, item: &Item) -> (i32, i32) {
        let texture = item.thumbnail();
        let (x, y) =
            (texture.as_ref()).map_or((0, 0), |t| letterbox(t.width(), t.height(), self.edge()));
        self.picture.set_paintable(texture.as_ref());
        self.picture.set_margin_start(x / 2);
        self.picture.set_margin_end(x - x / 2);
        self.picture.set_margin_top(y / 2);
        self.picture.set_margin_bottom(y - y / 2);
        self.broken.set_visible(item.missing());
        set_class(&self.frame, "violetear-loading", texture.is_none());
        (x / 2, y / 2)
    }
}

/// How much of a square `edge` across a photo of `width` by `height` pixels fitted into it leaves
/// beside it and above and below it, to the pixel, so a thumbnail of the square's size is drawn as
/// it is and not scaled by one.
fn letterbox(width: i32, height: i32, edge: i32) -> (i32, i32) {
    let band = |short: i32, long: i32| edge - edge * short / long.max(1);
    match width >= height {
        true => (0, band(height, width)),
        false => (band(width, height), 0),
    }
}

pub struct Tile {
    pub root: gtk::Box,
    square: Square,
    name: gtk::Label,
    folder: gtk::Label,
    details: gtk::Label,
    chips: gtk::Box,
    badges: Badges,
    /// The photo shown and the handlers that redraw the tile as it changes.
    followed: RefCell<Option<(Item, Vec<glib::SignalHandlerId>)>>,
}

impl Tile {
    pub fn new() -> Rc<Tile> {
        let square = Square::new(THUMB);
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .xalign(0.0)
                .max_width_chars(1)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .css_classes(classes)
                .build()
        };
        let (name, folder) = (label(&[]), label(&["caption", "dimmed"]));
        let details = label(&["caption", "dimmed"]);
        let chips = gtk::Box::builder().spacing(4).visible(false).build();
        let badges = Badges::new(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .width_request(THUMB + 12)
            .css_classes(["violetear-tile"])
            .build();
        root.append(&square.frame);
        root.append(&name);
        root.append(&folder);
        root.append(&details);
        root.append(&chips);
        root.append(&badges.strip);
        Rc::new(Tile {
            root,
            square,
            name,
            folder,
            details,
            chips,
            badges,
            followed: RefCell::default(),
        })
    }

    /// Show `item` over `details`, none where empty, and `chips` until [`unbind`](Self::unbind),
    /// its thumbnail asked of `thumbs`.
    pub fn bind(self: &Rc<Self>, item: &Item, details: &str, chips: &[&str], thumbs: &Rc<Thumbs>) {
        self.unbind(thumbs);
        self.details.set_label(details);
        self.details.set_visible(!details.is_empty());
        self.set_chips(chips);
        let weak = Rc::downgrade(self);
        let redraw = move |_: &Item| {
            if let Some(tile) = weak.upgrade() {
                tile.redraw();
            }
        };
        let weak = Rc::downgrade(self);
        let repaint = move |_: &Item| {
            if let Some(tile) = weak.upgrade() {
                tile.repaint();
            }
        };
        let handlers = vec![
            item.connect_revision_notify(redraw),
            item.connect_thumbnail_notify(repaint.clone()),
            item.connect_missing_notify(repaint),
        ];
        self.followed.replace(Some((item.clone(), handlers)));
        self.redraw();
        self.repaint();
        thumbs.bound(item, &self.root);
    }

    /// Stop showing the photo bound, letting go of its handlers and of its thumbnail's ask.
    pub fn unbind(&self, thumbs: &Thumbs) {
        if let Some((item, handlers)) = self.followed.take() {
            for handler in handlers {
                item.disconnect(handler);
            }
            thumbs.unbound(&item);
        }
    }

    pub fn item(&self) -> Option<Item> {
        self.followed
            .borrow()
            .as_ref()
            .map(|(item, _)| item.clone())
    }

    /// Show `chips`, each saying why the photo is listed, none where empty.
    pub fn set_chips(&self, chips: &[&str]) {
        while let Some(chip) = self.chips.first_child() {
            self.chips.remove(&chip);
        }
        for chip in chips {
            self.chips.append(
                &gtk::Label::builder()
                    .label(*chip)
                    .css_classes(["caption", "violetear-chip"])
                    .build(),
            );
        }
        self.chips.set_visible(!chips.is_empty());
    }

    /// Outline the tile as the one the keys act on, or not.
    pub fn set_active(&self, active: bool) {
        set_class(&self.root, "violetear-active", active);
    }

    /// The photo's name, folder, stars, label and flag, and the dimming of a reject.
    fn redraw(&self) {
        let Some(item) = self.item() else {
            return;
        };
        let photo = item.photo();
        let (folder, name) = photo
            .rel
            .rsplit_once('/')
            .unwrap_or(("Library", &photo.rel));
        self.name.set_label(name);
        self.folder.set_label(folder);
        self.root.set_tooltip_text(Some(&photo.rel));
        self.badges.show(&photo);
        let rejected = photo.meta.flag == Flag::Reject;
        set_class(&self.square.frame, "violetear-rejected", rejected);
    }

    /// The thumbnail, a placeholder while it is on its way, or the broken-image sign.
    fn repaint(&self) {
        if let Some(item) = self.item() {
            self.square.show(&item);
        }
    }
}

/// Give `widget` the CSS class `class` while `on`, and take it away otherwise.
pub fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    match on {
        true => widget.add_css_class(class),
        false => widget.remove_css_class(class),
    }
}

/// The square's CSS with its tint while it waits, the photo in it rounded as Adwaita rounds the
/// grid cell's card (`gridview > child`), the chips', in the warning colour, since each says why a
/// photo may be one to reject, and the gap round each tile of the quality view, as round a grid
/// cell, so selected neighbours stand apart.
pub fn css() -> &'static str {
    ".violetear-thumb, .violetear-thumb > picture { border-radius: 9px; } \
     .violetear-quality > child { margin: 3px; } \
     .violetear-loading { background-color: alpha(currentColor, 0.06); } \
     .violetear-chip { padding: 0 6px; border-radius: 99px; color: var(--warning-color); \
       background-color: alpha(var(--warning-color), 0.12); }"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_is_fitted_into_its_square() {
        let landscape = letterbox(300, 200, 168);
        assert_eq!(landscape, (0, 56), "bands above and below");
        assert_eq!(letterbox(200, 300, 168), (56, 0), "bands beside");
        assert_eq!(letterbox(64, 64, 168), (0, 0));
        assert_eq!(letterbox(128, 85, 128), (0, 43), "as many rows as it has");
    }
}
