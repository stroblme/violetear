//! Geotag from GPX: the grid's selection, or every photo it shows, placed where a GPX track was
//! when each was taken (`geotag` in the core).
//!
//! The track is read on a worker, and each change of the clock offset, the time zone, the gap or
//! Replace plans again once the changes pause, the preview saying how many photos match, which do
//! not and why (`plan.rs`), with the track and the matched photos on a small map. Apply writes the places on
//! the window's writer through `Library::geotag`, and the toast's Undo puts back what each photo
//! held before. A scroll over the spin buttons scrolls the dialog and leaves their values be.

mod plan;

#[cfg(feature = "bench")]
pub(crate) use plan::offset_at;
use plan::{Miss, Planned, offset_then, planned, zones};

use crate::item::Item;
use crate::source::Source;
use crate::window::{Window, photos};
use crate::work::{Later, off_thread};
use adw::prelude::*;
use chrono::{DateTime, Duration, Utc};
use gtk::{gio, glib};
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use violetear_core::geotag::{self, Point};
use violetear_core::{Gps, Meta, Photo};

/// How long the changes pause before the preview is planned again.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(200);
/// The small map's least size, and its least width in a dialog too narrow for that.
const MAP_SIZE: (i32, i32) = (520, 200);
const NARROW_MAP: i32 = 300;
/// The narrowest dialog, in pixels, that takes the small map at its width and the clock's row on
/// one line.
const WIDE: f64 = 544.0;
/// The most track points drawn and photos dotted on the small map, which a long track or a
/// large folder thins out evenly.
const DRAWN: usize = 2000;
const DOTS: usize = 500;
/// The most photos the preview lists by name as not placed.
const LISTED: usize = 100;

pub struct Geotag {
    dialog: adw::Dialog,
    apply: gtk::Button,
    file: adw::ActionRow,
    hours: gtk::SpinButton,
    minutes: gtk::SpinButton,
    seconds: gtk::SpinButton,
    zone: adw::ComboRow,
    /// The zones the time zone row offers, by their tzdata names, the system's first.
    zones: Vec<String>,
    gap: adw::SpinRow,
    replace: adw::SwitchRow,
    preview: adw::PreferencesGroup,
    summary: gtk::Label,
    misses: gtk::ListBox,
    map: shumate::SimpleMap,
    /// The photos placed, over the track's line ([`line`]).
    dots: shumate::MarkerLayer,
    items: Vec<Item>,
    track: RefCell<Vec<Point>>,
    planned: RefCell<Option<Planned>>,
    /// Counts the plans asked for, so only the newest lands.
    ticket: Cell<u64>,
    soon: Later,
    window: Weak<Window>,
}

/// Open the dialog on the grid's selection, or on every photo it shows while one or none is
/// selected.
pub fn open(window: &Rc<Window>) {
    open_with(window);
}

/// [`open`], handing the dialog back to a drill.
pub(crate) fn open_with(window: &Rc<Window>) -> Option<Rc<Geotag>> {
    let offered = |l: &Source| l.unoffered("win.geotag").is_none();
    let grid = (window.grid()).filter(|_| window.library().is_some_and(|l| offered(&l)))?;
    if window.window.visible_dialog().is_some() {
        return None;
    }
    let selected = grid.selected();
    // How the description names the photos, one and several. A RAW goes with its JPEG, and the
    // folder takes the photos closed stacks hide, each the grid's item where it holds one.
    let (items, scope) = match selected.len() {
        2.. => (
            window.with_partners(&selected),
            ("selected photo", "selected photos"),
        ),
        _ => {
            let shown = window.with_partners(&grid.items().collect::<Vec<_>>());
            let mut by_rel: HashMap<String, Item> =
                shown.into_iter().map(|i| (i.rel(), i)).collect();
            let items = (grid.photos().into_iter()).map(|photo| {
                by_rel
                    .remove(&photo.rel)
                    .unwrap_or_else(|| Item::new(photo))
            });
            (
                items.collect(),
                ("photo in the folder", "photos in the folder"),
            )
        }
    };
    if items.is_empty() {
        window.toast("No photos to geotag here");
        return None;
    }
    let geotag = Geotag::new(window, items, scope);
    window.geotagging.replace(Some(geotag.clone()));
    let weak = Rc::downgrade(window);
    geotag.dialog.connect_closed(move |_| {
        if let Some(window) = weak.upgrade() {
            window.geotagging.take();
        }
    });
    geotag.dialog.present(Some(&window.window));
    Some(geotag)
}

