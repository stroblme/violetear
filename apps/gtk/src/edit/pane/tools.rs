//! The Geometry and Retouch groups: the quarter turns and mirrors, the tools the loupe draws
//! over its photo, the crop's aspect and a new disc's size.

use super::{Pane, plain_row, slider_column};
use crate::edit::sliders::{GEOMETRY, RETOUCH, Unit};
use crate::loupe::Tool;
use adw::prelude::*;
use std::rc::Rc;
use violetear_core::develop::Geometry;
use violetear_core::develop::crop::ASPECTS;

/// A quarter turn or a mirror of the geometry.
type Turn = fn(&Geometry) -> Geometry;

impl Pane {
    /// The geometry group: quarter turns and mirrors, the crop and straighten tools with the
    /// crop's aspect, and the straighten and keystone sliders.
    pub(super) fn geometry(self: &Rc<Self>, group: &gtk::ListBox) {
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
        let tools = crate::sidebar::wrapping_row();
        tools.append(&self.tool_button("Crop", Some("Crop (R)"), Tool::Crop));
        tools.append(&self.tool_button("Straighten", Some("Draw a line to level"), Tool::Level));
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
        group.append(&plain_row(&column));
        self.sliders(group, GEOMETRY);
    }

    /// The retouch group: the heal, clone and red-eye tools, the size of a new disc and the
    /// feather every disc fades over.
    pub(super) fn retouch(self: &Rc<Self>, group: &gtk::ListBox) {
        let tools = crate::sidebar::wrapping_row();
        tools.set_margin_start(12);
        tools.set_margin_end(12);
        tools.set_margin_top(12);
        tools.set_margin_bottom(6);
        tools.append(&self.tool_button("Heal", Some("Heal (Q)"), Tool::Heal));
        tools.append(&self.tool_button("Clone", None, Tool::Clone));
        tools.append(&self.tool_button("Red Eye", None, Tool::RedEye));
        group.append(&plain_row(&tools));
        let radius = self.radius.clone();
        let name = gtk::Label::builder()
            .label("Size")
            .xalign(0.0)
            .hexpand(true)
            .build();
        let (column, _, _, value) =
            slider_column(name, &Unit::Percent.format(radius.value()), &radius);
        let weak = self.edit.borrow().clone();
        radius.connect_value_changed(move |radius| {
            value.set_label(&Unit::Percent.format(radius.value()));
            if let Some(loupe) = weak.upgrade().and_then(|e| e.window()?.loupe()) {
                loupe.set_radius(radius.value() as f32);
            }
        });
        group.append(&plain_row(&column));
        self.sliders(group, RETOUCH);
    }

    /// A toggle that takes up `tool` in the loupe, or puts it down, with its key in `tip`.
    fn tool_button(
        self: &Rc<Self>,
        label: &str,
        tip: Option<&str>,
        tool: Tool,
    ) -> gtk::ToggleButton {
        let button = gtk::ToggleButton::with_label(label);
        button.set_tooltip_text(tip);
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
