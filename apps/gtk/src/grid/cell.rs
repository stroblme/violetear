//! A cell of the grid: the thumbnail, a RAW or video badge over its corner and an edited one over
//! the other, and a strip under it with the stars, the colour label's dot and the flag. A
//! rejected photo is dimmed.
//!
//! The strip sits under the thumbnail rather than over it, so it reads in the theme's own colours
//! on any photo, light or dark. Only the badges lie over the photo, on Adwaita's `.osd` pill. A
//! stack's top carries its count in a button that opens and closes it, and the cells of an open
//! stack are tinted.

use super::frames::Frames;
use super::thumbs::Thumbs;
use crate::badges::Badges;
use crate::item::Item;
use crate::tile::{Square, set_class};
use colibri_core::{Flag, Kind};
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// The thumbnail's square at the grid's default size, in logical pixels.
pub const THUMB: i32 = 168;

/// The cells the factory made and the size they show their thumbnails at, which a zoom changes
/// for every cell at once.
pub struct Cells {
    size: std::cell::Cell<i32>,
    made: RefCell<Vec<Weak<Cell>>>,
}

impl Cells {
    pub fn new(size: i32) -> Rc<Cells> {
        Rc::new(Cells {
            size: std::cell::Cell::new(size),
            made: RefCell::default(),
        })
    }

    /// How many logical pixels across a cell's thumbnail is.
    pub fn size(&self) -> i32 {
        self.size.get()
    }

    /// Show every cell's thumbnail `size` logical pixels across, scaling the one it holds, and
    /// answer the photos the cells show.
    pub fn resize(&self, size: i32) -> Vec<Item> {
        self.size.set(size);
        let mut made = self.made.borrow_mut();
        made.retain(|cell| cell.strong_count() > 0);
        (made.iter().filter_map(Weak::upgrade))
            .filter_map(|cell| {
                cell.square.set_edge(size);
                let item = cell.item()?;
                cell.show_thumbnail(&item);
                Some(item)
            })
            .collect()
    }

    /// How wide a cell that shows a photo draws its thumbnail's square, for the resize drill.
    #[cfg(feature = "bench")]
    pub fn drawn(&self) -> Option<i32> {
        let made = self.made.borrow();
        (made.iter().filter_map(Weak::upgrade))
            .find(|cell| cell.item().is_some() && cell.root.is_mapped())
            .map(|cell| cell.square.frame.width())
    }
}

/// The cells' factory, `open` opening or closing the stack a cell's count button belongs to and
/// `menu` opening a photo's menu on a right click at a point of its cell, each cell made at the
/// size `cells` says. Binding a photo puts the cell's handlers on it and unbinding takes them off
/// again, which GTK does before it frees a cell, as it may not tell the list item so. A video the
/// cache holds no thumbnail of asks `frames` for one of its frames.
pub fn factory(
    thumbs: &Rc<Thumbs>,
    frames: &Rc<Frames>,
    cells: &Rc<Cells>,
    open: impl Fn(&Item) + 'static,
    menu: impl Fn(&Item, &gtk::Widget, (f64, f64)) + 'static,
) -> gtk::SignalListItemFactory {
    let (open, menu) = (Rc::new(open), Rc::new(menu));
    let made = cells.clone();
    let setup = move |list_item: &gtk::ListItem| {
        let cell = Rc::new(Cell::new(made.size()));
        made.made.borrow_mut().push(Rc::downgrade(&cell));
        let (weak, open) = (Rc::downgrade(&cell), open.clone());
        cell.stack.connect_clicked(move |_| {
            if let Some(item) = weak.upgrade().and_then(|cell| cell.item()) {
                open(&item);
            }
        });
        let (weak, menu) = (Rc::downgrade(&cell), menu.clone());
        crate::menu::on_right_click(&cell.root, move |root, at| {
            if let Some(item) = weak.upgrade().and_then(|cell| cell.item()) {
                menu(&item, root, at);
            }
        });
        list_item.set_child(Some(&cell.root));
        cell
    };
    let (thumbs_bound, frames) = (thumbs.clone(), frames.clone());
    let bind = move |list_item: &gtk::ListItem, cell: &Rc<Cell>| {
        let Some(item) = list_item.item().and_downcast::<Item>() else {
            return;
        };
        cell.show(&item);
        cell.show_thumbnail(&item);
        frames.ask(&item, cell.edge());
        let weak = Rc::downgrade(cell);
        let redraw = move |item: &Item| {
            if let Some(cell) = weak.upgrade() {
                cell.show(item);
            }
        };
        let (weak, frames) = (Rc::downgrade(cell), frames.clone());
        let repaint = move |item: &Item| {
            if let Some(cell) = weak.upgrade() {
                cell.show_thumbnail(item);
                frames.ask(item, cell.edge());
            }
        };
        let handlers = vec![
            item.connect_revision_notify(redraw.clone()),
            item.connect_stack_notify(redraw.clone()),
            item.connect_open_notify(redraw.clone()),
            item.connect_edited_notify(redraw),
            item.connect_thumbnail_notify(repaint.clone()),
            item.connect_missing_notify(repaint),
        ];
        thumbs_bound.bound(&item, &cell.root);
        cell.shown.replace(Some((item, handlers)));
    };
    let thumbs = thumbs.clone();
    let unbind = move |_: &gtk::ListItem, cell: &Rc<Cell>| {
        if let Some((item, handlers)) = cell.shown.take() {
            for handler in handlers {
                item.disconnect(handler);
            }
            thumbs.unbound(&item);
        }
    };
    super::list_factory(setup, bind, unbind)
}

