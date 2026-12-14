//! Geotag from GPX: the grid's selection, or every photo it shows, placed where a GPX track was
//! when each was taken (`geotag` in the core).
//!
//! The track is read on a worker, and each change of the clock offset, the time zone, the gap or
//! Replace plans again once the changes pause, the preview saying how many photos match, which do
//! not and why, with the track and the matched photos on a small map. Apply writes the places on
//! the window's writer through `Library::geotag`, and the toast's Undo puts back what each photo
//! held before.

use crate::item::Item;
use crate::toasts::Toast;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use colibri_core::geotag::{self, Point};
use colibri_core::{Gps, Meta, Photo};
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// How long the changes pause before the preview is planned again.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(200);
/// The small map's size.
const MAP_SIZE: (i32, i32) = (520, 200);
/// The most track points drawn and photos dotted on the small map, which a long track or a
/// large folder thins out evenly.
const DRAWN: usize = 2000;
const DOTS: usize = 500;
/// The most photos the preview lists by name as not placed.
const LISTED: usize = 100;

/// The UTC offsets in use somewhere, in minutes, which the time zone row offers.
const ZONES: [i32; 38] = [
    -720, -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -120, -60, 0, 60, 120,
    180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 600, 630, 660, 720, 765,
    780, 840,
];

/// Why a photo is not placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    /// It has a place already, which stays without Replace.
    Placed,
    Undated,
    /// It was taken before the track starts or after it ends.
    Outside,
    /// It falls in a pause of the track longer than the gap.
    Gap,
}

impl Miss {
    fn said(self) -> &'static str {
        match self {
            Miss::Placed => "Has a place already",
            Miss::Undated => "Has no capture time",
            Miss::Outside => "Taken outside the track",
            Miss::Gap => "Taken in a gap of the track",
        }
    }
}

/// A plan and what the preview makes of it.
struct Planned {
    plan: Vec<(String, Option<Gps>)>,
    /// What each photo not written misses, in the photos' order.
    misses: Vec<(String, Miss)>,
    /// How many photos Apply writes.
    placed: usize,
}

pub struct Geotag {
    dialog: adw::Dialog,
    apply: gtk::Button,
    file: adw::ActionRow,
    hours: gtk::SpinButton,
    minutes: gtk::SpinButton,
    seconds: gtk::SpinButton,
    zone: adw::ComboRow,
    gap: adw::SpinRow,
    replace: adw::SwitchRow,
    preview: adw::PreferencesGroup,
    summary: gtk::Label,
    misses: gtk::ListBox,
    map: shumate::SimpleMap,
    path: shumate::PathLayer,
    dots: shumate::MarkerLayer,
    items: Vec<Item>,
    track: RefCell<Vec<Point>>,
    planned: RefCell<Option<Planned>>,
    /// Counts the plans asked for, so only the newest lands.
    ticket: Cell<u64>,
    soon: RefCell<Option<glib::SourceId>>,
    window: Weak<Window>,
}

/// Open the dialog on the grid's selection, or on every photo it shows while one or none is
/// selected.
pub fn open(window: &Rc<Window>) {
    open_with(window, true);
}

