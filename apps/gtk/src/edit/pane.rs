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
use colibri_core::Kind;
use colibri_core::develop::{self, Detail, Histogram, Params};
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// What a slider reads from the adjustments and writes to them.
type Get = Rc<dyn Fn(&Params) -> f32>;
type Set = Rc<dyn Fn(&mut Params, f32)>;
/// What a group's Revert does to the adjustments: its own put back to their defaults.
type Reset = fn(&mut Params);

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
    presets: gtk::ListBox,
    preset_rows: RefCell<Vec<gtk::Widget>>,
    /// Each group's Revert with what it puts back, shown while that would change the photo.
    reverts: RefCell<Vec<(gtk::Revealer, Reset)>>,
    reset_all: gtk::Button,
    overwrite: gtk::Button,
    /// Says in Overwrite's place that a RAW is saved with Save As alone.
    raw_note: gtk::Label,
    /// The looks' toggles, in `develop::looks()`'s order.
    looks: RefCell<Vec<gtk::ToggleButton>>,
    /// The split view's toggle, before and after side by side in the loupe.
    split: gtk::ToggleButton,
    /// The Lens Correction group's switches, the profile's first.
    switches: RefCell<Vec<adw::SwitchRow>>,
    /// Whether LensFun holds a profile for the photo's lens.
    profile: Cell<bool>,
    column: gtk::Box,
    /// The sections' headers, one height whether or not they hold a Revert.
    headers: gtk::SizeGroup,
    /// Set while the controls are set from the photo, when what they would write is there.
    quiet: Cell<bool>,
    edit: RefCell<Weak<Edit>>,
}

