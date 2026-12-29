//! The Edit pane's sliders as one table: each one's name, unit and the adjustment it reads and
//! writes, with how a value reads and the double-click that resets a slider.

use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use violetear_core::develop::{self, Params};

/// How a slider's value reads.
#[derive(Clone, Copy)]
pub enum Unit {
    /// Stops of light, two decimals.
    Ev,
    /// A slider from −1 to 1 as −100 to 100.
    Signed,
    /// A slider from 0 to 1 as 0 to 100.
    Amount,
    /// A share of the photo's short edge, in percent.
    Percent,
    Degrees,
    /// Pixels, one decimal.
    Pixels,
}

impl Unit {
    pub fn format(self, v: f64) -> String {
        let (v, decimals, suffix) = match self {
            Unit::Ev => (v, 2, ""),
            Unit::Signed => (v * 100.0, 0, ""),
            Unit::Amount => return format!("{:.0}", v * 100.0),
            Unit::Percent => return format!("{:.1} %", v * 100.0),
            Unit::Degrees => (v, 1, "°"),
            Unit::Pixels => return format!("{v:.1} px"),
        };
        let text = format!("{:.*}", decimals, v.abs());
        // A sign on all but zero, which reads as the slider at rest.
        let sign = match text.chars().any(|c| c.is_ascii_digit() && c != '0') {
            false => "",
            true if v > 0.0 => "+",
            true => "−",
        };
        format!("{sign}{text}{suffix}")
    }

    /// The step of an arrow key and of Page Up or Down.
    pub fn steps(self) -> (f64, f64) {
        match self {
            Unit::Ev => (0.05, 0.5),
            Unit::Signed | Unit::Amount => (0.01, 0.1),
            Unit::Percent => (0.001, 0.01),
            Unit::Degrees | Unit::Pixels => (0.1, 1.0),
        }
    }
}

/// One slider of the table: the dotted key of the adjustment it reads and writes, which names its
/// step too, its name and its unit.
pub struct Slider {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: Unit,
    pub get: fn(&Params) -> f32,
    pub set: fn(&mut Params, f32),
}

impl Slider {
    /// Its adjustment's range, in the unit it shows.
    pub fn range(&self) -> (f64, f64) {
        let (min, max) = develop::range(self.key);
        match self.unit {
            Unit::Pixels => (min * f64::from(RADIUS), max * f64::from(RADIUS)),
            _ => (min, max),
        }
    }
}

pub const WHITE_BALANCE: &[Slider] = &[
    Slider {
        key: "white_balance.temperature",
        label: "Temperature",
        unit: Unit::Signed,
        get: |p| p.white_balance.temperature,
        set: |p, v| p.white_balance.temperature = v,
    },
    Slider {
        key: "white_balance.tint",
        label: "Tint",
        unit: Unit::Signed,
        get: |p| p.white_balance.tint,
        set: |p, v| p.white_balance.tint = v,
    },
];

pub const LIGHT: &[Slider] = &[
    Slider {
        key: "exposure",
        label: "Exposure",
        unit: Unit::Ev,
        get: |p| p.exposure,
        set: |p, v| p.exposure = v,
    },
    Slider {
        key: "tone.contrast",
        label: "Contrast",
        unit: Unit::Signed,
        get: |p| p.tone.contrast,
        set: |p, v| p.tone.contrast = v,
    },
    Slider {
        key: "tone.highlights",
        label: "Highlights",
        unit: Unit::Signed,
        get: |p| p.tone.highlights,
        set: |p, v| p.tone.highlights = v,
    },
    Slider {
        key: "tone.shadows",
        label: "Shadows",
        unit: Unit::Signed,
        get: |p| p.tone.shadows,
        set: |p, v| p.tone.shadows = v,
    },
    Slider {
        key: "tone.whites",
        label: "Whites",
        unit: Unit::Signed,
        get: |p| p.tone.whites,
        set: |p, v| p.tone.whites = v,
    },
    Slider {
        key: "tone.blacks",
        label: "Blacks",
        unit: Unit::Signed,
        get: |p| p.tone.blacks,
        set: |p, v| p.tone.blacks = v,
    },
    Slider {
        key: "detail.clarity",
        label: "Clarity",
        unit: Unit::Signed,
        get: |p| p.detail.clarity,
        set: |p, v| p.detail.clarity = v,
    },
    Slider {
        key: "rolloff",
        label: "Highlight Roll-Off",
        unit: Unit::Amount,
        get: |p| p.rolloff,
        set: |p, v| p.rolloff = v,
    },
];

pub const COLOR: &[Slider] = &[
    Slider {
        key: "color.vibrance",
        label: "Vibrance",
        unit: Unit::Signed,
        get: |p| p.color.vibrance,
        set: |p, v| p.color.vibrance = v,
    },
    Slider {
        key: "color.saturation",
        label: "Saturation",
        unit: Unit::Signed,
        get: |p| p.color.saturation,
        set: |p, v| p.color.saturation = v,
    },
];