struct Cell {
    /// The list item's child, the whole card, which hears the right click.
    root: gtk::Box,
    /// The thumbnail over the strip, centred in the card.
    body: gtk::Box,
    square: Square,
    badge: gtk::Label,
    badges: Badges,
    /// Over a photo with edits not saved.
    edited: gtk::Image,
    /// Over a stack's top, its count, which opens and closes the stack.
    stack: gtk::Button,
    count: gtk::Label,
    /// The photo the cell shows and the handlers it put on it.
    shown: RefCell<Option<(Item, Vec<glib::SignalHandlerId>)>>,
}

impl Cell {
    /// A cell whose thumbnail is `size` logical pixels across.
    fn new(size: i32) -> Cell {
        let badge = gtk::Label::builder()
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .margin_start(6)
            .margin_top(6)
            .visible(false)
            .css_classes(["osd", "colibri-badge", "caption-heading"])
            .build();
        let edited = gtk::Image::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text("Edited, Not Saved")
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_end(6)
            .margin_top(6)
            .visible(false)
            .css_classes(["osd", "colibri-edited"])
            .build();
        let count = gtk::Label::new(None);
        let content = gtk::Box::builder().spacing(4).build();
        content.append(&gtk::Image::from_icon_name("view-paged-symbolic"));
        content.append(&count);
        // Off the keyboard's way, which Shift+S covers.
        let stack = gtk::Button::builder()
            .child(&content)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_end(6)
            .margin_bottom(6)
            .focusable(false)
            .visible(false)
            .css_classes(["osd", "colibri-stack", "caption-heading"])
            .build();
        let square = Square::new(size);
        square.frame.add_overlay(&badge);
        square.frame.add_overlay(&edited);
        square.frame.add_overlay(&stack);

        let badges = Badges::new(false);

        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_start(4)
            .margin_end(4)
            .margin_top(4)
            .margin_bottom(2)
            .halign(gtk::Align::Center)
            .build();
        body.append(&square.frame);
        body.append(&badges.strip);
        // The whole card, padding included, so a right click anywhere on it is the cell's.
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["colibri-cell"])
            .build();
        root.append(&body);
        Cell {
            root,
            body,
            square,
            badge,
            badges,
            edited,
            stack,
            count,
            shown: RefCell::default(),
        }
    }

    /// What the cell reads its thumbnail at: its square at the display's scale.
    fn edge(&self) -> u32 {
        edge_of(self.square.edge(), self.root.scale_factor())
    }

    /// The photo the cell shows, for the count's button and the menu.
    fn item(&self) -> Option<Item> {
        self.shown.borrow().as_ref().map(|(item, _)| item.clone())
    }

    /// The photo's metadata: stars, label, flag, badge and the dimming of a reject.
    fn show(&self, item: &Item) {
        let photo = item.photo();
        self.badges.show(&photo);
        let badge = match photo.kind {
            Kind::Raw => Some("RAW"),
            Kind::Video => Some("Video"),
            Kind::Image => None,
        };
        self.badge.set_label(badge.unwrap_or_default());
        self.badge.set_visible(badge.is_some());
        self.edited.set_visible(item.edited());
        let (n, open) = (item.stack(), item.open());
        self.stack.set_visible(n > 1);
        self.count.set_label(&n.to_string());
        self.stack.set_tooltip_text(Some(match open {
            true => "Close Stack (Shift+S)",
            false => "Open Stack (Shift+S)",
        }));
        set_class(&self.stack, "colibri-open", open);
        set_class(&self.body, "colibri-open-stack", open);
        set_class(
            &self.body,
            "colibri-rejected",
            photo.meta.flag == Flag::Reject,
        );
        let name = photo.rel.rsplit('/').next().unwrap_or(&photo.rel);
        self.body.set_tooltip_text(Some(name));
    }

    /// The thumbnail, a placeholder while it is on its way, or the broken-image sign, with the
    /// badges on the photo's corners.
    fn show_thumbnail(&self, item: &Item) {
        let texture = self.square.show(item);
        let (x, y) = (texture.as_ref()).map_or((0, 0), |t| {
            letterbox(t.width(), t.height(), self.square.edge())
        });
        self.badge.set_margin_start(6 + x);
        self.badge.set_margin_top(6 + y);
        self.edited.set_margin_end(6 + x);
        self.edited.set_margin_top(6 + y);
        self.stack.set_margin_end(6 + x);
        self.stack.set_margin_bottom(6 + y);
    }
}

