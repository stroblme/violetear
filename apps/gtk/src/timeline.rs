//! The timeline in the Library pane: the library's photos counted by the year, month and day they
//! were taken, as a tree, with the undated under No Date. Picking a row searches the whole
//! library for its `taken:` span, a click opens or closes a year or a month as one does a folder
//! in the Folders pane, and Enter hands the keyboard to the photos.
//!
//! Each row's key is the span as `taken:` reads it (`2025`, `2025-08`, `2025-08-03`, `none`), and
//! each row's children are a store of their own, spliced as the counts change, so a row that
//! stays keeps its expansion and only its count moves.
//!
//! It counts the photos as the grid shows them: a stack once while stacks show, and every file on
//! its own otherwise or over ssh, a CR3 on its JPEG's day.

use crate::grid::changed_span;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::Query;
use colibri_core::index::Timeline as Counts;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The key of the undated photos' row.
const UNDATED: &str = "none";

mod imp {
    use super::*;
    use std::cell::Cell;

    /// A row of the timeline: its span's key and how many photos were taken in it.
    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Span)]
    pub struct Span {
        #[property(get, construct_only)]
        pub key: RefCell<String>,
        #[property(get, set)]
        pub count: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Span {
        const NAME: &'static str = "ColibriSpan";
        type Type = super::Span;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Span {}
}

glib::wrapper! {
    pub struct Span(ObjectSubclass<imp::Span>);
}

impl Span {
    fn new(key: &str, count: u32) -> Span {
        glib::Object::builder()
            .property("key", key)
            .property("count", count)
            .build()
    }
}

pub struct Timeline {
    /// The tree, or a status page while no library is open.
    pub root: gtk::Stack,
    selection: gtk::SingleSelection,
    /// Each span's children by its key, the years and No Date under `""`.
    stores: RefCell<HashMap<String, gio::ListStore>>,
    /// Counts the libraries opened, so a count of the one before never lands.
    ticket: Cell<u64>,
    /// Whether a count is on its way, and whether the library changed since it was asked, so it
    /// counts again once it lands, one count at a time.
    counting: Cell<bool>,
    again: Cell<bool>,
    window: Rc<RefCell<Weak<Window>>>,
}

impl Timeline {
    pub fn new() -> Rc<Timeline> {
        let top = gio::ListStore::new::<Span>();
        let stores = RefCell::new(HashMap::from([(String::new(), top.clone())]));
        let timeline = Rc::new_cyclic(|weak: &Weak<Timeline>| {
            let weak = weak.clone();
            let model = gtk::TreeListModel::new(top, false, false, move |item| {
                let key = item.downcast_ref::<Span>()?.key();
                // A year holds months and a month days.
                if key == UNDATED || !matches!(key.len(), 4 | 7) {
                    return None;
                }
                Some(weak.upgrade()?.store(&key).upcast())
            });
            let selection = gtk::SingleSelection::builder()
                .model(&model)
                .autoselect(false)
                .can_unselect(true)
                .build();
            let none = adw::StatusPage::builder()
                .icon_name("x-office-calendar-symbolic")
                .title("No Library Open")
                .description("The days the library’s photos were taken are listed here")
                .css_classes(["compact"])
                .build();
            let root = gtk::Stack::new();
            root.add_named(&none, Some("none"));
            Timeline {
                root,
                selection,
                stores,
                ticket: Cell::new(0),
                counting: Cell::new(false),
                again: Cell::new(false),
                window: Rc::default(),
            }
        });
        let view = gtk::ListView::builder()
            .model(&timeline.selection)
            .factory(&factory())
            .css_classes(["navigation-sidebar"])
            .build();
        timeline.root.add_named(
            &gtk::ScrolledWindow::builder()
                .child(&view)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            Some("tree"),
        );
        let window = timeline.window.clone();
        timeline
            .selection
            .connect_selected_item_notify(move |selection| {
                let key = key_of(selection.selected_item());
                if let (Some(window), Some(key)) = (window.borrow().upgrade(), key) {
                    window.search_library(&format!("taken:{key}"));
                }
            });
        let window = timeline.window.clone();
        view.connect_activate(move |_, _| {
            if let Some(window) = window.borrow().upgrade() {
                window.grid_with(None);
            }
        });
        view.add_controller(clicks(&timeline.selection));
        timeline
    }

    /// The children of the span `key` as the tree lists them, made at its first asking and
    /// filled as the counts are.
    fn store(&self, key: &str) -> gio::ListStore {
        self.stores
            .borrow_mut()
            .entry(key.to_string())
            .or_insert_with(gio::ListStore::new::<Span>)
            .clone()
    }

    /// List the library open in `window`, whose counts [`refresh`](Self::refresh) brings, and
    /// count again as the grid shows stacks or every photo, from the window's first library on.
    pub fn open(self: &Rc<Self>, window: &Rc<Window>) {
        let first = self
            .window
            .replace(Rc::downgrade(window))
            .upgrade()
            .is_none();
        if first {
            let (weak, timeline) = (Rc::downgrade(window), Rc::downgrade(self));
            window.stacks.connect_toggled(move |_| {
                if let (Some(window), Some(timeline)) = (weak.upgrade(), timeline.upgrade()) {
                    timeline.refresh(&window);
                }
            });
        }
        self.ticket.set(self.ticket.get() + 1);
        self.counting.set(false);
        self.again.set(false);
        self.root.set_visible_child_name("tree");
    }

    /// Count the library's photos by the day they were taken on a worker, one count at a time,
    /// and show them: each stack once while the grid shows stacks, a burst's shots joined by the
    /// config's `burst_gap_s` as the grid joins them, and else every file. A library on a host
    /// over ssh counts every file, since its stacks would fetch every photo at each burst of news.
    // ponytail: the stacks are worked out from every photo of the library at each burst of its
    // news, about 270 ms for 50,000 on AMCOMP, as the grid at the library's root works out its
    // own. A count in the index's own query, the gap passed down, if a large library feels it.
    pub fn refresh(self: &Rc<Self>, window: &Rc<Window>) {
        if self.counting.replace(true) {
            self.again.set(true);
            return;
        }
        let Some(library) = window.library() else {
            self.counting.set(false);
            return;
        };
        let over_ssh = matches!(library.as_ref(), crate::source::Source::Ssh { .. });
        let gap = (window.stacks.is_active() && !over_ssh).then(|| {
            let seconds = window.shell.config.borrow().burst_gap_s;
            // As the grid's `burst_gap`, none for a negative or NaN gap.
            Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX)
        });
        let (ticket, weak, window) = (
            self.ticket.get(),
            Rc::downgrade(self),
            Rc::downgrade(window),
        );
        glib::spawn_future_local(async move {
            let found = off_thread("timeline", move || match gap {
                Some(gap) => (library.stacks_under("", &Query::default(), gap))
                    .map(|stacks| Counts::of_stacks(&stacks)),
                None => library.timeline("", &Query::default()),
            });
            let found = found.await;
            let Some(timeline) = weak.upgrade().filter(|t| t.ticket.get() == ticket) else {
                return;
            };
            timeline.counting.set(false);
            let Some(window) = window.upgrade() else {
                return;
            };
            match found {
                Some(Ok(counts)) => timeline.set(&counts),
                Some(Err(e)) => window.toast(&format!("Cannot count the photos by date: {e}")),
                None => {}
            }
            if timeline.again.take() {
                timeline.refresh(&window);
            }
        });
    }

    /// Show `counts`, adding and removing only the rows of spans that came or went and changing
    /// the counts of the rest in place.
    fn set(&self, counts: &Counts) {
        let tree = tree(counts);
        // The spans whose children the tree has asked for, and those it has yet to ask for, which
        // are filled now so the tree finds them full.
        let parents: Vec<String> = tree.keys().cloned().collect();
        for parent in parents.iter().filter(|p| p.is_empty() || p.len() <= 7) {
            let store = self.store(parent);
            let spans: Vec<Span> = (0..store.n_items())
                .filter_map(|i| store.item(i).and_downcast::<Span>())
                .collect();
            let was: Vec<String> = spans.iter().map(Span::key).collect();
            let now = &tree[parent];
            let keys: Vec<&String> = now.iter().map(|(key, _)| key).collect();
            let kept: HashMap<String, &Span> = spans.iter().map(|s| (s.key(), s)).collect();
            for (key, count) in now {
                if let Some(span) = kept.get(key).filter(|s| s.count() != *count) {
                    span.set_count(*count);
                }
            }
            if let Some((at, removed, added)) = changed_span(&was.iter().collect::<Vec<_>>(), &keys)
            {
                let rows: Vec<Span> = (now[at..at + added].iter())
                    .map(|(key, count)| Span::new(key, *count))
                    .collect();
                store.splice(at as u32, removed as u32, &rows);
            }
        }
        // A span that is gone takes its children's store with it.
        let mut stores = self.stores.borrow_mut();
        stores.retain(|key, _| key.is_empty() || tree.contains_key(key));
    }

    /// Whether a span is picked, its `taken:` being the search.
    pub fn picked(&self) -> bool {
        self.selection.selected_item().is_some()
    }

    /// The count the row of span `key` shows, once the tree has it.
    #[cfg(feature = "bench")]
    pub fn count(&self, key: &str) -> Option<u32> {
        let parent = match key.len() {
            7 | 10 => &key[..key.len() - 3],
            _ => "",
        };
        let store = self.stores.borrow().get(parent)?.clone();
        (0..store.n_items())
            .filter_map(|i| store.item(i).and_downcast::<Span>())
            .find(|span| span.key() == key)
            .map(|span| span.count())
    }

    /// Pick the first span, as a click on its row does.
    #[cfg(feature = "bench")]
    pub fn pick_first(&self) {
        self.selection.set_selected(0);
    }

    /// Where the row of span `key` shows in `window`, the middle of its name, and whether it is
    /// open, for `COLIBRI_BENCH_SEARCH`.
    #[cfg(feature = "bench")]
    pub fn row(&self, key: &str, window: &gtk::Widget) -> Option<((f64, f64), bool)> {
        let scroller = self.root.child_by_name("tree")?;
        let view = scroller.downcast::<gtk::ScrolledWindow>().ok()?.child()?;
        let expander = std::iter::successors(view.first_child(), |c| c.next_sibling())
            .filter_map(|row| row.first_child()?.downcast::<gtk::TreeExpander>().ok())
            .find(|e| key_of(e.list_row().map(Cast::upcast)).as_deref() == Some(key))?;
        let bounds = expander.child()?.compute_bounds(window)?;
        let middle = (
            f64::from(bounds.x() + bounds.width() / 2.0),
            f64::from(bounds.y() + bounds.height() / 2.0),
        );
        Some((middle, expander.list_row()?.is_expanded()))
    }

    /// Take the pick away from a span whose search `text` no longer is, as a search typed or an
    /// album picked since.
    pub fn sync(&self, text: &str) {
        let picked = key_of(self.selection.selected_item());
        if picked.is_some_and(|key| format!("taken:{key}") != text.trim()) {
            self.selection.set_selected(gtk::INVALID_LIST_POSITION);
        }
    }
}

