//! The status bar under the main column, after accent's: for now only the zoom of the view in
//! front at its end, which a click fits and a right-click offers Zoom to Fit and Zoom to 100 %
//! for. The bar fades with the rest of the chrome in focus mode.

use crate::actions::label_of;
use crate::window::Window;
use gtk::prelude::*;
use gtk::{gdk, gio};
use std::rc::Rc;

pub struct Bar {
    row: gtk::Box,
    /// The zoom readout, which is the control that fits it.
    zoom: gtk::Button,
    zoom_label: gtk::Label,
}

impl Bar {
    pub fn new() -> Bar {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("colibri-statusbar");
        // Tabular digits, so the readout does not jitter as it counts.
        let zoom_label = gtk::Label::builder()
            .label("Fit")
            .css_classes(["caption", "dimmed", "numeric"])
            .build();
        let zoom = gtk::Button::builder()
            .child(&zoom_label)
            .action_name("win.zoom-fit")
            .tooltip_text(label_of("win.zoom-fit"))
            .focus_on_click(false)
            .hexpand(true)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "colibri-bar-button"])
            .build();
        // Kept in the layout while it says nothing, so the bar is one height in every view and
        // the photo above it never moves as a video or the grid comes to the front.
        zoom.set_child_visible(false);
        row.append(&zoom);
        Bar {
            row,
            zoom,
            zoom_label,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.row.upcast_ref()
    }

    /// The zoom of the view in front, "Fit" or "120 %", or `None` to show nothing.
    pub fn set_zoom(&self, text: Option<&str>) {
        if let Some(text) = text {
            self.zoom_label.set_label(text);
        }
        self.zoom.set_child_visible(text.is_some());
    }

    /// Open Zoom to Fit and Zoom to 100 % upward from the readout on a right-click, for a photo,
    /// the press taken whatever the view, so it never reaches the window under the bar.
    pub fn connect(&self, window: &Rc<Window>) {
        let press = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(window);
        press.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let Some(window) = weak.upgrade() else {
                return;
            };
            let actual = window.window.lookup_action("zoom-actual");
            if !actual.is_some_and(|a| a.is_enabled()) {
                return;
            }
            let menu = gio::Menu::new();
            for action in ["win.zoom-fit", "win.zoom-actual"] {
                menu.append(Some(label_of(action)), Some(action));
            }
            let Some(button) = gesture.widget() else {
                return;
            };
            crate::menu::popup(&button, &menu, None).set_position(gtk::PositionType::Top);
        });
        self.zoom.add_controller(press);
    }
}

/// A zoom as the readout says it, accent's image tab's: "Fit" while fitted, else whole percent.
pub fn zoom_text(zoom: Option<f64>) -> String {
    match zoom {
        Some(zoom) => format!("{} %", (zoom * 100.0).round() as i64),
        None => "Fit".to_string(),
    }
}

/// The bar's own CSS: accent's padding, and a button held to the caption's line, where Adwaita's
/// button minimum would make the bar 46 px tall in place of 29.
pub fn css() -> &'static str {
    ".colibri-statusbar { padding: 6px 12px; } \
     .colibri-bar-button { min-height: 0; padding: 0 6px; border-radius: 6px; }"
}