impl Pane {
    pub fn new() -> Rc<Pane> {
        let shown: Rc<RefCell<Option<Histogram>>> = Rc::default();
        let histogram = gtk::DrawingArea::builder().content_height(96).build();
        let data = shown.clone();
        histogram.set_draw_func(move |area, cr, w, h| {
            if let Some(shown) = data.borrow().as_ref() {
                let (w, h) = (f64::from(w), f64::from(h));
                let fg = histogram::foreground(area);
                histogram::draw(cr, (0.0, 0.0, w, h), shown, None, fg);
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
        Rc::new(Pane {
            root,
            histogram,
            shown,
            rows: RefCell::default(),
            curves: CurveEditor::new(),
            tools: RefCell::default(),
            radius: gtk::Adjustment::new(0.03, 0.005, 0.25, 0.005, 0.02, 0.0),
            presets: list(),
            preset_rows: RefCell::default(),
            reverts: RefCell::default(),
            reset_all: gtk::Button::with_label("Reset All"),
            overwrite: gtk::Button::with_label("Overwrite…"),
            raw_note: gtk::Label::builder()
                .label("A RAW is never overwritten, so Save As keeps its edits in a new file")
                .wrap(true)
                .xalign(0.0)
                .visible(false)
                .css_classes(["caption", "dim-label"])
                .build(),
            looks: RefCell::default(),
            split: gtk::ToggleButton::builder()
                .label("Before and After")
                .tooltip_text("Y")
                .build(),
            switches: RefCell::default(),
            profile: Cell::new(false),
            column,
            headers: gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical),
            quiet: Cell::new(false),
            edit: RefCell::default(),
        })
    }

    /// Build the controls, which act on `edit`.
    pub fn attach(self: &Rc<Self>, edit: &Rc<Edit>) {
        self.edit.replace(Rc::downgrade(edit));
        self.hear_presses();
        let autos = crate::sidebar::wrapping_row();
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
        let weak = Rc::downgrade(edit);
        let pane = Rc::downgrade(self);
        self.split.connect_toggled(move |_| {
            let quiet = pane.upgrade().is_none_or(|p| p.quiet.get());
            if let Some(edit) = weak.upgrade().filter(|_| !quiet) {
                edit.toggle_split();
            }
        });
        self.column.append(&self.split);
        self.looks();

        let group = self.group("White Balance", |p| p.white_balance = Default::default());
        self.sliders(&group, WHITE_BALANCE);
        let group = self.group("Light", |p| {
            p.exposure = 0.0;
            p.tone = Default::default();
            p.detail.clarity = 0.0;
            p.rolloff = 0.0;
        });
        self.sliders(&group, LIGHT);
        let group = self.group("Color", |p| p.color = Default::default());
        self.sliders(&group, COLOR);
        self.mixer(&group);
        let group = self.group("Curve", |p| p.curves = Default::default());
        group.append(&self.curves.root);
        let weak = Rc::downgrade(edit);
        self.curves.connect_changed(move |curves| {
            if let Some(edit) = weak.upgrade() {
                edit.change_from_pane("curve", |p| p.curves = curves);
            }
        });
        let group = self.group("Detail", |p| {
            p.detail = Detail {
                clarity: p.detail.clarity,
                ..Detail::default()
            }
        });
        self.sliders(&group, DETAIL);
        let group = self.group("Lens Correction", |p| p.lens = Default::default());
        self.lens(&group);
        let group = self.group("Geometry", |p| p.geometry = Default::default());
        self.geometry(&group);
        let group = self.group("Retouch", |p| p.retouch = Default::default());
        self.retouch(&group);
        self.section("Presets", &self.presets, None);
        self.actions();
    }

    /// The built-in looks as a strip of toggles, each on while the photo holds its values, laid
    /// on as one step in place of the looks on and taken off again by a second click.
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
            .css_classes(["colibri-compact"])
            .build();
        for (index, look) in develop::looks().iter().enumerate() {
            // Ellipsized, so the strip never holds the sidebar wider than it is dragged.
            let label = gtk::Label::builder()
                .label(look.name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let button = gtk::ToggleButton::builder()
                .child(&label)
                .tooltip_text(look.name)
                .build();
            // On a click and not as it toggles, since the photo's edits say whether it is on.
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
            self.looks.borrow_mut().push(button);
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

    /// A collapsible group titled `title`, shut at first, whose list it answers. Its header
    /// holds a Revert that puts its adjustments back, shown while they differ from `reset`'s.
    fn group(&self, title: &str, reset: Reset) -> gtk::ListBox {
        let button = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(format!("Reset {title}"))
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        let weak = self.edit.borrow().clone();
        button.connect_clicked(move |_| {
            if let Some(edit) = weak.upgrade() {
                let kind = edit.kind();
                edit.change("reset-group", |p| *p = reverted(p, reset, kind));
                edit.end_step();
            }
        });
        // A fade keeps the button's room, so the header never changes height under a drag that
        // brings the button in.
        let revert = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .child(&button)
            .build();
        self.reverts.borrow_mut().push((revert.clone(), reset));
        let group = list();
        self.section(title, &group, Some(revert.upcast_ref()));
        group
    }

    /// A section folded to its header at the pane's end, as accent's sidebar sections are:
    /// `title` with `suffix` at its end, over `body`, shut at first.
    fn section(&self, title: &str, body: &impl IsA<gtk::Widget>, suffix: Option<&gtk::Widget>) {
        let heading = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        // Apart from the arrow, which `GtkExpander` sets flush against its title.
        let header = gtk::Box::builder().spacing(6).margin_start(6).build();
        header.append(&heading);
        if let Some(suffix) = suffix {
            header.append(suffix);
        }
        self.headers.add_widget(&header);
        let fold = gtk::Expander::builder().label_widget(&header).build();
        // The body slides in a revealer of its own, as `AdwExpanderRow`'s does, where the
        // expander's own child would be hidden while shut. A shut group therefore still counts
        // towards the pane's width, so opening one never widens the sidebar.
        let revealer = gtk::Revealer::builder().child(body).build();
        fold.bind_property("expanded", &revealer, "reveal-child")
            .sync_create()
            .build();
        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        section.append(&fold);
        section.append(&revealer);
        self.column.append(&section);
    }

    fn sliders(self: &Rc<Self>, group: &gtk::ListBox, table: &'static [Slider]) {
        for s in table {
            let row = self.slider(
                s.label,
                s.range,
                s.unit,
                s.step,
                Rc::new(s.get),
                Rc::new(s.set),
            );
            group.append(&row);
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
        let name = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let (column, line, scale, value) = slider_column(name, &unit.format(0.0), &adjustment);
        let row = plain_row(&column);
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
        // To the photo's baseline, which a RAW's contrast is not at the identity.
        let reset = {
            let (adjustment, weak, get) =
                (adjustment.clone(), self.edit.borrow().clone(), get.clone());
            move || {
                let kind = weak.upgrade().map_or(Kind::Image, |e| e.kind());
                adjustment.set_value(f64::from(get(&Params::baseline(kind))));
            }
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
    fn mixer(self: &Rc<Self>, group: &gtk::ListBox) {
        let mode = Rc::new(Cell::new(0usize));
        // Across the row's whole width, so its labels line up with the sliders' names, each
        // toggle as wide as its word, so the words fit the sidebar's default width.
        let switch = adw::ToggleGroup::builder()
            .margin_top(12)
            .css_classes(["flat", "colibri-compact"])
            .build();
        for name in ["Hue", "Saturation", "Luminance"] {
            let toggle = adw::Toggle::builder().name(name).label(name).tooltip(name);
            switch.add(toggle.build());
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
        group.append(&plain_row(&header));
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
            group.append(&row);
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

    /// Offer Overwrite… or not, saying `why` where the library does not offer it at all.
    pub fn set_overwritable(&self, on: bool, why: Option<&str>) {
        self.overwrite.set_sensitive(on);
        (self.overwrite).set_tooltip_text(Some(why.unwrap_or("Overwrite the Original")));
    }

    /// Say in Overwrite's place that a RAW is never overwritten, while the pane edits one.
    pub fn show_raw(&self, raw: bool) {
        self.overwrite.set_visible(!raw);
        self.raw_note.set_visible(raw);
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
        let reset = &self.reset_all;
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
        let more = crate::sidebar::wrapping_row();
        more.append(reset);
        more.append(overwrite);
        let foot = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        foot.append(&save);
        foot.append(&more);
        foot.append(&self.raw_note);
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
            self.presets.append(&row);
            rows.push(row.upcast());
        }
        let save = adw::ButtonRow::builder().title("Save Preset…").build();
        let weak = self.edit.borrow().clone();
        save.connect_activated(move |_| {
            if let Some(edit) = weak.upgrade() {
                presets::save(&edit);
            }
        });
        self.presets.append(&save);
        rows.push(save.upcast());
        self.preset_rows.replace(rows);
    }

    /// The adjustments of the photo the pane edits.
    fn params(&self) -> Params {
        let edit = self.edit.borrow().upgrade();
        edit.map_or_else(Params::default, |edit| edit.item_params())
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

    /// Show each look as on while `params` hold it, and each Revert and Reset All only where it
    /// would change `params`.
    pub fn show_changes(&self, params: &Params) {
        let kind = (self.edit.borrow().upgrade()).map_or(Kind::Image, |e| e.kind());
        for (revert, reset) in self.reverts.borrow().iter() {
            let shown = resets(params, *reset, kind);
            // The keyboard goes to the group's header as the Revert it is on fades out.
            if !shown
                && revert.focus_child().is_some()
                && let Some(header) = revert.ancestor(gtk::Expander::static_type())
            {
                header.grab_focus();
            }
            revert.set_reveal_child(shown);
        }
        // Overwrite… takes Reset All's place, and the keyboard with it.
        let changed = *params != Params::baseline(kind);
        if !changed && self.reset_all.is_focus() {
            self.overwrite.grab_focus();
        }
        self.reset_all.set_visible(changed);
        for (toggle, look) in self.looks.borrow().iter().zip(develop::looks()) {
            toggle.set_active(look.holds(params));
        }
    }

    /// Whether the split view's toggle is on, for the split drill.
    #[cfg(feature = "bench")]
    pub fn split_shown(&self) -> bool {
        self.split.is_active()
    }

    /// Show the split view's toggle as `on`, writing nothing back.
    pub fn show_split(&self, on: bool) {
        self.quiet.set(true);
        self.split.set_active(on);
        self.quiet.set(false);
    }

    /// Draw `histogram`, in the pane and behind the curve, or nothing with `None`.
    pub fn set_histogram(&self, histogram: Option<Histogram>) {
        self.curves.set_histogram(histogram.clone());
        self.shown.replace(histogram);
        self.histogram.queue_draw();
    }
}

/// Whether `reset` would change `params`, so its Revert has something to put back.
fn resets(params: &Params, reset: Reset, kind: Kind) -> bool {
    reverted(params, reset, kind) != *params
}

/// `params` with the group `reset` puts back at the baseline of a photo of `kind`, which for a
/// RAW holds some contrast where the identity holds none.
fn reverted(params: &Params, reset: Reset, kind: Kind) -> Params {
    let (base, mut out) = (Params::baseline(kind), params.clone());
    reset(&mut out);
    let mut cleared = base.clone();
    reset(&mut cleared);
    match cleared == base {
        true => out,
        false => out.rebased(Kind::Image, kind),
    }
}

/// A list of a group's rows, on the pane's own background.
fn list() -> gtk::ListBox {
    gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build()
}

/// A slider's column: a line of `name` and a value label reading `value` over a scale of
/// `adjustment`, which a screen reader names as `name` reads. Answers the column, the line, the
/// scale and the value label.
fn slider_column(
    name: gtk::Label,
    value: &str,
    adjustment: &gtk::Adjustment,
) -> (gtk::Box, gtk::Box, gtk::Scale, gtk::Label) {
    let scale = gtk::Scale::builder()
        .adjustment(adjustment)
        .digits(3)
        .draw_value(false)
        // No fill from the left, which reads as a level on a slider that rests at its middle.
        .has_origin(false)
        .hexpand(true)
        .build();
    scale.update_property(&[gtk::accessible::Property::Label(&name.label())]);
    let value = gtk::Label::builder()
        .label(value)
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
    (column, line, scale, value)
}

/// A row that only holds `child`, neither activated nor focused itself.
pub(super) fn plain_row(child: &impl IsA<gtk::Widget>) -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .child(child)
        .activatable(false)
        .selectable(false)
        .focusable(false)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revert_shows_only_where_it_would_change_the_photo() {
        let reset: Reset = |p| p.exposure = 0.0;
        assert!(!resets(&Params::default(), reset, Kind::Image));
        let mut params = Params::default();
        params.tone.contrast = 0.3;
        assert!(
            !resets(&params, reset, Kind::Image),
            "another group's change"
        );
        params.exposure = 0.5;
        assert!(resets(&params, reset, Kind::Image));
        // A RAW's contrast at its baseline is none of the photo's edits.
        let light: Reset = |p| p.tone = Default::default();
        let raw = Params::baseline(Kind::Raw);
        assert!(!resets(&raw, light, Kind::Raw));
        assert_eq!(reverted(&params, light, Kind::Raw).tone, raw.tone);
    }
}