/// Each span's children with their counts, by the span's key: the years, then No Date, under
/// `""`, each year's months under the year and each month's days under the month.
fn tree(counts: &Counts) -> HashMap<String, Vec<(String, u32)>> {
    let mut tree: HashMap<String, Vec<(String, u32)>> = HashMap::new();
    let mut add = |parent: String, key: String, count: u32| {
        tree.entry(parent).or_default().push((key, count));
    };
    for (year, count) in counts.years() {
        add(String::new(), format!("{year:04}"), count);
    }
    if counts.undated > 0 {
        add(String::new(), UNDATED.to_string(), counts.undated);
    }
    for ((year, month), count) in counts.months() {
        add(format!("{year:04}"), format!("{year:04}-{month:02}"), count);
    }
    for (day, count) in &counts.days {
        let month = day.format("%Y-%m").to_string();
        add(month, day.format("%Y-%m-%d").to_string(), *count);
    }
    tree.entry(String::new()).or_default();
    tree
}

/// What a row of span `key` says: the year, the month's name, the day of the week and of the
/// month, or No Date, the names in the user's language as GLib gives them, the month's in the
/// form it takes alone (`%OB`).
fn label(key: &str) -> String {
    use chrono::Datelike;
    let named = |day: &str, format: &str| {
        let d = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
        let d = glib::DateTime::from_utc(d.year(), d.month() as i32, d.day() as i32, 0, 0, 0.0);
        Some(d.ok()?.format(format).ok()?.to_string())
    };
    match key.len() {
        _ if key == UNDATED => "No Date".to_string(),
        7 => named(&format!("{key}-01"), "%OB").unwrap_or_else(|| key.to_string()),
        10 => named(key, "%A %-d").unwrap_or_else(|| key.to_string()),
        _ => key.to_string(),
    }
}

