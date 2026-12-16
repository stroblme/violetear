//! A cell of the grid: the thumbnail, a RAW or video badge over its corner and an edited one over
//! the other, and a strip under it with the stars, the colour label's dot and the flag. A
//! rejected photo is dimmed.
//!
//! The strip sits under the thumbnail rather than over it, so it reads in the theme's own colours
//! on any photo, light or dark. Only the badges lie over the photo, on Adwaita's `.osd` pill. A
//! stack's top carries its count in a button that opens and closes it, and the cells of an open
//! stack are tinted.

use super::thumbs::Thumbs;
use crate::badges::Badges;
use crate::item::Item;
use colibri_core::{Flag, Kind};
use gtk::glib;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// The thumbnail's square, in logical pixels.
pub const THUMB: i32 = 168;

/// The cells' factory, `open` opening or closing the stack a cell's count button belongs to and
/// `menu` opening a photo's menu on a right click at a point of its cell. Binding a photo puts
/// the cell's handlers on it and unbinding takes them off again, which GTK does before it frees a
/// cell, as it may not tell the list item so.
pub fn factory(
    thumbs: &Rc<Thumbs>,
    open: impl Fn(&Item) + 'static,
    menu: impl Fn(&Item, &gtk::Widget, (f64, f64)) + 'static,
) -> gtk::SignalListItemFactory {
    let (open, menu) = (Rc::new(open), Rc::new(menu));
    let setup = move |list_item: &gtk::ListItem| {
        let cell = Rc::new(Cell::new());
        let (weak, open) = (Rc::downgrade(&cell), open.clone());
        cell.stack.connect_clicked(move |_| {
            if let Some(item) = weak.upgrade().and_then(|cell| cell.item()) {
                open(&item);
            }
        });
        let press = gtk::GestureClick::builder()
            .button(gtk::gdk::BUTTON_SECONDARY)
            .build();
        let (weak, menu) = (Rc::downgrade(&cell), menu.clone());
        press.connect_pressed(move |gesture, _, x, y| {
            let Some(cell) = weak.upgrade() else {
                return;
            };
            if let Some(item) = cell.item() {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                menu(&item, cell.root.upcast_ref(), (x, y));
            }
        });
        cell.root.add_controller(press);
        list_item.set_child(Some(&cell.root));
        cell
    };
    let thumbs_bound = thumbs.clone();
    let bind = move |list_item: &gtk::ListItem, cell: &Rc<Cell>| {
        let Some(item) = list_item.item().and_downcast::<Item>() else {
            return;
        };
        cell.show(&item);
        cell.show_thumbnail(&item);
        let weak = Rc::downgrade(cell);
        let redraw = move |item: &Item| {
            if let Some(cell) = weak.upgrade() {
                cell.show(item);
            }
        };
        let weak = Rc::downgrade(cell);
        let repaint = move |item: &Item| {
            if let Some(cell) = weak.upgrade() {
                cell.show_thumbnail(item);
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
    root: gtk::Box,
    /// The thumbnail's square, tinted while it waits for one.
    frame: gtk::Overlay,
    /// A `GtkImage` draws its paintable fitted into its pixel size, whatever the thumbnail's own
    /// size, where a `GtkPicture` would ask for that.
    picture: gtk::Image,
    /// Over a photo that has no thumbnail.
    broken: gtk::Image,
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
        let frame = gtk::Overlay::builder()
            .child(&picture)
            .width_request(THUMB)
            .height_request(THUMB)
            .overflow(gtk::Overflow::Hidden)
            .css_classes(["colibri-thumb"])
            .build();
        frame.add_overlay(&broken);
        frame.add_overlay(&badge);
        frame.add_overlay(&edited);
        frame.add_overlay(&stack);

        let badges = Badges::new(false);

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
        root.append(&badges.strip);
        Cell {
            root,
            frame,
            picture,
            broken,
            badge,
            badges,
            edited,
            stack,
            count,
            shown: RefCell::default(),
        }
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
        for (on, class, widget) in [
            (open, "colibri-open", self.stack.upcast_ref::<gtk::Widget>()),
            (open, "colibri-open-stack", self.root.upcast_ref()),
            (
                photo.meta.flag == Flag::Reject,
                "colibri-rejected",
                self.root.upcast_ref(),
            ),
        ] {
            match on {
                true => widget.add_css_class(class),
                false => widget.remove_css_class(class),
            }
        }
        let name = photo.rel.rsplit('/').next().unwrap_or(&photo.rel);
        self.root.set_tooltip_text(Some(name));
    }

    /// The thumbnail, a placeholder while it is on its way, or the broken-image sign, with the
    /// badges on the photo's corners.
    fn show_thumbnail(&self, item: &Item) {
        let texture = item.thumbnail();
        self.picture.set_paintable(texture.as_ref());
        let (x, y) = texture
            .as_ref()
            .map_or((0, 0), |t| letterbox(t.width(), t.height()));
        self.badge.set_margin_start(6 + x);
        self.badge.set_margin_top(6 + y);
        self.edited.set_margin_end(6 + x);
        self.edited.set_margin_top(6 + y);
        self.stack.set_margin_end(6 + x);
        self.stack.set_margin_bottom(6 + y);
        self.broken.set_visible(item.missing());
        match texture.is_some() {
            true => self.frame.remove_css_class("colibri-loading"),
            false => self.frame.add_css_class("colibri-loading"),
        }
    }
}

/// The cells' CSS: the placeholder's tint, the badges, an open stack's tint and the dimmed
/// reject, which survey dims its rejects with too.
pub fn css() -> &'static str {
    ".colibri-thumb { border-radius: 6px; } \
     .colibri-loading { background-color: alpha(currentColor, 0.06); } \
     .colibri-badge { padding: 0 6px; border-radius: 9px; } \
     .colibri-edited { padding: 4px; border-radius: 99px; } \
     .colibri-stack { min-height: 0; padding: 2px 8px; border-radius: 99px; } \
     .colibri-stack.colibri-open { background-color: var(--accent-bg-color); \
       color: var(--accent-fg-color); } \
     .colibri-open-stack { background-color: alpha(currentColor, 0.08); \
       border-radius: 8px; box-shadow: 0 0 0 4px alpha(currentColor, 0.08); } \
     .colibri-rejected { opacity: 0.4; }"
}

/// How far a photo of `width` by `height` pixels lies in from the square's sides and from its
/// top and bottom, as the `GtkImage` fits it in and centres it.
fn letterbox(width: i32, height: i32) -> (i32, i32) {
    let inset = |short: i32, long: i32| (THUMB - THUMB * short / long.max(1)) / 2;
    match width >= height {
        true => (0, inset(height, width)),
        false => (inset(width, height), 0),
    }
}

/// What a cell's thumbnail is read at: its square at the display's scale.
pub fn edge(scale: i32) -> u32 {
    (THUMB * scale.max(1)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badges_sit_on_the_photos_corners() {
        assert_eq!(
            letterbox(300, 200),
            (0, 28),
            "a landscape lies in from top and bottom"
        );
        assert_eq!(letterbox(200, 300), (28, 0), "a portrait from the sides");
        assert_eq!(letterbox(64, 64), (0, 0));
    }
}
