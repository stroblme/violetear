//! The Edit pane's controls, after Lightroom's Develop panel: the histogram and the automatic
//! fixes over collapsible groups of sliders, each built from one table, then the presets and the
//! saves.
//!
//! A slider shows its value beside its name, resets on a double-click of either, and is one undo
//! step however long it is dragged. The pane hears every press, so it holds the step open while
//! a press is down and ends it a double-click's time after, which keeps a reset by double-click
//! one step with the press before it.

mod lens;
mod tools;

use super::curve::CurveEditor;
use super::sliders::{BANDS, COLOR, DETAIL, LIGHT, Slider, Unit, WHITE_BALANCE, on_double_click};
use super::{Edit, histogram, presets, save};
use crate::loupe::Tool;
use adw::prelude::*;
use colibri_core::develop::{self, Detail, Histogram, Params};
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What a slider reads from the adjustments and writes to them.
type Get = Rc<dyn Fn(&Params) -> f32>;
type Set = Rc<dyn Fn(&mut Params, f32)>;

/// A slider as built: what it reads from the adjustments.
struct Row {
    adjustment: gtk::Adjustment,
    get: Get,
    /// The step it makes, which the editing drill finds it by.
    #[cfg(feature = "bench")]
    step: &'static str,
}

pub struct Pane {
    pub root: gtk::ScrolledWindow,
    histogram: gtk::DrawingArea,
    shown: Rc<RefCell<Option<Histogram>>>,
    rows: RefCell<Vec<Row>>,
    curves: Rc<CurveEditor>,
    tools: RefCell<Vec<(Tool, gtk::ToggleButton)>>,
    radius: gtk::Adjustment,
    presets: adw::ExpanderRow,
    preset_rows: RefCell<Vec<gtk::Widget>>,
    overwrite: gtk::Button,
    /// The Lens Correction group's switches, the profile's first.
    switches: RefCell<Vec<adw::SwitchRow>>,
    /// Whether LensFun holds a profile for the photo's lens.
    profile: Cell<bool>,
    column: gtk::Box,
    /// Set while the controls are set from the photo, when what they would write is there.
    quiet: Cell<bool>,
    edit: RefCell<Weak<Edit>>,
}

impl Pane {
    pub fn new() -> Rc<Pane> {
        let shown: Rc<RefCell<Option<Histogram>>> = Rc::default();
        let histogram = gtk::DrawingArea::builder()
            .content_height(96)
            .css_classes(["colibri-histogram"])
            .build();
        let data = shown.clone();
        histogram.set_draw_func(move |area, cr, w, h| {
            if let Some(shown) = data.borrow().as_ref() {
                let (w, h) = (f64::from(w), f64::from(h));
                histogram::draw(area, cr, (0.0, 0.0, w, h), shown, None);
            }
        });
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(12)
            .build();
        column.append(&histogram);
        let root = gtk::ScrolledWindow::builder()
            .child(&column)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let presets = adw::ExpanderRow::builder().title("Presets").build();
        Rc::new(Pane {
            root,
            histogram,
            shown,
            rows: RefCell::default(),
            curves: CurveEditor::new(),
            tools: RefCell::default(),
            radius: gtk::Adjustment::new(0.03, 0.005, 0.25, 0.005, 0.02, 0.0),
            presets,
            preset_rows: RefCell::default(),
            overwrite: gtk::Button::with_label("Overwrite…"),
            switches: RefCell::default(),
            profile: Cell::new(false),
            column,
            quiet: Cell::new(false),
            edit: RefCell::default(),
        })
    }