/// The span a tree row stands for.
fn key_of(row: Option<glib::Object>) -> Option<String> {
    let row = row.and_downcast::<gtk::TreeListRow>()?;
    Some(row.item().and_downcast::<Span>()?.key())
}

/// The tree's clicks, as the Folders pane's: a press on a row and its release on it open or close
/// a year or a month and pick the row, a row picked already included. The second press of a
/// double click activates the row, as the list would were the first click its own, so a row stays
/// as the first click left it.
fn clicks(selection: &gtk::SingleSelection) -> gtk::GestureClick {
    let click = gtk::GestureClick::builder()
        .button(gtk::gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    // The row a press landed on, which its release opens.
    let pressed: Rc<RefCell<Option<gtk::TreeListRow>>> = Rc::default();
    let on_press = pressed.clone();
    click.connect_pressed(move |gesture, presses, x, y| {
        let Some(view) = gesture.widget().and_downcast::<gtk::ListView>() else {
            return;
        };
        let row = row_at(&view, x, y);
        on_press.replace(row.clone().filter(|_| presses == 1));
        if let Some(row) = row.filter(|_| presses == 2) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let at = row.position().to_variant();
            let _ = view.activate_action("list.activate-item", Some(&at));
        }
    });
    let selection = selection.downgrade();
    click.connect_released(move |gesture, presses, x, y| {
        let Some(row) = pressed.take().filter(|_| presses == 1) else {
            return;
        };
        let (Some(view), Some(selection)) = (
            gesture.widget().and_downcast::<gtk::ListView>(),
            selection.upgrade(),
        ) else {
            return;
        };
        if row_at(&view, x, y).as_ref() == Some(&row) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            row.set_expanded(!row.is_expanded());
            selection.set_selected(row.position());
        }
    });
    click
}

