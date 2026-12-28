//! The Info pane: the current photo's metadata to edit and its details to read, the current photo
//! being the loupe's or the grid's selection (`Window::current`).
//!
//! With several photos current it shows what they share and writes an edit to all of them, a tag
//! added or removed being added to or removed from each, so the tags they do not share stay.

use crate::badges::label_class;
use crate::complete::Completion;
use crate::cull::{self, Edit};
use crate::item::{Follower, Item};
use crate::suggest::Suggested;
use crate::views::Front;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use violetear_core::{Flag, Label, Meta, Photo};

/// The stars toggles' names, labels and tooltips, `0` showing the empty star.
const STARS: [(&str, &str, &str); 6] = [
    ("0", "", "No Stars"),
    ("1", "1", "1 Star"),
    ("2", "2", "2 Stars"),
    ("3", "3", "3 Stars"),
    ("4", "4", "4 Stars"),
    ("5", "5", "5 Stars"),
];
const FLAGS: [(&str, Flag); 3] = [
    ("None", Flag::None),
    ("Pick", Flag::Pick),
    ("Reject", Flag::Reject),
];
const LABELS: [Label; 5] = [
    Label::Red,
    Label::Yellow,
    Label::Green,
    Label::Blue,
    Label::Purple,
];

/// Which text a field edits.
#[derive(Clone, Copy)]
enum Field {
    Title,
    Caption,
    Tags,
    Copyright,
}

/// The fields in the order they stand in, which is that of [`Info::texts`].
const FIELDS: [Field; 4] = [Field::Title, Field::Caption, Field::Tags, Field::Copyright];

/// An entry and what it last showed, which tells an edit from the photos' own value.
struct Text {
    row: adw::EntryRow,
    /// Says the photos hold different values while the entry is empty.
    mixed: gtk::Label,
    shown: RefCell<String>,
}

pub struct Info {
    /// The pane: the photo's metadata and details, or a status page while there is none.
    pub root: gtk::Stack,
    heading: gtk::Label,
    place: gtk::Label,
    stars: adw::ToggleGroup,
    flag: adw::ToggleGroup,
    label: adw::ToggleGroup,
    texts: [Text; 4],
    /// The library's tags, listed as one is typed into the Tags entry (`complete.rs`).
    pub completion: Rc<Completion>,
    /// Tags to add by a press, under the Tags entry (`suggest.rs`).
    pub suggested: Rc<Suggested>,
    details: gtk::Grid,
    /// Show on Map and Clear Place, under the details (`place.rs`).
    location: Rc<crate::place::Place>,
    /// What the details grid shows, so photos with the same details rebuild nothing.
    facts: RefCell<Vec<Fact>>,
    items: RefCell<Vec<Item>>,
    /// The view they are the current photos of, whose partners an edit of them reaches.
    from: Cell<Front>,
    /// The same photos as a set, which tells a change of one of them from another photo's.
    shown: RefCell<HashSet<Item>>,
    /// Set while the controls are set from the photos, when what they would write is there.
    quiet: Cell<bool>,
    /// Whether a refresh waits on idle, so a batch's changes redraw the pane once.
    due: Cell<bool>,
    /// Hears of every photo's change until the pane goes.
    follower: RefCell<Option<Follower>>,
    window: RefCell<Weak<Window>>,
}

