//! The list an import and a batch rename preview their files in: each file's name, where it goes,
//! and a word or an error about it. A `GtkListView`, so a card of thousands of photos binds only
//! the rows on screen.

use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// One file of the list.
pub struct Row {
    pub from: String,
    pub to: String,
    /// A word at the row's end, as an import's "Duplicate".
    pub tag: Option<&'static str>,
    /// Dimmed, as a duplicate an import skips.
    pub dim: bool,
    /// Under the names in the error colour, as a rename's conflict.
    pub error: Option<String>,
}

/// An empty store of [`Row`]s and the list that shows it, in a scrolled card.
pub fn list() -> (gio::ListStore, gtk::ScrolledWindow) {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let factory = gtk::SignalListItemFactory::new();
    let rows: Rc<RefCell<HashMap<gtk::ListItem, Widgets>>> = Rc::default();
    let made = rows.clone();
    factory.connect_setup(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            let widgets = Widgets::new();
            item.set_child(Some(&widgets.root));
            made.borrow_mut().insert(item.clone(), widgets);
        }
    });
    let bound = rows.clone();
    factory.connect_bind(move |_, obj| {
        let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let row = item.item().and_downcast::<glib::BoxedAnyObject>();
        if let (Some(widgets), Some(row)) = (bound.borrow().get(item), row) {
            widgets.show(&row.borrow::<Row>());
        }
    });
    factory.connect_teardown(move |_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk::ListItem>() {
            rows.borrow_mut().remove(item);
        }
    });
    let view = gtk::ListView::builder()
        .model(&gtk::NoSelection::new(Some(store.clone())))
        .factory(&factory)
        .css_classes(["rich-list"])
        .build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .css_classes(["card"])
        .build();
    (store, scroller)
}

/// Put `rows` in `store` in place of what it held.
pub fn fill(store: &gio::ListStore, rows: impl IntoIterator<Item = Row>) {
    let rows: Vec<glib::BoxedAnyObject> = rows.into_iter().map(glib::BoxedAnyObject::new).collect();
    store.splice(0, store.n_items(), &rows);
}

/// A row's widgets: the names with an arrow between them and the tag after, over the error.
struct Widgets {
    root: gtk::Box,
    names: gtk::Box,
    from: gtk::Label,
    to: gtk::Label,
    tag: gtk::Label,
    error: gtk::Label,
}

impl Widgets {
    fn new() -> Widgets {
        // As wide in every row, so the arrows stand in a column.
        let from = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .width_chars(24)
            .max_width_chars(24)
            .build();
        let arrow = gtk::Image::builder()
            .icon_name("go-next-symbolic")
            .css_classes(["dimmed"])
            .build();
        let to = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let tag = gtk::Label::builder()
            .css_classes(["caption", "dimmed"])
            .build();
        let names = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        names.append(&from);
        names.append(&arrow);
        names.append(&to);
        names.append(&tag);
        let error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "error"])
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 2);
        root.append(&names);
        root.append(&error);
        Widgets {
            root,
            names,
            from,
            to,
            tag,
            error,
        }
    }

    fn show(&self, row: &Row) {
        self.from.set_label(&row.from);
        self.from.set_tooltip_text(Some(&row.from));
        self.to.set_label(&row.to);
        self.to.set_tooltip_text(Some(&row.to));
        self.tag.set_label(row.tag.unwrap_or_default());
        self.tag.set_visible(row.tag.is_some());
        self.names.set_opacity(if row.dim { 0.55 } else { 1.0 });
        self.error
            .set_label(row.error.as_deref().unwrap_or_default());
        self.error.set_visible(row.error.is_some());
    }
}