/// The tree row at `x`, `y` in `view`, which the expander around the widget there holds.
fn row_at(view: &gtk::ListView, x: f64, y: f64) -> Option<gtk::TreeListRow> {
    let mut widget = view.pick(x, y, gtk::PickFlags::DEFAULT)?;
    loop {
        match widget.downcast::<gtk::TreeExpander>() {
            Ok(expander) => return expander.list_row(),
            Err(other) => widget = other.parent()?,
        }
    }
}

/// The rows' factory: the span's name and its count in an expander, the count following the span
/// as it changes.
fn factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let name = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let count = gtk::Label::builder()
            .css_classes(["dimmed", "numeric", "caption"])
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&name);
        row.append(&count);
        let expander = gtk::TreeExpander::builder().child(&row).build();
        list_item.set_child(Some(&expander));
        let followed: RefCell<Option<glib::Binding>> = RefCell::default();
        list_item.connect_item_notify(move |list_item| {
            if let Some(binding) = followed.take() {
                binding.unbind();
            }
            let row = list_item.item().and_downcast::<gtk::TreeListRow>();
            expander.set_list_row(row.as_ref());
            let Some(span) = row.and_then(|r| r.item()).and_downcast::<Span>() else {
                return;
            };
            name.set_label(&label(&span.key()));
            let binding = span
                .bind_property("count", &count, "label")
                .transform_to(|_, n: u32| Some(n.to_string()))
                .sync_create()
                .build();
            followed.replace(Some(binding));
        });
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn the_tree_nests_days_in_months_in_years_with_no_date_last() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let counts = Counts {
            days: vec![
                (day(2025, 8, 3), 2),
                (day(2025, 8, 29), 1),
                (day(2026, 1, 1), 4),
            ],
            undated: 3,
        };
        let tree = tree(&counts);
        let pair = |k: &str, n| (k.to_string(), n);
        assert_eq!(
            tree[""],
            [pair("2025", 3), pair("2026", 4), pair("none", 3)]
        );
        assert_eq!(tree["2025"], [pair("2025-08", 3)]);
        assert_eq!(
            tree["2025-08"],
            [pair("2025-08-03", 2), pair("2025-08-29", 1)]
        );
        assert_eq!(
            [
                label("2025"),
                label("2025-08"),
                label("2025-08-03"),
                label("none")
            ],
            ["2025", "August", "Sunday 3", "No Date"]
        );
    }
}