/// A sharpening radius in pixels of a 24 MP photo's short edge, 4000 of them, the unit the
/// engine's default of one pixel is given in.
const RADIUS: f32 = 4000.0;

pub const DETAIL: &[Slider] = &[
    Slider {
        key: "detail.sharpen_amount",
        label: "Sharpening",
        unit: Unit::Amount,
        get: |p| p.detail.sharpen_amount,
        set: |p, v| p.detail.sharpen_amount = v,
    },
    Slider {
        key: "detail.sharpen_radius",
        label: "Radius",
        unit: Unit::Pixels,
        get: |p| p.detail.sharpen_radius * RADIUS,
        set: |p, v| p.detail.sharpen_radius = v / RADIUS,
    },
    Slider {
        key: "detail.sharpen_threshold",
        label: "Threshold",
        unit: Unit::Amount,
        get: |p| p.detail.sharpen_threshold,
        set: |p, v| p.detail.sharpen_threshold = v,
    },
    Slider {
        key: "detail.luma_nr",
        label: "Noise Reduction",
        unit: Unit::Amount,
        get: |p| p.detail.luma_nr,
        set: |p, v| p.detail.luma_nr = v,
    },
    Slider {
        key: "detail.chroma_nr",
        label: "Color Noise Reduction",
        unit: Unit::Amount,
        get: |p| p.detail.chroma_nr,
        set: |p, v| p.detail.chroma_nr = v,
    },
];

pub const LENS: &[Slider] = &[Slider {
    key: "lens.manual_vignetting",
    label: "Vignetting Amount",
    unit: Unit::Ev,
    get: |p| p.lens.manual_vignetting,
    set: |p, v| p.lens.manual_vignetting = v,
}];

pub const GEOMETRY: &[Slider] = &[
    Slider {
        key: "geometry.straighten",
        label: "Straighten",
        unit: Unit::Degrees,
        get: |p| p.geometry.straighten,
        set: |p, v| p.geometry.straighten = v,
    },
    Slider {
        key: "geometry.perspective.vertical",
        label: "Vertical",
        unit: Unit::Signed,
        get: |p| p.geometry.perspective.vertical,
        set: |p, v| p.geometry.perspective.vertical = v,
    },
    Slider {
        key: "geometry.perspective.horizontal",
        label: "Horizontal",
        unit: Unit::Signed,
        get: |p| p.geometry.perspective.horizontal,
        set: |p, v| p.geometry.perspective.horizontal = v,
    },
];

pub const RETOUCH: &[Slider] = &[Slider {
    key: "retouch.feather",
    label: "Feather",
    unit: Unit::Percent,
    get: |p| p.retouch.feather,
    set: |p, v| p.retouch.feather = v,
}];

/// The HSL mixer's bands, as `Color::mixer` holds them.
pub const BANDS: [&str; 8] = [
    "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
];

/// Run `then` on a double-click of `widget`, counted from its raw presses, since a scale claims
/// each press for its own gestures, which resets the count a click gesture keeps. The second
/// press goes no further, so it neither moves the slider nor starts a drag.
pub fn on_double_click(widget: &impl IsA<gtk::Widget>, then: impl Fn() + 'static) {
    let legacy = gtk::EventControllerLegacy::new();
    legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
    let last: Cell<Option<(u32, f64, f64)>> = Cell::new(None);
    legacy.connect_event(move |_, event| {
        let primary = event
            .downcast_ref::<gdk::ButtonEvent>()
            .is_some_and(|b| b.button() == gdk::BUTTON_PRIMARY);
        let Some((x, y)) = event
            .position()
            .filter(|_| primary && event.event_type() == gdk::EventType::ButtonPress)
        else {
            return glib::Propagation::Proceed;
        };
        let settings = gtk::Settings::default();
        let (time, distance) = settings.map_or((400, 5), |s| {
            (s.gtk_double_click_time(), s.gtk_double_click_distance())
        });
        let now = event.time();
        let double = last.get().is_some_and(|(then, lx, ly)| {
            now.wrapping_sub(then) <= time.max(0) as u32
                && (x - lx).abs() <= f64::from(distance)
                && (y - ly).abs() <= f64::from(distance)
        });
        if double {
            last.set(None);
            then();
            return glib::Propagation::Stop;
        }
        last.set(Some((now, x, y)));
        glib::Propagation::Proceed
    });
    widget.add_controller(legacy);
}

#[cfg(test)]
mod tests {
    use super::Unit;

    #[test]
    fn a_value_reads_signed_but_at_rest() {
        assert_eq!(Unit::Ev.format(0.5), "+0.50");
        assert_eq!(Unit::Signed.format(-0.25), "−25");
        assert_eq!(Unit::Signed.format(-0.001), "0");
        assert_eq!(Unit::Degrees.format(0.0), "0.0°");
        assert_eq!(Unit::Amount.format(0.5), "50");
        assert_eq!(Unit::Pixels.format(1.0), "1.0 px");
    }
}