/// [`open`] with or without the small map's tiles, which a drill leaves out.
pub(crate) fn open_with(window: &Rc<Window>, tiles: bool) -> Option<Rc<Geotag>> {
    let grid = window.grid().filter(|_| window.library().is_some())?;
    if window.window.visible_dialog().is_some() {
        return None;
    }
    let selected = grid.selected();
    let (items, scope) = match selected.len() {
        2.. => (selected, "selected photo"),
        _ => (grid.items().collect(), "photo shown"),
    };
    if items.is_empty() {
        window.toast("There are no photos to geotag here");
        return None;
    }
    let geotag = Geotag::new(window, items, scope, tiles);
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
    fn new(window: &Rc<Window>, items: Vec<Item>, scope: &str, tiles: bool) -> Rc<Geotag> {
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
                1 => format!("Places the one {scope} where the track was when it was taken"),
                n => format!("Places the {n} {scope}s where the track was when each was taken"),
            })
            .build();
        let choose = gtk::Button::builder()
            .label("_Choose…")
            .use_underline(true)
            .valign(gtk::Align::Center)
            .build();
        let file = adw::ActionRow::builder()
            .title("GPX File")
            .subtitle("No track chosen")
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
            .subtitle("Hours, minutes and seconds, negative where it ran behind")
            .build();
        let fields = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        for (i, field) in [&hours, &minutes, &seconds].into_iter().enumerate() {
            if i > 0 {
                fields.append(&gtk::Label::new(Some(":")));
            }
            fields.append(field);
        }
        clock.add_suffix(&fields);
        let names: Vec<String> = ZONES.iter().map(|&m| zone_name(m)).collect();
        let zone = adw::ComboRow::builder()
            .title("Time Zone")
            .subtitle("For photos whose EXIF names none")
            .model(&gtk::StringList::new(
                &names.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .selected(nearest_zone(local_offset(Utc::now())))
            .build();
        let gap = adw::SpinRow::builder()
            .title("Largest Gap")
            .subtitle("Minutes a photo may lie from the track’s points")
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
        let map = crate::map::simple_map(tiles);
        map.set_show_zoom_buttons(false);
        if let Some(scale) = map.scale() {
            scale.set_visible(false);
        }
        map.set_size_request(MAP_SIZE.0, MAP_SIZE.1);
        map.set_overflow(gtk::Overflow::Hidden);
        map.add_css_class("card");
        let viewport = map.viewport().expect("a map has a viewport");
        let path = shumate::PathLayer::new(&viewport);
        path.set_stroke_width(3.0);
        path.set_stroke_color(Some(&adw::StyleManager::default().accent_color_rgba()));
        let dots = shumate::MarkerLayer::new_full(&viewport, gtk::SelectionMode::None);
        map.add_overlay_layer(&path);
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
            .child(&view)
            .default_widget(&apply)
            .build();

        let geotag = Rc::new(Geotag {
            dialog,
            apply,
            file,
            hours,
            minutes,
            seconds,
            zone,
            gap,
            replace,
            preview,
            summary,
            misses,
            map,
            path,
            dots,
            items,
            track: RefCell::default(),
            planned: RefCell::default(),
            ticket: Cell::new(0),
            soon: RefCell::default(),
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
        }
        let again = replan.clone();
        geotag.gap.connect_value_notify(move |_| again());
        let again = replan.clone();
        geotag.zone.connect_selected_notify(move |_| again());
        geotag.replace.connect_active_notify(move |_| replan());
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
                    .map_err(|e| colibri_core::Error::io(path.display(), e))?;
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
        self.planned.take();
        self.preview.set_visible(false);
        self.apply.set_sensitive(false);
    }

    /// Take `track` in: its span and points under the file's name, the zone the system had when
    /// it began, its line on the small map, and a plan by it.
    fn show_track(self: &Rc<Self>, track: Vec<Point>) {
        let (first, last) = (track[0].time, track[track.len() - 1].time);
        self.zone.set_selected(nearest_zone(local_offset(first)));
        let zone = self.zone_offset();
        let at = |t: DateTime<Utc>| {
            let local = t.with_timezone(&zone);
            local.format("%-d %B %Y, %H:%M").to_string()
        };
        let points = match track.len() {
            1 => "1 point".to_string(),
            n => format!("{n} points"),
        };
        self.file
            .set_subtitle(&format!("{} to {}, {points}", at(first), at(last)));
        self.path.remove_all();
        let step = track.len().div_ceil(DRAWN);
        for point in track.iter().step_by(step) {
            let node = shumate::Coordinate::new_full(point.gps.lat, point.gps.lon);
            self.path.add_node(&node);
        }
        let places: Vec<(f64, f64)> = track.iter().map(|p| (p.gps.lat, p.gps.lon)).collect();
        let size = (f64::from(MAP_SIZE.0), f64::from(MAP_SIZE.1));
        if let (Some((lat, lon, zoom)), Some(viewport), Some(inner)) = (
            crate::map::fit(&places, size.0, size.1, crate::map::CLOSE),
            self.map.viewport(),
            self.map.map(),
        ) {
            viewport.set_zoom_level(zoom);
            inner.center_on(lat, lon);
        }
        self.track.replace(track);
        self.preview.set_visible(true);
        self.replan();
    }

    /// The time zone picked.
    fn zone_offset(&self) -> FixedOffset {
        let minutes = ZONES[(self.zone.selected() as usize).min(ZONES.len() - 1)];
        FixedOffset::east_opt(minutes * 60).expect("a zone within a day")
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
        if let Some(id) = self.soon.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(geotag) = weak.upgrade() {
                geotag.soon.take();
                geotag.replan();
            }
        });
        self.soon.replace(Some(id));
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
        let (zone, offset, replace) = (self.zone_offset(), self.offset(), self.replace.is_active());
        let gap = Duration::minutes(self.gap.value().round() as i64);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let planned = off_thread("geotag", move || {
                planned(&photos, &track, zone, offset, gap, replace)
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
    /// as dots on the small map.
    fn show(&self, planned: Planned) {
        let count = |n: usize| match n {
            1 => "1 photo".to_string(),
            n => format!("{n} photos"),
        };
        let mut lines = vec![match planned.placed {
            0 => "No photo will be placed".to_string(),
            n => format!("{} will be placed", count(n)),
        }];
        for miss in [Miss::Placed, Miss::Outside, Miss::Gap, Miss::Undated] {
            let n = planned.misses.iter().filter(|(_, m)| *m == miss).count();
            if n > 0 {
                lines.push(format!("{}: {}", miss.said(), count(n).to_lowercase()));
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
        let placed: Vec<&Gps> = (planned.plan.iter())
            .filter(|(rel, _)| !planned.misses.iter().any(|(r, _)| r == rel))
            .filter_map(|(_, gps)| gps.as_ref())
            .collect();
        for gps in placed.iter().step_by(placed.len().div_ceil(DOTS).max(1)) {
            let dot = gtk::Box::builder()
                .width_request(10)
                .height_request(10)
                .css_classes(["colibri-place-dot"])
                .build();
            let marker = shumate::Marker::builder()
                .child(&dot)
                .latitude(gps.lat)
                .longitude(gps.lon)
                .can_target(false)
                .build();
            self.dots.add_marker(&marker);
        }
        self.apply.set_sensitive(planned.placed > 0);
        self.planned.replace(Some(planned));
    }

    /// Write the places of the plan shown on the window's writer, then close and say how many
    /// photos it placed, with Undo. The plan is taken, so a second press meanwhile writes nothing.
    pub(crate) fn confirm(self: &Rc<Self>) {
        let planned = self.planned.take().filter(|p| p.placed > 0);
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
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let written = window
                .writes
                .run(move || library.geotag(&plan, replace))
                .await;
            let Some(geotag) = weak.upgrade() else {
                return;
            };
            geotag.dialog.set_can_close(true);
            geotag.dialog.close();
            match written {
                Some(Ok(written)) => geotag.placed(&window, &planned.plan, &written),
                Some(Err(e)) => window.toast(&format!("Cannot geotag the photos: {e}")),
                None => window.toast("Cannot geotag the photos: its writer stopped"),
            }
        });
    }

    /// Give the photos at `written` the places `plan` gave them at once, since every later
    /// metadata edit writes a photo's whole sidecar, and say so with Undo.
    fn placed(&self, window: &Rc<Window>, plan: &[(String, Option<Gps>)], written: &[String]) {
        let mut before = Vec::new();
        for (rel, gps) in plan.iter().filter(|(rel, _)| written.contains(rel)) {
            if let Some(item) = self.items.iter().find(|i| i.rel() == *rel) {
                let meta = item.meta();
                before.push((item.clone(), meta.clone()));
                item.set_meta(Meta { gps: *gps, ..meta });
            }
        }
        window.refresh_soon();
        #[cfg(feature = "bench")]
        crate::bench::geotagged(written.len());
        let weak = Rc::downgrade(window);
        let said = match written.len() {
            1 => "Placed 1 photo".to_string(),
            n => format!("Placed {n} photos"),
        };
        let toast = Toast::new(&said).button("_Undo", move || {
            if let Some(window) = weak.upgrade() {
                undo(&window, &before);
            }
        });
        window.toasts.add(toast);
    }

    /// The plan shown, as photos placed and photos not, for the geotag drill.
    #[cfg(feature = "bench")]
    pub fn counts(&self) -> Option<(usize, usize)> {
        let planned = self.planned.borrow();
        planned
            .as_ref()
            .map(|p| (p.placed, p.plan.len() - p.placed))
    }

    /// Pick the time zone `minutes` east of UTC, as the geotag drill does.
    #[cfg(feature = "bench")]
    pub fn set_zone(&self, minutes: i32) {
        if let Some(at) = ZONES.iter().position(|&m| m == minutes) {
            self.zone.set_selected(at as u32);
        }
    }
}

/// Give each photo back the place it held before a geotag, as the toast's Undo does.
pub fn undo(window: &Rc<Window>, before: &[(Item, Meta)]) {
    let metas = before.iter().map(|(item, old)| {
        let meta = Meta {
            gps: old.gps,
            ..item.meta()
        };
        (item.clone(), meta)
    });
    crate::cull::write(window, metas.collect());
}

/// The plan of `photos` by `track` and what the preview says of it: which photos Apply writes,
/// as `Library::geotag` chooses them, and why each of the others is left.
fn planned(
    photos: &[Photo],
    track: &[Point],
    zone: FixedOffset,
    offset: Duration,
    gap: Duration,
    replace: bool,
) -> Planned {
    let plan = geotag::plan(photos, track, zone, offset, gap);
    let (first, last) = (track[0].time - gap, track[track.len() - 1].time + gap);
    let misses: Vec<(String, Miss)> = (photos.iter().zip(&plan))
        .filter_map(|(photo, (rel, gps))| {
            let miss = match (gps, geotag::taken_utc(photo, zone, offset)) {
                (Some(_), _) if photo.exif.gps.is_some() && !replace => Miss::Placed,
                (Some(_), _) => return None,
                (None, None) => Miss::Undated,
                (None, Some(at)) if at < first || at > last => Miss::Outside,
                (None, Some(_)) => Miss::Gap,
            };
            Some((rel.clone(), miss))
        })
        .collect();
    let placed = plan.iter().filter(|(_, gps)| gps.is_some()).count()
        - misses.iter().filter(|(_, m)| *m == Miss::Placed).count();
    Planned {
        plan,
        misses,
        placed,
    }
}

/// The system's offset from UTC at `at`, in minutes, which changes with daylight saving time.
fn local_offset(at: DateTime<Utc>) -> i32 {
    glib::DateTime::from_unix_local(at.timestamp())
        .map_or(0, |t| (t.utc_offset().as_seconds() / 60) as i32)
}

/// Where among [`ZONES`] the offset nearest `minutes` is.
fn nearest_zone(minutes: i32) -> u32 {
    (ZONES.iter().enumerate())
        .min_by_key(|(_, m)| (*m - minutes).abs())
        .map_or(0, |(at, _)| at as u32)
}

/// A UTC offset as the time zone row names it, `UTC+05:30`.
fn zone_name(minutes: i32) -> String {
    let sign = if minutes < 0 { '−' } else { '+' };
    let m = minutes.abs();
    format!("UTC{sign}{:02}:{:02}", m / 60, m % 60)
}

/// The dots' CSS: a disc in the accent colour with a white rim.
pub fn css() -> &'static str {
    ".colibri-place-dot { border-radius: 99px; background-color: var(--accent-bg-color); \
       border: 2px solid white; box-shadow: 0 1px 2px alpha(black, 0.4); }"
}

#[cfg(test)]
mod tests {
    use super::*;
    use colibri_core::{Exif, Kind};

    fn photo(rel: &str, minute: Option<u32>, placed: bool) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Exif {
                taken: minute.map(|m| {
                    chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
                        .unwrap()
                        .and_hms_opt(15, m, 0)
                        .unwrap()
                }),
                gps: placed.then_some((1.0, 2.0)),
                ..Exif::default()
            },
            meta: Meta::default(),
        }
    }

    /// Points every minute from 15:00 to 15:10 UTC, and again from 15:40 to 15:50.
    fn track() -> Vec<Point> {
        let at = |m: u32| {
            chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
                .unwrap()
                .and_hms_opt(15, m, 0)
                .unwrap()
                .and_utc()
        };
        (0..=10)
            .chain(40..=50)
            .map(|m| Point {
                time: at(m),
                gps: Gps {
                    lat: 47.0 + f64::from(m) / 1000.0,
                    lon: 8.0,
                    ele: None,
                },
            })
            .collect()
    }

    #[test]
    fn the_preview_says_why_each_photo_is_left() {
        let photos = [
            photo("in.jpg", Some(5), false),
            photo("placed.jpg", Some(6), true),
            photo("gap.jpg", Some(25), false),
            photo("after.jpg", Some(59), false),
            photo("undated.jpg", None, false),
        ];
        let utc = FixedOffset::east_opt(0).unwrap();
        let gap = Duration::minutes(5);
        let planned = planned(&photos, &track(), utc, Duration::zero(), gap, false);
        assert_eq!(planned.placed, 1);
        let misses: Vec<(&str, Miss)> = (planned.misses.iter())
            .map(|(rel, miss)| (rel.as_str(), *miss))
            .collect();
        assert_eq!(
            misses,
            [
                ("placed.jpg", Miss::Placed),
                ("gap.jpg", Miss::Gap),
                ("after.jpg", Miss::Outside),
                ("undated.jpg", Miss::Undated),
            ]
        );
        let replaced = planned_with_replace(&photos);
        assert_eq!(replaced.placed, 2);
    }

    fn planned_with_replace(photos: &[Photo]) -> Planned {
        let utc = FixedOffset::east_opt(0).unwrap();
        planned(
            photos,
            &track(),
            utc,
            Duration::zero(),
            Duration::minutes(5),
            true,
        )
    }

    #[test]
    fn zones_are_named_and_the_nearest_is_found() {
        assert_eq!(zone_name(-210), "UTC−03:30");
        assert_eq!(zone_name(345), "UTC+05:45");
        assert_eq!(ZONES[nearest_zone(61) as usize], 60);
        assert_eq!(ZONES[nearest_zone(0) as usize], 0);
    }
}