/// The cells' CSS: the card's padding moved from the list item onto the cell, a gap round each
/// card, as GNOME's file chooser leaves one, so selected neighbours stand apart, the badges, an
/// open stack's tint and the dimmed reject, which the tiles and survey dim their rejects with too.
pub fn css() -> &'static str {
    ".colibri-grid > child { padding: 0; margin: 3px; } \
     .colibri-cell { padding: 3px; } \
     .colibri-badge { padding: 0 6px; border-radius: 9px; } \
     .colibri-edited { padding: 4px; border-radius: 99px; } \
     .colibri-stack { min-height: 0; padding: 2px 8px; border-radius: 99px; } \
     .colibri-stack.colibri-open { background-color: var(--accent-bg-color); \
       color: var(--accent-fg-color); } \
     .colibri-open-stack { background-color: alpha(currentColor, 0.08); \
       border-radius: 8px; box-shadow: 0 0 0 4px alpha(currentColor, 0.08); } \
     .colibri-rejected { opacity: 0.4; }"
}

/// How far a photo of `width` by `height` pixels lies in from the sides of a square `edge` across
/// and from its top and bottom, as the `GtkImage` fits it in and centres it.
fn letterbox(width: i32, height: i32, edge: i32) -> (i32, i32) {
    let inset = |short: i32, long: i32| (edge - edge * short / long.max(1)) / 2;
    match width >= height {
        true => (0, inset(height, width)),
        false => (inset(width, height), 0),
    }
}

/// What a square `size` logical pixels across reads its thumbnail at: its size at the display's
/// scale.
pub fn edge_of(size: i32, scale: i32) -> u32 {
    (size * scale.max(1)) as u32
}

/// What the views that show thumbnails read theirs at, a cell's at the grid's default size, so
/// they share its cache.
pub fn edge(scale: i32) -> u32 {
    edge_of(THUMB, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badges_sit_on_the_photos_corners() {
        assert_eq!(
            letterbox(300, 200, THUMB),
            (0, 28),
            "a landscape lies in from top and bottom"
        );
        assert_eq!(
            letterbox(200, 300, THUMB),
            (28, 0),
            "a portrait from the sides"
        );
        assert_eq!(letterbox(64, 64, THUMB), (0, 0));
        assert_eq!(letterbox(300, 200, 96), (0, 16), "at any size");
    }
}