impl Info {
    pub fn new() -> Rc<Info> {
        let heading = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .css_classes(["title-4"])
            .build();
        off_tab(&heading);
        let place = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .css_classes(["caption", "dimmed"])
            .build();
        let stars = toggles(STARS.iter().map(|(name, label, tip)| {
            let toggle = adw::Toggle::builder().name(*name).tooltip(*tip);
            match label.is_empty() {
                true => toggle.icon_name("non-starred-symbolic").build(),
                false => toggle.label(*label).build(),
            }
        }));
        let flag = toggles(
            FLAGS
                .iter()
                .map(|(name, _)| adw::Toggle::builder().name(*name).label(*name).build()),
        );
        let none = adw::Toggle::builder()
            .name("none")
            .icon_name("action-unavailable-symbolic")
            .tooltip("No Label");
        let label = toggles(std::iter::once(none.build()).chain(LABELS.iter().map(|l| {
            let dot = gtk::Box::builder()
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .css_classes(["violetear-dot", label_class(*l)])
                .build();
            let name = l.name();
            adw::Toggle::builder()
                .name(name)
                .child(&dot)
                .tooltip(capitalized(name))
                .build()
        })));
        let texts = ["Title", "Caption", "Tags", "Copyright"].map(|title| {
            let mixed = gtk::Label::builder()
                .label("Mixed")
                .css_classes(["dimmed"])
                .visible(false)
                .build();
            let row = adw::EntryRow::builder().title(title).build();
            row.add_suffix(&mixed);
            Text {
                row,
                mixed,
                shown: RefCell::default(),
            }
        });
        // Straight on the pane, as its other controls are.
        let list = |texts: &[Text]| {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .build();
            for text in texts {
                list.append(&text.row);
            }
            list
        };
        let (described, rights) = texts.split_at(Field::Copyright as usize);
        let details = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .build();

        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        column.append(&heading);
        column.append(&place);
        column.append(&group_heading("Rating", 12));
        for group in [&stars, &label, &flag] {
            column.append(group);
        }
        column.append(&group_heading("Description", 12));
        // Close together, so Copyright stands under Tags as Tags under Caption with none suggested.
        let entries = gtk::Box::new(gtk::Orientation::Vertical, 0);
        entries.append(&list(described));
        let completion = Completion::new(&texts[Field::Tags as usize].row);
        let suggested = Suggested::new(&texts[Field::Tags as usize].row);
        entries.append(&suggested.root);
        entries.append(&list(rights));
        column.append(&entries);
        let weak = Rc::downgrade(&suggested);
        column.connect_map(move |_| {
            if let Some(suggested) = weak.upgrade() {
                suggested.ask();
            }
        });
        details.set_margin_top(12);
        column.append(&details);
        let location = crate::place::Place::new();
        column.append(&location.root);
        let none = adw::StatusPage::builder()
            .icon_name("dialog-information-symbolic")
            .title("No Photo Selected")
            .build();
        none.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&none, Some("none"));
        root.add_named(
            &gtk::ScrolledWindow::builder()
                .child(&column)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            Some("photo"),
        );
        let info = Rc::new(Info {
            root,
            heading,
            place,
            stars,
            flag,
            label,
            texts,
            completion,
            suggested,
            details,
            location,
            facts: RefCell::default(),
            items: RefCell::default(),
            from: Cell::new(Front::Grid),
            shown: RefCell::default(),
            quiet: Cell::new(false),
            due: Cell::new(false),
            follower: RefCell::default(),
            window: RefCell::default(),
        });
        info.connect();
        info
    }

    pub fn attach(&self, window: &Rc<Window>) {
        self.window.replace(Rc::downgrade(window));
        self.location.attach(window);
        self.suggested.attach(window);
        self.completion.attach(window);
    }

    fn connect(self: &Rc<Self>) {
        // One follower of every photo, where a handler on each photo shown would connect as many
        // as a select-all selects.
        let weak = Rc::downgrade(self);
        let follower = crate::item::follow_all(move |item| {
            if let Some(info) = weak
                .upgrade()
                .filter(|info| info.shown.borrow().contains(item))
            {
                info.refresh_soon();
            }
        });
        self.follower.replace(Some(follower));
        let weak = Rc::downgrade(self);
        self.stars.connect_active_notify(move |group| {
            let stars = group.active_name().and_then(|n| n.parse().ok());
            if let (Some(info), Some(stars)) = (weak.upgrade(), stars) {
                info.edit(|meta| Edit::Stars(stars).apply(meta));
            }
        });
        let weak = Rc::downgrade(self);
        self.flag.connect_active_notify(move |group| {
            let name = group.active_name();
            let flag = FLAGS.iter().find(|(n, _)| name.as_deref() == Some(*n));
            if let (Some(info), Some((_, flag))) = (weak.upgrade(), flag) {
                info.edit(|meta| Edit::Flag(*flag).apply(meta));
            }
        });
        let weak = Rc::downgrade(self);
        self.label.connect_active_notify(move |group| {
            let Some((info, name)) = weak.upgrade().zip(group.active_name()) else {
                return;
            };
            let label = LABELS.into_iter().find(|l| l.name() == name);
            info.edit(|meta| meta.label = label);
        });
        for (text, field) in self.texts.iter().zip(FIELDS) {
            let weak = Rc::downgrade(self);
            text.row.connect_entry_activated(move |_| {
                if let Some(info) = weak.upgrade() {
                    info.commit(field);
                }
            });
            let focus = gtk::EventControllerFocus::new();
            let weak = Rc::downgrade(self);
            focus.connect_leave(move |_| {
                if let Some(info) = weak.upgrade() {
                    info.commit(field);
                    // Without the comma a tag picked from the list leaves after it.
                    info.refresh_soon();
                }
            });
            text.row.add_controller(focus);
        }
        let weak = Rc::downgrade(self);
        (self.texts[Field::Tags as usize].row).connect_changed(move |_| {
            // What is typed alone, and not what the photos turn out to have.
            match weak.upgrade() {
                Some(info) if info.quiet.get() => info.completion.close(),
                Some(info) => info.completion.offer(),
                None => {}
            }
        });
    }

    /// Show `items` of the view `from`, writing an edit still in an entry to the photos it was made
    /// for first, with the partners it reaches in the view it was made in. The same photos again
    /// change nothing in the pane, so an entry being typed into is left to its typing.
    pub fn set(self: &Rc<Self>, items: Vec<Item>, from: Front) {
        let same = *self.items.borrow() == items;
        if same && self.from.get() == from {
            return;
        }
        self.commit_all();
        self.from.set(from);
        if same {
            return;
        }
        self.shown.replace(items.iter().cloned().collect());
        self.items.replace(items);
        self.refresh(true);
    }

    /// The stars all the photos shown have, as the drills read them.
    #[cfg(feature = "bench")]
    pub fn stars(&self) -> Option<String> {
        self.stars.active_name().map(String::from)
    }

    /// Put `text` into the Title entry as typing does, for the similar and tags drills.
    #[cfg(feature = "bench")]
    pub fn type_title(&self, text: &str) {
        self.texts[Field::Title as usize].row.set_text(text);
    }

    /// What the Tags entry says, as the tags drill reads it.
    #[cfg(feature = "bench")]
    pub fn tags(&self) -> String {
        self.texts[Field::Tags as usize].row.text().into()
    }

    /// Give the Tags entry the keyboard, as the undo drill tabs out of it.
    #[cfg(feature = "bench")]
    pub fn focus_tags(&self) {
        self.texts[Field::Tags as usize].row.grab_focus();
    }

    /// Show the photos again on idle, once for a batch of their changes.
    fn refresh_soon(self: &Rc<Self>) {
        if self.due.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(info) = weak.upgrade() {
                info.due.set(false);
                info.refresh(false);
            }
        });
    }

    /// Set every control to what the photos share, an entry being typed into left as it is unless
    /// they are `others` than it was typed for.
    fn refresh(&self, others: bool) {
        let items = self.items.borrow().clone();
        if items.is_empty() {
            self.suggested.set(None);
            self.root.set_visible_child_name("none");
            return;
        }
        self.root.set_visible_child_name("photo");
        self.quiet.set(true);
        match items.as_slice() {
            [item] => {
                let rel = item.rel();
                let (folder, name) = rel.rsplit_once('/').unwrap_or(("", &rel));
                self.heading.set_label(name);
                self.place.set_label(folder);
            }
            // The folder's line kept, empty, so the controls under it stay where they were.
            _ => {
                self.heading.set_label(&format!("{} Photos", items.len()));
                self.place.set_label("");
            }
        }
        let stars = shared(&items, |p| p.meta.rating.unwrap_or(0).to_string());
        self.stars.set_active_name(stars.as_deref());
        let flag = shared(&items, |p| p.meta.flag);
        let flag = FLAGS
            .iter()
            .find(|(_, f)| Some(*f) == flag)
            .map(|(n, _)| *n);
        self.flag.set_active_name(flag);
        let label = shared(&items, |p| p.meta.label.map_or("none", Label::name));
        self.label.set_active_name(label);
        let values = [
            shared(&items, |p| p.meta.title.clone()),
            shared(&items, |p| p.meta.caption.clone()),
            shared(&items, |p| p.meta.tags.clone()).map(|tags| tags.join(", ")),
            shared(&items, |p| p.copyright().to_string()),
        ];
        let tags = |text: &str| HashSet::<String>::from_iter(tags_in(text));
        for ((text, value), field) in self.texts.iter().zip(values).zip(FIELDS) {
            let mixed = value.is_none();
            // Tags the photos do not all have are left out, and stay on each as it is.
            let value = match (value, field) {
                (None, Field::Tags) => common_tags(&items).join(", "),
                (value, _) => value.unwrap_or_default(),
            };
            let (now, flags) = (text.row.text(), text.row.state_flags());
            let focused = flags.contains(gtk::StateFlags::FOCUS_WITHIN);
            // The Tags entry follows with the keyboard in it, as a suggestion adds to it, and the
            // Copyright entry, as an emptied one shows the photo's own again, but neither over what
            // is typed, nor for the same tags in another order.
            let follows = now.trim() == text.shown.borrow().as_str()
                && match field {
                    Field::Tags => tags(&now) != tags(&value),
                    Field::Copyright => now != value,
                    Field::Title | Field::Caption => false,
                };
            if focused && !others && !follows {
                continue;
            }
            text.mixed.set_visible(mixed);
            text.row.set_text(&value);
            if focused {
                text.row.set_position(-1);
            }
            text.shown.replace(value);
        }
        self.quiet.set(false);
        self.suggested.set(match items.as_slice() {
            [item] => Some(item),
            _ => None,
        });
        self.show_details(&items);
        self.location.set(&items);
    }

    /// Write `change` to every photo shown, and to the partners a closed stack's top among them
    /// stands for, unless the controls are being set from them.
    fn edit(&self, change: impl Fn(&mut Meta)) {
        let Some(window) = self.window.borrow().upgrade().filter(|_| !self.quiet.get()) else {
            return;
        };
        let metas = cull::changed(&window, self.from.get(), &self.items.borrow(), change);
        cull::write(&window, metas);
    }

    /// Add the suggested `tag`, after what is typed in the Tags entry and not saved yet.
    pub fn add_tag(&self, tag: &str) {
        self.commit(Field::Tags);
        self.edit(|meta| {
            if !meta.tags.iter().any(|has| has == tag) {
                meta.tags.push(tag.to_string());
            }
        });
        self.refresh(false);
    }

    /// Write what each entry holds that was edited since it was set, as the keyboard leaving it
    /// would.
    pub fn commit_all(&self) {
        for field in FIELDS {
            self.commit(field);
        }
    }

    /// Write what `field`'s entry holds, if it was edited since it was set.
    fn commit(&self, field: Field) {
        let text = &self.texts[field as usize];
        let now = text.row.text().trim().to_string();
        let was = text.shown.replace(now.clone());
        if now == was {
            return;
        }
        match field {
            Field::Title => self.edit(|meta| meta.title.clone_from(&now)),
            Field::Caption => self.edit(|meta| meta.caption.clone_from(&now)),
            Field::Tags => {
                let (was, now) = (tags_in(&was), tags_in(&now));
                self.edit(|meta| {
                    meta.tags
                        .retain(|tag| !was.contains(tag) || now.contains(tag));
                    let added: Vec<String> = (now.iter())
                        .filter(|t| !meta.tags.contains(t))
                        .cloned()
                        .collect();
                    meta.tags.extend(added);
                });
            }
            Field::Copyright => {
                self.edit(|meta| meta.copyright.clone_from(&now));
                // Nothing may have changed, and the photo's own notice still has to come back.
                self.refresh(false);
            }
        }
    }

    /// The details the photos share, as a grid of names and values under a heading per group.
    fn show_details(&self, items: &[Item]) {
        let mut shown = facts(&items[0].photo());
        for item in &items[1..] {
            let theirs = facts(&item.photo());
            shown.retain(|fact| theirs.contains(fact));
        }
        if *self.facts.borrow() == shown {
            return;
        }
        self.facts.replace(shown.clone());
        // A value taking the keyboard lets go of it first, as GTK would while freeing it.
        if self
            .details
            .state_flags()
            .contains(gtk::StateFlags::FOCUS_WITHIN)
            && let Some(root) = self.details.root()
        {
            root.set_focus(None::<&gtk::Widget>);
        }
        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
        let mut row = 0;
        let mut group = "";
        for (heading, name, value) in shown {
            if heading != group {
                group = heading;
                self.details.attach(
                    &group_heading(heading, if row == 0 { 0 } else { 12 }),
                    0,
                    row,
                    2,
                    1,
                );
                row += 1;
            }
            let name = gtk::Label::builder()
                .label(name)
                .xalign(0.0)
                .valign(gtk::Align::Start)
                .css_classes(["dimmed"])
                .build();
            // Selectable, so a value can be copied out.
            let value = gtk::Label::builder()
                .label(&value)
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .selectable(true)
                .build();
            off_tab(&value);
            self.details.attach(&name, 0, row, 1, 1);
            self.details.attach(&value, 1, row, 1, 1);
            row += 1;
        }
    }
}