impl Geotag {
    fn new(window: &Rc<Window>, items: Vec<Item>, (one, several): (&str, &str)) -> Rc<Geotag> {
        let cancel = gtk::Button::with_mnemonic("_Cancel");
        let apply = gtk::Button::builder()
            .label("_Apply")
            .use_underline(true)
            .sensitive(false)
            .css_classes(["suggested-action"])
            .build();
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&apply);

        let n = items.len();
        let track = adw::PreferencesGroup::builder()
            .title("Track")
            .description(match n {
                1 => format!("For the one {one}"),
                n => format!("For the {n} {several}"),
            })
            .build();
        let choose = gtk::Button::builder()
            .label("_Choose…")
            .use_underline(true)
            .valign(gtk::Align::Center)
            .build();
        let file = adw::ActionRow::builder()
            .use_markup(false)
            .title("GPX File")
            .activatable_widget(&choose)
            .build();
        file.add_suffix(&choose);
        track.add(&file);

        let time = adw::PreferencesGroup::builder().title("Time").build();
        let spin = |limit: f64| {
            gtk::SpinButton::builder()
                .adjustment(&gtk::Adjustment::new(0.0, -limit, limit, 1.0, 10.0, 0.0))
                .numeric(true)
                .width_chars(3)
                .valign(gtk::Align::Center)
                .build()
        };
        let (hours, minutes, seconds) = (spin(23.0), spin(59.0), spin(59.0));
        hours.set_tooltip_text(Some("Hours"));
        minutes.set_tooltip_text(Some("Minutes"));
        seconds.set_tooltip_text(Some("Seconds"));
        let clock = adw::ActionRow::builder()
            .title("Camera Clock Ahead By")
            .subtitle("Negative where it ran behind")
            .build();
        let fields = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        fields.set_margin_top(6);
        fields.set_margin_bottom(6);
        for (i, field) in [&hours, &minutes, &seconds].into_iter().enumerate() {
            if i > 0 {
                fields.append(&gtk::Label::new(Some(":")));
            }
            fields.append(field);
        }
        clock.add_suffix(&fields);
        let zones = zones();
        let names: Vec<String> = zones.iter().map(|z| z.replace('_', " ")).collect();
        let zone = adw::ComboRow::builder()
            .title("Time Zone")
            .subtitle("For photos whose EXIF names none")
            .model(&gtk::StringList::new(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .expression(gtk::PropertyExpression::new(
                gtk::StringObject::static_type(),
                gtk::Expression::NONE,
                "string",
            ))
            .enable_search(true)
            .search_match_mode(gtk::StringFilterMatchMode::Substring)
            .build();
        let gap = adw::SpinRow::builder()
            .title("Largest Gap")
            .subtitle("Minutes from the nearest track point")
            .adjustment(&gtk::Adjustment::new(
                geotag::MAX_GAP.num_minutes() as f64,
                1.0,
                240.0,
                1.0,
                10.0,
                0.0,
            ))
            .build();
        let replace = adw::SwitchRow::builder()
            .title("Replace Existing Places")
            .build();
        for row in [
            clock.upcast_ref::<gtk::Widget>(),
            zone.upcast_ref(),
            gap.upcast_ref(),
        ] {
            time.add(row);
        }
        time.add(&replace);

        let preview = adw::PreferencesGroup::builder()
            .title("Preview")
            .visible(false)
            .build();
        let map = crate::map::simple_map();
        map.set_show_zoom_buttons(false);
        if let Some(scale) = map.scale() {
            scale.set_visible(false);
        }
        map.set_size_request(MAP_SIZE.0, MAP_SIZE.1);
        // A preview that fits itself to the track, which a scroll down the dialog and the keyboard
        // pass over, as its line is drawn for that one view.
        map.set_can_target(false);
        map.set_can_focus(false);
        map.set_overflow(gtk::Overflow::Hidden);
        map.add_css_class("card");
        let viewport = map.viewport().expect("a map has a viewport");
        let dots = shumate::MarkerLayer::new_full(&viewport, gtk::SelectionMode::None);
        map.add_overlay_layer(&dots);
        let summary = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .margin_top(12)
            .build();
        let misses = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_top(12)
            .visible(false)
            .build();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&map);
        column.append(&summary);
        column.append(&misses);
        preview.add(&column);

        let page = adw::PreferencesPage::new();
        page.add(&track);
        page.add(&time);
        page.add(&preview);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.set_content(Some(&page));
        let dialog = adw::Dialog::builder()
            .title("Geotag From GPX")
            .content_width(600)
            .content_height(720)
            // The least a dialog with a breakpoint has to name.
            .width_request(NARROW_MAP)
            .height_request(MAP_SIZE.1)
            .child(&view)
            .default_widget(&apply)
            .build();
        // Narrower, the map gives way and the spin buttons stand upright, as GNOME Clocks has them.
        let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            WIDE - 1.0,
            adw::LengthUnit::Px,
        ));
        narrow.add_setter(&map, "width-request", Some(&NARROW_MAP.to_value()));
        for field in [&hours, &minutes, &seconds] {
            let upright = gtk::Orientation::Vertical.to_value();
            narrow.add_setter(field, "orientation", Some(&upright));
        }
        dialog.add_breakpoint(narrow);

        let geotag = Rc::new(Geotag {
            dialog,
            apply,
            file,
            hours,
            minutes,
            seconds,
            zone,
            zones,
            gap,
            replace,
            preview,
            summary,
            misses,
            map,
            dots,
            items,
            track: RefCell::default(),
            planned: RefCell::default(),
            ticket: Cell::new(0),
            soon: Later::default(),
            window: Rc::downgrade(window),
        });
        let dialog = geotag.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        let weak = Rc::downgrade(&geotag);
        choose.connect_clicked(move |_| {
            if let Some(geotag) = weak.upgrade() {
                geotag.choose();
            }
        });
        let weak = Rc::downgrade(&geotag);
        geotag.apply.connect_clicked(move |_| {
            if let Some(geotag) = weak.upgrade() {
                geotag.confirm();
            }
        });
        let replan = {
            let weak = Rc::downgrade(&geotag);
            move || {
                if let Some(geotag) = weak.upgrade() {
                    geotag.replan_soon();
                }
            }
        };
        for spin in [&geotag.hours, &geotag.minutes, &geotag.seconds] {
            let replan = replan.clone();
            spin.connect_value_changed(move |_| replan());
            crate::sidebar::pass_scroll(spin);
        }
        if let Some(spin) = spin_in(geotag.gap.upcast_ref()) {
            crate::sidebar::pass_scroll(&spin);
        }
        let again = replan.clone();
        geotag.gap.connect_value_notify(move |_| again());
        let again = replan.clone();
        geotag.zone.connect_selected_notify(move |_| again());
        geotag.replace.connect_active_notify(move |_| replan());
        // The line and the dots are drawn for one view of the map.
        let weak = Rc::downgrade(&geotag);
        geotag.map.connect_width_request_notify(move |_| {
            if let Some(geotag) = weak.upgrade() {
                geotag.fit();
                geotag.replan();
            }
        });
        geotag
    }

    /// Ask for a GPX file and read it.
    fn choose(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("GPX Tracks"));
        filter.add_pattern("*.gpx");
        filter.add_pattern("*.GPX");
        filter.add_mime_type("application/gpx+xml");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let weak = Rc::downgrade(self);
        gtk::FileDialog::builder()
            .title("Choose a GPX Track")
            .filters(&filters)
            .build()
            .open(
                self.window.upgrade().map(|w| w.window.clone()).as_ref(),
                gio::Cancellable::NONE,
                // Dismissing the chooser answers an error, which changes nothing.
                move |picked| {
                    if let (Some(geotag), Some(path)) =
                        (weak.upgrade(), picked.ok().and_then(|f| f.path()))
                    {
                        geotag.load(path);
                    }
                },
            );
    }

    /// Read the track at `path` on a worker, show it and plan the photos by it.
    pub(crate) fn load(self: &Rc<Self>, path: PathBuf) {
        let name = crate::window::name_of(&path);
        self.file.set_title(&name);
        self.file.set_subtitle("Reading…");
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = off_thread("gpx", move || {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| violetear_core::Error::io(path.display(), e))?;
                geotag::parse(&text)
            })
            .await;
            let Some(geotag) = weak.upgrade() else {
                return;
            };
            match read {
                Some(Ok(track)) if !track.is_empty() => geotag.show_track(track),
                Some(Ok(_)) => geotag.refuse("It holds no timed track points"),
                Some(Err(e)) => geotag.refuse(&e.to_string()),
                None => geotag.refuse("Its reader stopped"),
            }
        });
    }

    /// Say why the file chosen holds no track.
    fn refuse(&self, why: &str) {
        self.file.set_subtitle(why);
        self.track.borrow_mut().clear();
        // A plan on its way by the track before never lands.
        self.ticket.set(self.ticket.get() + 1);
        self.planned.take();
        self.preview.set_visible(false);
        self.apply.set_sensitive(false);
    }

    /// Take `track` in: its span and points under the file's name, the largest gap its spacing
    /// gives, its line on the small map, and a plan by it.
    fn show_track(self: &Rc<Self>, track: Vec<Point>) {
        let (first, last) = (track[0].time, track[track.len() - 1].time);
        let zone = self.time_zone();
        let at = |t: DateTime<Utc>| {
            let local = t.with_timezone(&offset_then(&zone, t));
            local.format("%-d %B %Y, %H:%M").to_string()
        };
        let points = match track.len() {
            1 => "1 point".to_string(),
            n => format!("{n} points"),
        };
        self.file
            .set_subtitle(&format!("{} to {}, {points}", at(first), at(last)));
        // The track's own default, which a sparse logger raises.
        let gap = geotag::gap(&track).num_seconds() as f64 / 60.0;
        self.gap
            .set_value(gap.ceil().min(self.gap.adjustment().upper()));
        self.track.replace(track);
        self.fit();
        self.preview.set_visible(true);
        self.replan();
    }

    /// Have the small map show the whole track.
    fn fit(&self) {
        let (width, height) = self.map.size_request();
        let track = self.track.borrow();
        let places: Vec<(f64, f64)> = track.iter().map(|p| (p.gps.lat, p.gps.lon)).collect();
        let fitted = crate::map::fit(&places, width.into(), height.into(), crate::map::CLOSE);
        if let Some((lat, lon, zoom)) = fitted {
            crate::map::jump(&self.map, lat, lon, zoom);
        }
    }

    /// The time zone picked.
    fn time_zone(&self) -> glib::TimeZone {
        let name = self.zones.get(self.zone.selected() as usize);
        name.and_then(|name| glib::TimeZone::from_identifier(Some(name)))
            .unwrap_or_else(glib::TimeZone::local)
    }

    /// How far the camera's clock ran ahead.
    fn offset(&self) -> Duration {
        let value = |spin: &gtk::SpinButton| i64::from(spin.value_as_int());
        Duration::seconds(
            value(&self.hours) * 3600 + value(&self.minutes) * 60 + value(&self.seconds),
        )
    }

    /// Plan again once the changes pause for [`SETTLE`], Apply waiting for it.
    fn replan_soon(self: &Rc<Self>) {
        self.apply.set_sensitive(false);
        let weak = Rc::downgrade(self);
        self.soon.after(SETTLE, move || {
            if let Some(geotag) = weak.upgrade() {
                geotag.replan();
            }
        });
    }

    /// Plan the photos by the track on a worker and show the newest plan as it lands.
    fn replan(self: &Rc<Self>) {
        let track = self.track.borrow().clone();
        if track.is_empty() {
            return;
        }
        self.planned.take();
        self.apply.set_sensitive(false);
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let photos: Vec<Photo> = self.items.iter().map(|i| i.photo().clone()).collect();
        let (zone, offset, replace) = (self.time_zone(), self.offset(), self.replace.is_active());
        let gap = Duration::minutes(self.gap.value().round() as i64);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let planned = off_thread("geotag", move || {
                planned(&photos, &track, &zone, offset, gap, replace)
            })
            .await;
            if let (Some(geotag), Some(planned)) =
                (weak.upgrade().filter(|g| g.ticket.get() == ticket), planned)
            {
                geotag.show(planned);
            }
        });
    }

    /// Show `planned`: how many photos it places and why the others stay, with the photos placed
    /// as dots on the track's line on the small map.
    fn show(&self, planned: Planned) {
        let mut lines = vec![match planned.placed.len() {
            0 => "No photo will be placed".to_string(),
            n => format!("{} will be placed", photos(n)),
        }];
        for miss in [Miss::Placed, Miss::Outside, Miss::Gap, Miss::Undated] {
            let n = planned.misses.iter().filter(|(_, m)| *m == miss).count();
            if n > 0 {
                lines.push(format!("{}: {}", miss.said(), photos(n).to_lowercase()));
            }
        }
        self.summary.set_label(&lines.join("\n"));
        while let Some(row) = self.misses.first_child() {
            self.misses.remove(&row);
        }
        for (rel, miss) in planned.misses.iter().take(LISTED) {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(
                    rel.rsplit('/').next().unwrap_or(rel),
                ))
                .subtitle(miss.said())
                .build();
            self.misses.append(&row);
        }
        if planned.misses.len() > LISTED {
            let more = adw::ActionRow::builder()
                .title(format!("And {} more", planned.misses.len() - LISTED))
                .css_classes(["dimmed"])
                .build();
            self.misses.append(&more);
        }
        self.misses.set_visible(!planned.misses.is_empty());
        self.dots.remove_all();
        let placed = &planned.placed;
        let viewport = self.map.viewport().expect("a map has a viewport");
        let (lat, lon) = (viewport.latitude(), viewport.longitude());
        let places: Vec<(f64, f64)> = (self.track.borrow().iter())
            .map(|p| (p.gps.lat, p.gps.lon))
            .collect();
        // One marker on the preview's middle, as libshumate's path layer ends at the antimeridian.
        let course = course(&places, (lat, lon), viewport.zoom_level());
        let marker = shumate::Marker::builder()
            .child(&line(course, self.map.size_request()))
            .latitude(lat)
            .longitude(lon)
            .can_target(false)
            .build();
        self.dots.add_marker(&marker);
        let (middle, _) = crate::map::world(lat, lon);
        for gps in placed.iter().step_by(placed.len().div_ceil(DOTS).max(1)) {
            let dot = gtk::Box::builder()
                .width_request(10)
                .height_request(10)
                .css_classes(["violetear-place-dot"])
                .build();
            let marker = shumate::Marker::builder()
                .child(&dot)
                .can_target(false)
                .build();
            // On the copy of the world nearest the preview's middle, past the antimeridian too.
            let (x, y) = crate::map::world(gps.lat, gps.lon);
            crate::map::stand(&marker, &viewport, (crate::map::across(x, middle), y));
            self.dots.add_marker(&marker);
        }
        self.apply.set_sensitive(!planned.placed.is_empty());
        self.planned.replace(Some(planned));
    }

    /// Write the places of the plan shown on the window's writer, then close and say how many
    /// photos it placed, with Undo. The plan is taken, so a second press meanwhile writes nothing.
    pub(crate) fn confirm(self: &Rc<Self>) {
        let planned = self.planned.take().filter(|p| !p.placed.is_empty());
        let (Some(planned), Some(window)) = (planned, self.window.upgrade()) else {
            return;
        };
        let Some(library) = window.library() else {
            return;
        };
        self.apply.set_sensitive(false);
        self.dialog.set_can_close(false);
        if let Some(content) = self.dialog.child() {
            content.set_sensitive(false);
        }
        let replace = self.replace.is_active();
        let plan = planned.plan.clone();
        // As the window holds them, so a library elsewhere writes what changed from that.
        let held: Vec<Photo> = (self.items.iter())
            .map(|item| Photo {
                meta: item.meta(),
                ..item.photo().clone()
            })
            .collect();
        // A query asked before the places land would give the photos back without them, as a
        // culling write keeps its photos from it.
        for item in &self.items {
            item.writing();
        }
        let (weak, items) = (Rc::downgrade(self), self.items.clone());
        let busy = window.busy.start();
        let written = (window.writes).run(move || library.geotag(&plan, &held, replace));
        glib::spawn_future_local(async move {
            let written = written.await;
            drop(busy);
            let ticket = window.grid().map_or(0, |g| g.ticket());
            for item in &items {
                item.landed(ticket);
            }
            let Some(geotag) = weak.upgrade() else {
                return;
            };
            geotag.dialog.set_can_close(true);
            geotag.dialog.close();
            match written {
                Some(Ok((written, failed))) if written.is_empty() && !failed.is_empty() => {
                    window.toast(&format!("Cannot geotag the photos: {}", failed[0].1));
                }
                Some(Err(e)) => window.toast(&format!("Cannot geotag the photos: {e}")),
                Some(Ok((written, failed))) => {
                    geotag.placed(&window, &planned.plan, &written, &failed)
                }
                None => window.toast("Cannot geotag the photos: its writer stopped"),
            }
        });
    }

    /// Give the photos at `written` the places `plan` gave them at once, as Undo writes what
    /// changed from what an item holds, and say so with Undo, and how many of the photos `failed`
    /// and why the first did.
    fn placed(
        &self,
        window: &Rc<Window>,
        plan: &[(String, Option<Gps>)],
        written: &[String],
        failed: &[(String, violetear_api::Error)],
    ) {
        let wrote: HashSet<&str> = written.iter().map(String::as_str).collect();
        let (mut before, mut after) = (Vec::new(), Vec::new());
        // The plan holds the photos of the items in their order.
        let planned = self.items.iter().zip(plan);
        for (item, (_, gps)) in planned.filter(|(_, (rel, _))| wrote.contains(rel.as_str())) {
            let meta = item.meta();
            before.push((item.clone(), meta.clone()));
            item.set_meta(Meta { gps: *gps, ..meta });
            after.push((item.clone(), item.meta()));
        }
        window.refresh_soon();
        #[cfg(feature = "bench")]
        crate::bench::geotagged(written, &before, failed.len());
        let step = window.record(
            move |window| undo(window, &before),
            move |window| undo(window, &after),
        );
        let said = match failed {
            [] => format!("Placed {}", photos(written.len())),
            [(_, why), ..] => format!(
                "Placed {}, {} could not be: {why}",
                photos(written.len()),
                failed.len()
            ),
        };
        window.toast_undo(&said, step);
    }

    /// The plan shown, as photos placed and photos not, for the geotag drill.
    #[cfg(feature = "bench")]
    pub fn counts(&self) -> Option<(usize, usize)> {
        let planned = self.planned.borrow();
        planned
            .as_ref()
            .map(|p| (p.placed.len(), p.plan.len() - p.placed.len()))
    }

    /// The clock's hours and the largest gap's spin buttons, for the geotag drill.
    #[cfg(feature = "bench")]
    pub fn spins(&self) -> Vec<gtk::SpinButton> {
        let gap = spin_in(self.gap.upcast_ref());
        [Some(self.hours.clone()), gap]
            .into_iter()
            .flatten()
            .collect()
    }

    /// Whether the small map shows the track's line, for the geotag drill.
    #[cfg(feature = "bench")]
    pub fn draws_line(&self) -> bool {
        (self.dots.first_child()).is_some_and(|line| line.is_mapped())
    }

    /// The last photo the plan shown places, for the geotag drill.
    #[cfg(feature = "bench")]
    pub fn last_placed(&self) -> Option<String> {
        let planned = self.planned.borrow();
        let planned = planned.as_ref()?;
        let missed: HashSet<&str> = planned.misses.iter().map(|(r, _)| r.as_str()).collect();
        let mut placed = (planned.plan.iter().rev())
            .filter(|(rel, gps)| gps.is_some() && !missed.contains(rel.as_str()));
        placed.next().map(|(rel, _)| rel.clone())
    }
}

