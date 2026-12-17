//! Zoom steps, limits, the wheel and the pinch, after accent's `zoom.rs` for its image tab.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

/// One step of Zoom In or Zoom Out, in percent.
const ZOOM_STEP: i64 = 10;
/// A two-finger scroll's pixels to a wheel notch, about what a notch scrolls.
const SWIPE_TURN: f64 = 40.0;
/// Below a tenth a photo is a stamp, unless it fits its view only further out, and past eight
/// times its pixels are blocks.
pub const MIN_SCALE: f64 = 0.1;
pub const MAX_SCALE: f64 = 8.0;

/// `zoom` held to [`MIN_SCALE`]..=[`MAX_SCALE`], one that is not finite being 1, for a photo that
/// `fit` fits in its view. A photo that fits only below a tenth may go down to that fit, and a
/// zoom at or below it is fitted, `None`, so zooming out always reaches the whole photo.
pub fn held(zoom: f64, fit: Option<f64>) -> Option<f64> {
    let floor = fit.map_or(MIN_SCALE, |fit| fit.min(MIN_SCALE));
    if fit.is_some_and(|fit| fit < MIN_SCALE && zoom <= fit) {
        return None;
    }
    match zoom.is_finite() {
        true => Some(zoom.clamp(floor, MAX_SCALE)),
        false => Some(1.0),
    }
}

/// `zoom` stepped to the next tenth, rounded to whole percent first, so a zoom a hair off its
/// tenth still moves.
pub fn stepped_zoom(zoom: f64, out: bool) -> f64 {
    let percent = (zoom * 100.0).round() as i64;
    let next = match out {
        true => (percent - 1) / ZOOM_STEP * ZOOM_STEP,
        false => (percent / ZOOM_STEP + 1) * ZOOM_STEP,
    };
    next as f64 / 100.0
}

/// The scroll offset that keeps the viewport point `at` over the same point of the picture as
/// the picture goes from `was` to `now` long, in a viewport `page` long that centres a picture
/// shorter than itself. The adjustment clamps where an edge stops it.
pub fn zoomed_scroll(at: f64, offset: f64, page: f64, was: f64, now: f64) -> f64 {
    let margin = |length: f64| ((page - length) / 2.0).max(0.0);
    (offset + at - margin(was)) * now / was.max(1.0) + margin(now) - at
}

/// Resize the scroller's picture from `was` to `size` keeping what is under `at` there. The
/// extents are set before the values, as the allocation still has the old size and would clamp
/// too early.
pub fn keep_under(
    scroller: &gtk::ScrolledWindow,
    was: (f64, f64),
    size: (i32, i32),
    at: (f64, f64),
) {
    // A fling coasts in the pixels of the scale it began at, and would carry the point off.
    if scroller.is_kinetic_scrolling() {
        scroller.set_kinetic_scrolling(false);
        scroller.set_kinetic_scrolling(true);
    }
    for (adjustment, was, size, at) in [
        (scroller.hadjustment(), was.0, size.0, at.0),
        (scroller.vadjustment(), was.1, size.1, at.1),
    ] {
        let (page, now) = (adjustment.page_size(), f64::from(size));
        let value = zoomed_scroll(at, adjustment.value(), page, was, now);
        adjustment.set_upper(now.max(page));
        adjustment.set_value(value);
    }
}

/// The whole notches in a scroll of `dy`, the rest kept in `accum`, a touchpad's pixels counting
/// [`SWIPE_TURN`] to the notch so a swipe steps a few tenths and never one an event.
pub fn wheel_steps(accum: &Cell<f64>, dy: f64, unit: gdk::ScrollUnit) -> i32 {
    let notches = match unit {
        gdk::ScrollUnit::Wheel => dy,
        _ => dy / SWIPE_TURN,
    };
    let total = accum.get() + notches;
    accum.set(total.fract());
    total.trunc() as i32
}

/// Step the zoom on Ctrl+scroll over `widget`, `step(true)` zooming out. A scroll without Ctrl
/// goes on to the scroller.
///
/// The wheel is heard in the capture phase, on its way down to the scroller inside `widget`,
/// since the scroller hears it first in the bubble phase and would scroll the photo by it,
/// passing it on only where it cannot scroll that way.
pub fn zoom_on_wheel(widget: &impl IsA<gtk::Widget>, step: impl Fn(bool) + 'static) {
    let accum = Rc::new(Cell::new(0.0));
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let held = accum.clone();
    wheel.connect_scroll(move |controller, _, dy| {
        if !controller
            .current_event_state()
            .contains(gdk::ModifierType::CONTROL_MASK)
        {
            return glib::Propagation::Proceed;
        }
        let steps = wheel_steps(&held, dy, controller.unit());
        for _ in 0..steps.abs() {
            step(steps > 0);
        }
        glib::Propagation::Stop
    });
    // A swipe's remainder is not the next scroll's.
    wheel.connect_scroll_end(move |_| accum.set(0.0));
    widget.add_controller(wheel);
}