/// A group of homogeneous flat toggles filling the pane's width, with the narrow padding of
/// `.violetear-compact` (`window.rs`), so six fit a sidebar dragged to its narrowest.
fn toggles(toggles: impl Iterator<Item = adw::Toggle>) -> adw::ToggleGroup {
    let group = adw::ToggleGroup::builder().homogeneous(true).build();
    group.add_css_class("flat");
    group.add_css_class("violetear-compact");
    for toggle in toggles {
        group.add(toggle);
    }
    group
}

/// Keep the selectable `label` out of Tab's way, where GTK would select all its text, while a
/// click still gives it the keyboard, so `Ctrl+C` copies what the pointer selected. It turns off
/// `can-focus`, as a selectable label that is not `focusable` still claims Tab's stop without
/// taking the keyboard, which kept it in the entry before.
fn off_tab(label: &gtk::Label) {
    label.set_can_focus(false);
    let press = gtk::GestureClick::new();
    // Before the label's own press, which takes the keyboard only where it may.
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    press.connect_pressed(|press, _, _, _| {
        if let Some(label) = press.widget() {
            label.set_can_focus(true);
        }
    });
    label.add_controller(press);
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(|focus| {
        if let Some(label) = focus.widget() {
            label.set_can_focus(false);
        }
    });
    label.add_controller(focus);
}

