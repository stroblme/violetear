//! The Geometry and Retouch groups: the quarter turns and mirrors, the tools the loupe draws
//! over its photo, the crop's aspect and a new disc's size.

use super::{Pane, plain_row};
use crate::edit::sliders::{ASPECTS, GEOMETRY, RETOUCH, Unit};
use crate::loupe::Tool;
use adw::prelude::*;
use colibri_core::develop::Geometry;
use std::rc::Rc;

/// A quarter turn or a mirror of the geometry.
type Turn = fn(&Geometry) -> Geometry;

impl Pane {
    /// The geometry group: quarter turns and mirrors, the crop and straighten tools with the
    /// crop's aspect, and the straighten and keystone sliders.
    pub(super) fn geometry(self: &Rc<Self>, group: &adw::ExpanderRow) {
        let turns = gtk::Box::builder()
            .css_classes(["linked"])
            .halign(gtk::Align::Center)
            .build();
        let moves: [(&str, &str, Turn); 4] = [
            ("object-rotate-left-symbolic", "Rotate Left", |g| {
                g.turned(false)
            }),
            ("object-rotate-right-symbolic", "Rotate Right", |g| {
                g.turned(true)
            }),
            (
                "object-flip-horizontal-symbolic",
                "Flip Horizontally",
                |g| g.mirrored(true),
            ),
            ("object-flip-vertical-symbolic", "Flip Vertically", |g| {
                g.mirrored(false)
            }),
        ];
        for (icon, tip, turn) in moves {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(tip)
                .build();
            let weak = self.edit.borrow().clone();
            button.connect_clicked(move |_| {
                if let Some(edit) = weak.upgrade() {
                    edit.change("turn", |p| p.geometry = turn(&p.geometry));
                    edit.end_step();
                }
            });
            turns.append(&button);
        }
        let tools = gtk::Box::builder().spacing(6).homogeneous(true).build();
        tools.append(&self.tool_button("Crop", "Crop (R)", Tool::Crop));
        tools.append(&self.tool_button("Straighten", "Draw a line to level", Tool::Level));
        let aspect = gtk::DropDown::from_strings(&ASPECTS.map(|(name, _)| name));
        aspect.set_tooltip_text(Some("Crop Aspect"));
        let weak = self.edit.borrow().clone();
        aspect.connect_selected_notify(move |aspect| {
            let (_, ratio) = ASPECTS[aspect.selected() as usize % ASPECTS.len()];
            if let Some(loupe) = weak.upgrade().and_then(|e| e.window()?.loupe()) {
                loupe.set_aspect(ratio);
            }
        });
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(6)
            .build();
        column.append(&turns);
        column.append(&tools);
        column.append(&aspect);
        group.add_row(&plain_row(&column));
        self.sliders(group, GEOMETRY);
    }

    /// The retouch group: the heal, clone and red-eye tools, the size of a new disc and the
    /// feather every disc fades over.
    pub(super) fn retouch(self: &Rc<Self>, group: &adw::ExpanderRow) {
        let tools = gtk::Box::builder()
            .spacing(6)
            .homogeneous(true)
            .margin_start(12)
            .margin_end(12)
            .margin_top(12)
            .margin_bottom(6)
            .build();
        tools.append(&self.tool_button("Heal", "Heal (Q)", Tool::Heal));
        tools.append(&self.tool_button("Clone", "Clone", Tool::Clone));
        tools.append(&self.tool_button("Red Eye", "Red Eye", Tool::RedEye));
        group.add_row(&plain_row(&tools));
        let radius = self.radius.clone();
        let size = gtk::Scale::builder()
            .adjustment(&radius)
            .digits(3)
            .draw_value(false)
            // No fill from the left, which reads as a level on a slider that rests at its middle.
            .has_origin(false)
            .hexpand(true)
            .build();
        size.update_property(&[gtk::accessible::Property::Label("Size")]);
        let value = gtk::Label::builder()
            .label(Unit::Percent.format(radius.value()))
            .css_classes(["numeric", "dimmed"])
            .build();
        let label = value.clone();
        let weak = self.edit.borrow().clone();
        radius.connect_value_changed(move |radius| {
            label.set_label(&Unit::Percent.format(radius.value()));
            if let Some(loupe) = weak.upgrade().and_then(|e| e.window()?.loupe()) {
                loupe.set_radius(radius.value() as f32);
            }
        });
        let line = gtk::Box::builder().spacing(6).build();
        line.append(
            &gtk::Label::builder()
                .label("Size")
                .xalign(0.0)
                .hexpand(true)
                .build(),
        );
        line.append(&value);
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(12)
            .margin_end(6)
            .margin_top(6)
            .build();
        column.append(&line);
        column.append(&size);
        group.add_row(&plain_row(&column));
        self.sliders(group, RETOUCH);
    }

    /// A toggle that takes up `tool` in the loupe, or puts it down.
    fn tool_button(self: &Rc<Self>, label: &str, tip: &str, tool: Tool) -> gtk::ToggleButton {
        let button = gtk::ToggleButton::builder()
            .label(label)
            .tooltip_text(tip)
            .build();
        let weak = Rc::downgrade(self);
        button.connect_toggled(move |button| {
            let Some(pane) = weak.upgrade().filter(|p| !p.quiet.get()) else {
                return;
            };
            let loupe = pane
                .edit
                .borrow()
                .upgrade()
                .and_then(|e| e.window()?.loupe());
            if let Some(loupe) = loupe {
                match button.is_active() {
                    true => loupe.set_tool(tool),
                    false if loupe.tool() == tool => loupe.set_tool(Tool::None),
                    false => {}
                }
            }
        });
        self.tools.borrow_mut().push((tool, button.clone()));
        button
    }

    /// Show `tool` as the one taken up.
    pub fn show_tool(&self, tool: Tool) {
        self.quiet.set(true);
        for (own, button) in self.tools.borrow().iter() {
            button.set_active(*own == tool);
        }
        self.quiet.set(false);
    }

    /// Show the radius a new disc gets, as the loupe's `[` and `]` set it.
    pub fn show_radius(&self, radius: f32) {
        self.radius.set_value(f64::from(radius));
    }
}