/// Where the pointer is over `widget` until it leaves, what a Ctrl+scroll zooms around.
pub fn track_pointer(widget: &impl IsA<gtk::Widget>) -> Rc<Cell<Option<(f64, f64)>>> {
    let at = Rc::new(Cell::new(None));
    let motion = gtk::EventControllerMotion::new();
    let moved = at.clone();
    motion.connect_motion(move |_, x, y| moved.set(Some((x, y))));
    let left = at.clone();
    motion.connect_leave(move |_| left.set(None));
    widget.add_controller(motion);
    at
}

/// `start × scale` on the nearest tenth, a pinch's scale being the whole pinch so far.
pub fn pinched_zoom(start: f64, scale: f64) -> f64 {
    (start * scale * 10.0).round() / 10.0
}

/// Zoom from `from()` through `to(zoom, at)` as two fingers pinch, around the point between them,
/// handing on only a new tenth.
pub fn zoom_on_pinch(
    widget: &impl IsA<gtk::Widget>,
    from: impl Fn() -> f64 + 'static,
    to: impl Fn(f64, (f64, f64)) + 'static,
) {
    let (start, last) = (Rc::new(Cell::new(1.0)), Rc::new(Cell::new(1.0)));
    let pinch = gtk::GestureZoom::new();
    let (began, landed) = (start.clone(), last.clone());
    pinch.connect_begin(move |gesture, _| {
        // Both fingers are the pinch's at once, or the scroller's touch drag would take the first.
        gesture.set_state(gtk::EventSequenceState::Claimed);
        began.set(from());
        landed.set(pinched_zoom(began.get(), 1.0));
    });
    pinch.connect_scale_changed(move |gesture, scale| {
        let zoom = pinched_zoom(start.get(), scale);
        if let Some(at) = gesture.bounding_box_center()
            && last.replace(zoom) != zoom
        {
            to(zoom, at);
        }
    });
    widget.add_controller(pinch);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_lands_on_the_next_tenth() {
        assert_eq!(stepped_zoom(1.0, false), 1.1);
        assert_eq!(stepped_zoom(1.0, true), 0.9);
        assert_eq!(stepped_zoom(1.37, false), 1.4);
        assert_eq!(stepped_zoom(1.37, true), 1.3);
        assert_eq!(stepped_zoom(2.2999998, false), 2.4);
    }

    /// A photo that fits at 6 % reaches its fit, where a tenth would hold it larger than its view.
    #[test]
    fn zooming_out_reaches_the_fit_of_a_photo_a_tenth_overflows() {
        assert_eq!(held(0.0, Some(0.06)), None);
        assert_eq!(held(0.06, Some(0.06)), None);
        assert_eq!(held(0.08, Some(0.06)), Some(0.08));
        // One that fits at more than a tenth keeps the tenth as its floor.
        assert_eq!(held(0.0, Some(0.5)), Some(MIN_SCALE));
        assert_eq!(held(f64::NAN, Some(0.06)), Some(1.0));
        assert_eq!(held(100.0, None), Some(MAX_SCALE));
    }

    #[test]
    fn a_zoom_keeps_what_is_under_the_pointer_under_it() {
        assert_eq!(zoomed_scroll(300.0, 500.0, 800.0, 2000.0, 4000.0), 1300.0);
        assert_eq!(zoomed_scroll(300.0, 1300.0, 800.0, 4000.0, 2000.0), 500.0);
        // A picture 600 long centred in a viewport of 700, 550 of it under the pointer at 600,
        // grown to 770: that point lies 705.83 into it, under the pointer once scrolled 105.83.
        let offset = zoomed_scroll(600.0, 0.0, 700.0, 600.0, 770.0);
        assert!((offset - 105.833).abs() < 0.001, "{offset}");
        // Shrunk back it is centred again, the adjustment clamping what lies under 0.
        assert!(zoomed_scroll(600.0, offset, 700.0, 770.0, 600.0).abs() < 0.001);
    }

    #[test]
    fn a_notch_or_forty_pixels_of_a_swipe_is_one_step() {
        let accum = Cell::new(0.0);
        assert_eq!(wheel_steps(&accum, 0.5, gdk::ScrollUnit::Wheel), 0);
        assert_eq!(wheel_steps(&accum, 0.5, gdk::ScrollUnit::Wheel), 1);
        assert_eq!(wheel_steps(&accum, 30.0, gdk::ScrollUnit::Surface), 0);
        assert_eq!(wheel_steps(&accum, 15.0, gdk::ScrollUnit::Surface), 1);
        assert_eq!(pinched_zoom(1.37, 1.0), 1.4);
    }
}
