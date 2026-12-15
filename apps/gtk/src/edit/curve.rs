//! The curve editor: the master curve or a channel's over its histogram, drawn as the engine's
//! own spline (`Curve::samples`).
//!
//! A press on a point drags it and a press elsewhere adds one there, a double-click on a point
//! or a drag off the editor removes it, and the end points stay the curve's ends. From the
//! keyboard, Page Up and Page Down pick a point, the arrows move it and Delete removes it.

use super::histogram::{self, Channel};
use adw::prelude::*;
use colibri_core::develop::{Curve, Curves, Histogram};
use gtk::{cairo, gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The space around the curve, so a point at an end can still be taken.
const INSET: f64 = 8.0;
/// The pixels within which a press takes a point.
const REACH: f64 = 10.0;
/// How far past the editor a point is dragged off.
const OFF: f64 = 24.0;
/// The least distance between two points across, and an arrow key's move.
const GAP: f32 = 0.01;

/// What hears of each edit of the curves.
type Changed = Box<dyn Fn(Curves)>;

pub struct CurveEditor {
    pub root: gtk::ListBoxRow,
    area: gtk::DrawingArea,
    channel: Cell<Channel>,
    curves: RefCell<Curves>,
    histogram: RefCell<Option<Histogram>>,
    /// The point picked, and whether it is dragged off to be removed.
    picked: Cell<Option<(usize, bool)>>,
    /// Where the drag under way began.
    start: Cell<(f64, f64)>,
    /// The last press, which a second makes a double-click.
    press: Cell<Option<(u32, f64, f64)>>,
    changed: RefCell<Option<Changed>>,
}

impl CurveEditor {
    pub fn new() -> Rc<CurveEditor> {
        // Each toggle as wide as its word, so the words fit the sidebar's default width.
        let switch = adw::ToggleGroup::builder()
            .css_classes(["flat", "colibri-compact"])
            .build();
        for (name, label) in [
            ("rgb", "RGB"),
            ("red", "Red"),
            ("green", "Green"),
            ("blue", "Blue"),
        ] {
            let toggle = adw::Toggle::builder()
                .name(name)
                .label(label)
                .tooltip(label);
            switch.add(toggle.build());
        }
        switch.set_active(0);
        let area = gtk::DrawingArea::builder()
            .content_height(220)
            .margin_start(12)
            .margin_end(12)
            .focusable(true)
            .build();
        area.update_property(&[gtk::accessible::Property::Label("Curve")]);
        // The switch across the row's whole width, as the mixer's is, so its words fit a sidebar
        // dragged to its narrowest.
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(12)
            .margin_bottom(12)
            .build();
        column.append(&switch);
        column.append(&area);
        let root = gtk::ListBoxRow::builder()
            .child(&column)
            .activatable(false)
            .selectable(false)
            .focusable(false)
            .build();
        let editor = Rc::new(CurveEditor {
            root,
            area,
            channel: Cell::new(Channel::Luma),
            curves: RefCell::default(),
            histogram: RefCell::default(),
            picked: Cell::new(None),
            start: Cell::new((0.0, 0.0)),
            press: Cell::new(None),
            changed: RefCell::default(),
        });
        let weak = Rc::downgrade(&editor);
        switch.connect_active_notify(move |switch| {
            if let Some(editor) = weak.upgrade() {
                editor
                    .channel
                    .set(Channel::ALL[switch.active() as usize % 4]);
                editor.picked.set(None);
                editor.area.queue_draw();
            }
        });
        editor.connect();
        editor
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.area.set_draw_func(move |area, cr, w, h| {
            if let Some(editor) = weak.upgrade() {
                editor.draw(area, cr, f64::from(w), f64::from(h));
            }
        });
        let drag = gtk::GestureDrag::new();
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |gesture, x, y| {
            let time = gesture.current_event_time();
            let held = weak.upgrade().is_some_and(|e| e.pressed(x, y, time));
            gesture.set_state(match held {
                true => gtk::EventSequenceState::Claimed,
                false => gtk::EventSequenceState::Denied,
            });
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some(editor) = weak.upgrade() {
                editor.dragged(dx, dy);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(editor) = weak.upgrade() {
                editor.dropped();
            }
        });
        self.area.add_controller(drag);
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(editor) if editor.key(key) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.area.add_controller(keys);
    }

    /// Call `changed` with the curves each time an edit changes them.
    pub fn connect_changed(&self, changed: impl Fn(Curves) + 'static) {
        self.changed.replace(Some(Box::new(changed)));
    }

    /// Show `curves`, as the photo now holds them.
    pub fn set(&self, curves: &Curves) {
        if *self.curves.borrow() != *curves {
            self.curves.replace(curves.clone());
            if self
                .picked
                .get()
                .is_some_and(|(i, _)| i >= self.points().len())
            {
                self.picked.set(None);
            }
            self.area.queue_draw();
        }
    }

    pub fn set_histogram(&self, histogram: Option<Histogram>) {
        self.histogram.replace(histogram);
        self.area.queue_draw();
    }

    /// The points of the curve edited.
    fn points(&self) -> Vec<[f32; 2]> {
        let curves = self.curves.borrow();
        self.curve_of(&curves).0.clone()
    }

    fn curve_of<'a>(&self, curves: &'a Curves) -> &'a Curve {
        match self.channel.get() {
            Channel::Luma => &curves.master,
            Channel::Red => &curves.red,
            Channel::Green => &curves.green,
            Channel::Blue => &curves.blue,
        }
    }

    /// Put `points` in the curve edited, and tell of the curves with the point picked left out
    /// while it is dragged off.
    fn store(&self, points: Vec<[f32; 2]>) {
        let mut told = self.curves.borrow().clone();
        {
            let mut curves = self.curves.borrow_mut();
            let curve = match self.channel.get() {
                Channel::Luma => &mut curves.master,
                Channel::Red => &mut curves.red,
                Channel::Green => &mut curves.green,
                Channel::Blue => &mut curves.blue,
            };
            curve.0 = points.clone();
        }
        let mut shown = points;
        if let Some((i, true)) = self.picked.get() {
            shown.remove(i);
        }
        let curve = match self.channel.get() {
            Channel::Luma => &mut told.master,
            Channel::Red => &mut told.red,
            Channel::Green => &mut told.green,
            Channel::Blue => &mut told.blue,
        };
        curve.0 = shown;
        if let Some(changed) = self.changed.borrow().as_ref() {
            changed(told);
        }
        self.area.queue_draw();
    }

    /// The square the curve fills, as `(x, y, width, height)` in the area's pixels.
    fn frame(&self) -> (f64, f64, f64, f64) {
        let (w, h) = (f64::from(self.area.width()), f64::from(self.area.height()));
        (
            INSET,
            INSET,
            (w - 2.0 * INSET).max(1.0),
            (h - 2.0 * INSET).max(1.0),
        )
    }

    fn to_area(&self, [x, y]: [f32; 2]) -> (f64, f64) {
        let (fx, fy, fw, fh) = self.frame();
        (fx + f64::from(x) * fw, fy + (1.0 - f64::from(y)) * fh)
    }

    fn to_curve(&self, (x, y): (f64, f64)) -> [f32; 2] {
        let (fx, fy, fw, fh) = self.frame();
        [((x - fx) / fw) as f32, (1.0 - (y - fy) / fh) as f32].map(|v| v.clamp(0.0, 1.0))
    }

    /// Take the point under `(x, y)`, add one there, or on a double-click remove the one there.
    fn pressed(&self, x: f64, y: f64, time: u32) -> bool {
        self.area.grab_focus();
        let points = self.points();
        let hit = (0..points.len()).find(|&i| {
            let (px, py) = self.to_area(points[i]);
            (px - x).hypot(py - y) <= REACH
        });
        let double = self
            .press
            .replace(Some((time, x, y)))
            .is_some_and(|(t, px, py)| {
                let limit = gtk::Settings::default().map_or(400, |s| s.gtk_double_click_time());
                time.wrapping_sub(t) <= limit.max(0) as u32 && (px - x).hypot(py - y) <= REACH
            });
        if double && let Some(i) = hit.filter(|&i| i > 0 && i + 1 < points.len()) {
            let mut points = points;
            points.remove(i);
            self.picked.set(None);
            self.store(points);
            return false;
        }
        self.start.set((x, y));
        let index = match hit {
            Some(i) => i,
            None => {
                let point = self.to_curve((x, y));
                let at = points.partition_point(|p| p[0] < point[0]);
                let room = at > 0 && at < points.len() && {
                    let (before, after) = (points[at - 1][0], points[at][0]);
                    point[0] - before >= GAP && after - point[0] >= GAP
                };
                if !room {
                    return false;
                }
                let mut points = points;
                points.insert(at, point);
                self.picked.set(Some((at, false)));
                self.store(points);
                at
            }
        };
        self.picked.set(Some((index, false)));
        self.area.queue_draw();
        true
    }

    fn dragged(&self, dx: f64, dy: f64) {
        let Some((i, _)) = self.picked.get() else {
            return;
        };
        let (sx, sy) = self.start.get();
        let (x, y) = (sx + dx, sy + dy);
        let mut points = self.points();
        let last = points.len() - 1;
        let (w, h) = (f64::from(self.area.width()), f64::from(self.area.height()));
        let off = i > 0 && i < last && (x < -OFF || y < -OFF || x > w + OFF || y > h + OFF);
        let [px, py] = self.to_curve((x, y));
        let low = if i == 0 { 0.0 } else { points[i - 1][0] + GAP };
        let high = if i == last {
            1.0
        } else {
            points[i + 1][0] - GAP
        };
        if !off {
            points[i] = [px.clamp(low, high.max(low)), py];
        }
        self.picked.set(Some((i, off)));
        self.store(points);
    }

    /// End the drag, a point dragged off removed.
    fn dropped(&self) {
        if let Some((i, true)) = self.picked.get() {
            let mut points = self.points();
            points.remove(i);
            self.picked.set(None);
            self.store(points);
        }
    }

    /// Page Up and Page Down pick a point, the arrows move it and Delete removes it.
    fn key(&self, key: gdk::Key) -> bool {
        use gdk::Key;
        let mut points = self.points();
        let last = points.len() - 1;
        let picked = self.picked.get().map(|(i, _)| i);
        match key {
            Key::Page_Up | Key::Page_Down => {
                let next = match (picked, key == Key::Page_Down) {
                    (None, _) => 0,
                    (Some(i), true) => (i + 1).min(last),
                    (Some(i), false) => i.saturating_sub(1),
                };
                self.picked.set(Some((next, false)));
                self.area.queue_draw();
            }
            Key::Delete | Key::BackSpace => {
                let Some(i) = picked.filter(|&i| i > 0 && i < last) else {
                    return false;
                };
                points.remove(i);
                self.picked.set(None);
                self.store(points);
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                let Some(i) = picked else {
                    return false;
                };
                let (dx, dy) = match key {
                    Key::Up => (0.0, GAP),
                    Key::Down => (0.0, -GAP),
                    Key::Left => (-GAP, 0.0),
                    _ => (GAP, 0.0),
                };
                let low = if i == 0 { 0.0 } else { points[i - 1][0] + GAP };
                let high = if i == last {
                    1.0
                } else {
                    points[i + 1][0] - GAP
                };
                let [x, y] = points[i];
                points[i] = [(x + dx).clamp(low, high.max(low)), (y + dy).clamp(0.0, 1.0)];
                self.store(points);
            }
            _ => return false,
        }
        true
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &cairo::Context, _: f64, _: f64) {
        let (x, y, w, h) = self.frame();
        let fg = area.color();
        let [r, g, b] = [fg.red(), fg.green(), fg.blue()].map(f64::from);
        if let Some(histogram) = self.histogram.borrow().as_ref() {
            histogram::draw(area, cr, (x, y, w, h), histogram, Some(self.channel.get()));
        }
        cr.set_source_rgba(r, g, b, 0.12);
        cr.set_line_width(1.0);
        // The grid's outer lines frame the curve, which has no backdrop.
        for i in 0..=4 {
            let f = f64::from(i) / 4.0;
            cr.move_to(x + f * w, y);
            cr.line_to(x + f * w, y + h);
            cr.move_to(x, y + f * h);
            cr.line_to(x + w, y + f * h);
        }
        let _ = cr.stroke();
        cr.set_dash(&[3.0, 3.0], 0.0);
        cr.move_to(x, y + h);
        cr.line_to(x + w, y);
        cr.set_source_rgba(r, g, b, 0.25);
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);

        let mut points = self.points();
        let picked = self.picked.get();
        if let Some((i, true)) = picked {
            points.remove(i);
        }
        let samples = Curve(points.clone()).samples((w as usize).max(2));
        for (i, v) in samples.iter().enumerate() {
            let px = x + i as f64 / (samples.len() - 1) as f64 * w;
            let py = y + (1.0 - f64::from(v.clamp(0.0, 1.0))) * h;
            match i {
                0 => cr.move_to(px, py),
                _ => cr.line_to(px, py),
            }
        }
        let [cr_, cg, cb] = self.channel.get().colour(area);
        cr.set_source_rgba(cr_, cg, cb, 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        let accent = adw::StyleManager::default().accent_color_rgba();
        for (i, point) in self.points().into_iter().enumerate() {
            if picked == Some((i, true)) {
                continue;
            }
            let (px, py) = self.to_area(point);
            cr.new_sub_path();
            cr.arc(px, py, 4.0, 0.0, std::f64::consts::TAU);
            match picked.is_some_and(|(p, _)| p == i) {
                true => cr.set_source_rgba(
                    f64::from(accent.red()),
                    f64::from(accent.green()),
                    f64::from(accent.blue()),
                    1.0,
                ),
                false => cr.set_source_rgba(r, g, b, 1.0),
            }
            let _ = cr.fill();
        }
    }
}