    /// Build the controls, which act on `edit`.
    pub fn attach(self: &Rc<Self>, edit: &Rc<Edit>) {
        self.edit.replace(Rc::downgrade(edit));
        self.hear_presses();
        let autos = gtk::Box::builder().spacing(6).homogeneous(true).build();
        for (label, white_balance) in [("Auto Exposure", false), ("Auto White Balance", true)] {
            let button = gtk::Button::builder()
                .child(
                    &gtk::Label::builder()
                        .label(label)
                        .wrap(true)
                        .justify(gtk::Justification::Center)
                        .build(),
                )
                .build();
            let weak = Rc::downgrade(edit);
            button.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.auto(white_balance);
                }
            });
            autos.append(&button);
        }
        self.column.append(&autos);
        self.looks();

        let group = self.group("White Balance", true, |p| {
            p.white_balance = Default::default()
        });
        self.sliders(&group, WHITE_BALANCE);
        let group = self.group("Light", true, |p| {
            p.exposure = 0.0;
            p.tone = Default::default();
            p.detail.clarity = 0.0;
            p.rolloff = 0.0;
        });
        self.sliders(&group, LIGHT);
        let group = self.group("Color", false, |p| p.color = Default::default());
        self.sliders(&group, COLOR);
        self.mixer(&group);
        let group = self.group("Curve", false, |p| p.curves = Default::default());
        group.add_row(&self.curves.root);
        let weak = Rc::downgrade(edit);
        self.curves.connect_changed(move |curves| {
            if let Some(edit) = weak.upgrade() {
                edit.change_from_pane("curve", |p| p.curves = curves);
            }
        });
        let group = self.group("Detail", false, |p| {
            p.detail = Detail {
                clarity: p.detail.clarity,
                ..Detail::default()
            }
        });
        self.sliders(&group, DETAIL);
        let group = self.group("Lens Correction", false, |p| p.lens = Default::default());
        self.lens(&group);
        let group = self.group("Geometry", false, |p| p.geometry = Default::default());
        self.geometry(&group);
        let group = self.group("Retouch", false, |p| p.retouch = Default::default());
        self.retouch(&group);
        let list = boxed_list();
        list.append(&self.presets);
        self.column.append(&list);
        self.actions();
    }

    /// The built-in looks as a strip of buttons, each laid on as one step in place of the last.
    fn looks(&self) {
        let heading = gtk::Label::builder()
            .label("Looks")
            .xalign(0.0)
            .css_classes(["heading", "dimmed"])
            .build();
        let strip = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(6)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        for (index, (name, _)) in develop::looks().iter().enumerate() {
            // Ellipsized, so the strip never holds the sidebar wider than it is dragged.
            let label = gtk::Label::builder()
                .label(*name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let button = gtk::Button::builder()
                .child(&label)
                .tooltip_text(*name)
                .build();
            let weak = self.edit.borrow().clone();
            button.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.apply_look(index);
                }
            });
            strip.insert(&button, -1);
            // The button takes the keyboard, so its slot in the strip does not as well.
            if let Some(slot) = button.parent() {
                slot.set_focusable(false);
            }
        }
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        column.append(&heading);
        column.append(&strip);
        self.column.append(&column);
    }

    /// Hold the step open while a press is down on the pane, and end it a double-click's time
    /// after.
    fn hear_presses(self: &Rc<Self>) {
        let legacy = gtk::EventControllerLegacy::new();
        legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.edit.borrow().clone();
        legacy.connect_event(move |_, event| {
            if let Some(edit) = weak.upgrade() {
                match event.event_type() {
                    gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => edit.hold_step(),
                    gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd => {
                        edit.end_step_soon()
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        self.column.add_controller(legacy);
    }

    /// A collapsible group titled `title`, with a button that puts its adjustments back.
    fn group(&self, title: &str, expanded: bool, reset: fn(&mut Params)) -> adw::ExpanderRow {
        let group = adw::ExpanderRow::builder()
            .title(title)
            .expanded(expanded)
            .build();
        let button = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(format!("Reset {title}"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let weak = self.edit.borrow().clone();
        button.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.change("reset-group", reset);
                edit.end_step();
            }
        });
        group.add_suffix(&button);
        let list = boxed_list();
        list.append(&group);
        self.column.append(&list);
        group
    }

    fn sliders(self: &Rc<Self>, group: &adw::ExpanderRow, table: &'static [Slider]) {
        for s in table {
            let row = self.slider(
                s.label,
                s.range,
                s.unit,
                s.step,
                Rc::new(s.get),
                Rc::new(s.set),
            );
            group.add_row(&row);
        }
    }

    /// A slider row: its name and value over the scale, writing through `set` as step `step`.
    fn slider(
        self: &Rc<Self>,
        label: &str,
        (min, max): (f64, f64),
        unit: Unit,
        step: &'static str,
        get: Get,
        set: Set,
    ) -> gtk::ListBoxRow {
        let (small, page) = unit.steps();
        let adjustment = gtk::Adjustment::new(0.0, min, max, small, page, 0.0);
        let scale = gtk::Scale::builder()
            .adjustment(&adjustment)
            .digits(3)
            .draw_value(false)
            // No fill from the left, which reads as a level on a slider that rests at its middle.
            .has_origin(false)
            .hexpand(true)
            .build();
        scale.update_property(&[gtk::accessible::Property::Label(label)]);
        let name = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let value = gtk::Label::builder()
            .label(unit.format(0.0))
            .css_classes(["numeric", "dimmed"])
            .build();
        let line = gtk::Box::builder().spacing(6).build();
        line.append(&name);
        line.append(&value);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(12)
            .margin_end(6)
            .margin_top(6)
            .build();
        column.append(&line);
        column.append(&scale);
        let row = gtk::ListBoxRow::builder()
            .child(&column)
            .activatable(false)
            .selectable(false)
            .focusable(false)
            .build();
        let (weak, writes) = (Rc::downgrade(self), set.clone());
        adjustment.connect_value_changed(move |adjustment| {
            let v = adjustment.value();
            value.set_label(&unit.format(v));
            let Some(pane) = weak.upgrade().filter(|p| !p.quiet.get()) else {
                return;
            };
            if let Some(edit) = pane.edit.borrow().upgrade() {
                let set = writes.clone();
                edit.change_from_pane(step, move |p| set(p, v as f32));
            }
        });
        let default = f64::from(get(&Params::default()));
        let reset = {
            let adjustment = adjustment.clone();
            move || adjustment.set_value(default)
        };
        on_double_click(&line, reset.clone());
        on_double_click(&scale, reset.clone());
        // And from the keyboard, as nothing else clears a slider.
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| match key {
            gdk::Key::BackSpace | gdk::Key::Delete => {
                reset();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        scale.add_controller(keys);
        self.rows.borrow_mut().push(Row {
            adjustment,
            get,
            #[cfg(feature = "bench")]
            step,
        });
        row
    }

    /// Move the slider of `step` to `value` as a drag would, for the editing drill.
    #[cfg(feature = "bench")]
    pub fn slide(&self, step: &str, value: f64) {
        let rows = self.rows.borrow();
        let row = rows.iter().find(|r| r.step == step);
        let adjustment = row.map(|r| r.adjustment.clone());
        drop(rows);
        if let Some(adjustment) = adjustment {
            adjustment.set_value(value);
        }
    }

    /// The HSL mixer: a switch between hue, saturation and luminance over the eight bands.
    fn mixer(self: &Rc<Self>, group: &adw::ExpanderRow) {
        let mode = Rc::new(Cell::new(0usize));
        let switch = adw::ToggleGroup::builder()
            .homogeneous(true)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .build();
        for name in ["Hue", "Saturation", "Luminance"] {
            switch.add(adw::Toggle::builder().name(name).label(name).build());
        }
        switch.set_active(0);
        let heading = gtk::Label::builder()
            .label("Mixer")
            .xalign(0.0)
            .margin_start(12)
            .margin_top(12)
            .css_classes(["heading"])
            .build();
        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        header.append(&heading);
        header.append(&switch);
        group.add_row(
            &gtk::ListBoxRow::builder()
                .child(&header)
                .activatable(false)
                .selectable(false)
                .focusable(false)
                .build(),
        );
        let first = self.rows.borrow().len();
        for (band, name) in BANDS.into_iter().enumerate() {
            let m = mode.clone();
            let get = move |p: &Params| {
                let b = p.color.mixer[band];
                [b.hue, b.saturation, b.luminance][m.get()]
            };
            let m = mode.clone();
            let set = move |p: &mut Params, v: f32| {
                let b = &mut p.color.mixer[band];
                match m.get() {
                    0 => b.hue = v,
                    1 => b.saturation = v,
                    _ => b.luminance = v,
                }
            };
            let step = [
                "red", "orange", "yellow", "green", "aqua", "blue", "purple", "magenta",
            ][band];
            let row = self.slider(
                name,
                (-1.0, 1.0),
                Unit::Signed,
                step,
                Rc::new(get),
                Rc::new(set),
            );
            group.add_row(&row);
        }
        let weak = Rc::downgrade(self);
        switch.connect_active_notify(move |switch| {
            mode.set(switch.active() as usize);
            let Some(pane) = weak.upgrade() else {
                return;
            };
            let params = pane.params();
            pane.quiet.set(true);
            for row in &pane.rows.borrow()[first..first + BANDS.len()] {
                row.adjustment.set_value(f64::from((row.get)(&params)));
            }
            pane.quiet.set(false);
        });
    }

    /// Offer Overwrite only for a photo whose format colibri can write.
    /// Offer Overwrite… or not, saying `why` where the library does not offer it at all.
    pub fn set_overwritable(&self, on: bool, why: Option<&str>) {
        self.overwrite.set_sensitive(on);
        (self.overwrite).set_tooltip_text(Some(why.unwrap_or("Overwrite the Original")));
    }

    /// Reset All and the saves, at the foot of the pane.
    fn actions(&self) {
        let save = gtk::Button::builder()
            .label("Save As…")
            .css_classes(["suggested-action"])
            .build();
        let weak = self.edit.borrow().clone();
        save.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade().and_then(|e| e.window()) {
                save::save_as(&window);
            }
        });
        let reset = gtk::Button::with_label("Reset All");
        let weak = self.edit.borrow().clone();
        reset.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                edit.reset_all();
            }
        });
        let overwrite = &self.overwrite;
        overwrite.set_tooltip_text(Some("Overwrite the Original"));
        let weak = self.edit.borrow().clone();
        overwrite.connect_clicked(move |_| {
            if let Some(window) = weak.upgrade().and_then(|e| e.window()) {
                save::overwrite(&window);
            }
        });
        let more = gtk::Box::builder().spacing(6).homogeneous(true).build();
        more.append(&reset);
        more.append(overwrite);
        let foot = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        foot.append(&save);
        foot.append(&more);
        self.column.append(&foot);
    }

    /// List the presets by `names`, each applied on activation and deleted by its button, over a
    /// row that saves the photo's adjustments as one.
    pub fn fill_presets(&self, names: Vec<String>) {
        for row in self.preset_rows.take() {
            self.presets.remove(&row);
        }
        let mut rows = Vec::new();
        for name in names {
            let row = adw::ActionRow::builder()
                .title(&name)
                .activatable(true)
                .build();
            let delete = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Delete Preset")
                .valign(gtk::Align::Center)
                .css_classes(["flat", "circular"])
                .build();
            let (weak, named) = (self.edit.borrow().clone(), name.clone());
            delete.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    presets::delete(&edit, &named);
                }
            });
            row.add_suffix(&delete);
            let weak = self.edit.borrow().clone();
            row.connect_activated(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.apply_preset(&name);
                }
            });
            self.presets.add_row(&row);
            rows.push(row.upcast());
        }
        let save = adw::ButtonRow::builder().title("Save Preset…").build();
        let weak = self.edit.borrow().clone();
        save.connect_activated(move |_| {
            if let Some(edit) = weak.upgrade() {
                presets::save(&edit);
            }
        });
        self.presets.add_row(&save);
        rows.push(save.upcast());
        self.preset_rows.replace(rows);
    }

    /// The adjustments of the photo the pane edits.
    fn params(&self) -> Params {
        let edit = self.edit.borrow().upgrade();
        let rel = edit.as_ref().and_then(|e| e.item()).map(|i| i.rel());
        match (edit, rel) {
            (Some(edit), Some(rel)) => edit.params(&rel),
            _ => Params::default(),
        }
    }

    /// Set every control to `params`, writing nothing back.
    pub fn refresh(&self, params: &Params) {
        self.quiet.set(true);
        for row in self.rows.borrow().iter() {
            row.adjustment.set_value(f64::from((row.get)(params)));
        }
        self.curves.set(&params.curves);
        self.quiet.set(false);
        self.refresh_lens(params);
    }

    /// Draw `histogram`, in the pane and behind the curve, or nothing with `None`.
    pub fn set_histogram(&self, histogram: Option<Histogram>) {
        self.curves.set_histogram(histogram.clone());
        self.shown.replace(histogram);
        self.histogram.queue_draw();
    }
}

fn boxed_list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build()
}

/// A row that only holds `child`, neither activated nor focused itself.
fn plain_row(child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .child(child)
        .activatable(false)
        .selectable(false)
        .focusable(false)
        .build()
}