/// A dimmed heading over a group of the pane, `top` pixels below what is above it.
fn group_heading(title: &str, top: i32) -> gtk::Label {
    gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .margin_top(top)
        .css_classes(["heading", "dimmed"])
        .build()
}

/// The value `of` gives every photo, if they all give the same.
fn shared<T: PartialEq>(items: &[Item], of: impl Fn(&Photo) -> T) -> Option<T> {
    let mut values = items.iter().map(|item| of(&item.photo()));
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

/// The tags every photo has, in the first photo's order.
fn common_tags(items: &[Item]) -> Vec<String> {
    let mut tags = items[0].meta().tags;
    for item in &items[1..] {
        let theirs = &item.photo().meta.tags;
        tags.retain(|tag| theirs.contains(tag));
    }
    tags
}

/// The tags an entry holds: comma-separated, each trimmed, an empty one dropped.
pub fn tags_in(text: &str) -> Vec<String> {
    let tags = text.split(',').map(str::trim).filter(|t| !t.is_empty());
    tags.map(String::from).collect()
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// One of the details: its group, its name and its value.
type Fact = (&'static str, &'static str, String);

/// What the photo's file says of it, in the order shown.
fn facts(photo: &Photo) -> Vec<Fact> {
    let exif = &photo.exif;
    let mut facts = Vec::new();
    let mut add = |group, name, value: Option<String>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            facts.push((group, name, value));
        }
    };
    // As UTC, since EXIF names no zone: the clock time the camera showed.
    let taken = exif.taken.and_then(|t| {
        let t = glib::DateTime::from_unix_utc(t.and_utc().timestamp()).ok()?;
        t.format("%-d %B %Y, %H:%M").ok().map(String::from)
    });
    add("Photo", "Taken", taken);
    let (w, h) = match exif.orientation {
        5..=8 => (exif.height, exif.width),
        _ => (exif.width, exif.height),
    };
    add(
        "Photo",
        "Size",
        (w > 0 && h > 0).then(|| format!("{w} × {h}")),
    );
    add(
        "Photo",
        "File Size",
        Some(glib::format_size(photo.size).to_string()),
    );
    add("Camera", "Camera", Some(exif.camera()));
    add("Camera", "Lens", Some(exif.lens.clone()));
    add(
        "Camera",
        "Focal Length",
        exif.focal_mm.map(|f| format!("{} mm", trimmed(f))),
    );
    add(
        "Camera",
        "Aperture",
        exif.aperture.map(|f| format!("ƒ/{}", trimmed(f))),
    );
    add("Camera", "Shutter", exif.exposure_s.map(shutter));
    add("Camera", "ISO", exif.iso.map(|iso| iso.to_string()));
    let place = exif.gps.map(|(lat, lon)| {
        let ns = if lat < 0.0 { 'S' } else { 'N' };
        let ew = if lon < 0.0 { 'W' } else { 'E' };
        format!("{:.4}° {ns}, {:.4}° {ew}", lat.abs(), lon.abs())
    });
    add("Location", "Coordinates", place);
    let altitude = photo.meta.gps.and_then(|g| g.ele);
    add(
        "Location",
        "Altitude",
        altitude.map(|m| format!("{} m", trimmed(m as f32))),
    );
    facts
}

/// `value` with one decimal, or none where it is whole.
fn trimmed(value: f32) -> String {
    match value.fract().abs() < 0.05 {
        true => format!("{value:.0}"),
        false => format!("{value:.1}"),
    }
}

/// An exposure time as a camera writes it: `1/250 s` below a second, `2 s` from one up.
fn shutter(seconds: f32) -> String {
    match seconds {
        s if s > 0.0 && s < 1.0 => format!("1/{} s", (1.0 / s).round()),
        s => format!("{} s", trimmed(s)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_reads_as_a_camera_writes_it() {
        assert_eq!(shutter(0.004), "1/250 s");
        assert_eq!(shutter(2.0), "2 s");
        assert_eq!(trimmed(2.8), "2.8");
        assert_eq!(trimmed(105.0), "105");
        assert_eq!(tags_in(" a/b, ,c "), ["a/b", "c"]);
    }
}