/// Give each photo the place `places` holds for it, the one it held before a geotag as the
/// toast's Undo does, or the geotag's again as a redo does, as no step of the window's history.
pub fn undo(window: &Rc<Window>, places: &[(Item, Meta)]) {
    let metas = places.iter().map(|(item, old)| {
        let meta = Meta {
            gps: old.gps,
            ..item.meta()
        };
        (item.clone(), meta)
    });
    crate::cull::store(window, metas.collect());
}

/// The first spin button in `widget`, itself included, as an `AdwSpinRow` keeps its own inside.
fn spin_in(widget: &gtk::Widget) -> Option<gtk::SpinButton> {
    if let Some(spin) = widget.downcast_ref::<gtk::SpinButton>() {
        return Some(spin.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(spin) = spin_in(&widget) {
            return Some(spin);
        }
        child = widget.next_sibling();
    }
    None
}

/// Where a preview at `zoom` with `middle` in its middle draws `places`, in pixels from there, each
/// on the copy of the world nearest it, past the antimeridian too.
fn course(places: &[(f64, f64)], middle: (f64, f64), zoom: f64) -> Vec<(f64, f64)> {
    let (mx, my) = crate::map::world(middle.0, middle.1);
    let scale = 2f64.powf(zoom);
    (places.iter().step_by(places.len().div_ceil(DRAWN).max(1)))
        .map(|&(lat, lon)| crate::map::world(lat, lon))
        .map(|(x, y)| ((crate::map::across(x, mx) - mx) * scale, (y - my) * scale))
        .collect()
}

/// The line through `points`, in pixels from the middle of the area it is drawn on, which is just
/// short of `size`, the least the preview has, as libshumate hides a marker as tall or as wide as
/// its map.
fn line(points: Vec<(f64, f64)>, (width, height): (i32, i32)) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(width - 2)
        .content_height(height - 2)
        .build();
    area.set_draw_func(move |_, cr, w, h| {
        cr.set_source_color(&adw::StyleManager::default().accent_color_rgba());
        cr.set_line_width(3.0);
        for (x, y) in &points {
            cr.line_to(f64::from(w) / 2.0 + x, f64::from(h) / 2.0 + y);
        }
        // An error stays in the context, whose owner reads it.
        let _ = cr.stroke();
    });
    area
}

/// The dots' CSS: a disc in the accent colour with a white rim.
pub fn css() -> &'static str {
    ".violetear-place-dot { border-radius: 99px; background-color: var(--accent-bg-color); \
       border: 2px solid white; box-shadow: 0 1px 2px alpha(black, 0.4); }"
}

#[cfg(test)]
mod tests {
    /// A track across the antimeridian stays on the preview, from its west to its east.
    #[test]
    fn a_track_across_the_antimeridian_is_drawn_the_short_way() {
        let track = [
            (-17.0, 179.0),
            (-17.5, 179.9),
            (-17.5, -179.9),
            (-18.0, -179.0),
        ];
        let (lat, lon, zoom) = crate::map::fit(&track, 520.0, 200.0, crate::map::CLOSE).unwrap();
        let xs = super::course(&track, (lat, lon), zoom)
            .into_iter()
            .map(|p| p.0);
        assert!(xs.clone().is_sorted() && xs.clone().all(|x| x.abs() < 260.0));
        assert!((xs.sum::<f64>()).abs() < 1.0);
        assert!(super::course(&[], (lat, lon), zoom).is_empty());
    }
}
