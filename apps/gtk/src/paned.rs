//! The double click that puts a divider back and the mark it wears while it is dragged, after
//! accent's `paned.rs`.
//!
//! `GtkPaned` has neither. Its own drag gesture claims the press and cancels every click gesture
//! beside it, so a [`gtk::EventControllerLegacy`] reads the raw presses and releases, which reach
//! it during a drag too.

use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;

/// The CSS class of a paned whose divider is held, which widens it (`window::install_css`).
const DRAGGING: &str = "dragging";

/// A press on a divider, in the window's coordinates and the event's milliseconds.
#[derive(Clone, Copy)]
struct Click {
    x: f64,
    y: f64,
    time: u32,
}

/// Whether `now` makes a double click of `prev`, by GTK's time and distance for one.
fn is_double(prev: Click, now: Click, within_ms: u32, within_px: f64) -> bool {
    now.time.saturating_sub(prev.time) <= within_ms
        && (now.x - prev.x).abs() <= within_px
        && (now.y - prev.y).abs() <= within_px
}

/// Mark the divider dragged in `window`, and call `reset` with the paned whose divider was
/// double-clicked, which puts it where it belongs.
pub fn watch(window: &gtk::Window, reset: impl Fn(&gtk::Paned) + Clone + 'static) {
    let controller = gtk::EventControllerLegacy::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    // The press a double click would complete, the paned marked, which the release unmarks
    // wherever the pointer is by then, and the paned a double click is about to reset.
    let last: RefCell<Option<(gtk::Paned, Click)>> = RefCell::default();
    let held: RefCell<Option<gtk::Paned>> = RefCell::default();
    let pending: RefCell<Option<gtk::Paned>> = RefCell::default();
    controller.connect_event(glib::clone!(
        #[weak]
        window,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, event| {
            match event.event_type() {
                gdk::EventType::ButtonPress => {
                    let on_divider = press(&window, event)
                        .and_then(|now| Some((divider_at(&window, now.x, now.y)?, now)));
                    let Some((paned, now)) = on_divider else {
                        // A press elsewhere keeps the presses before and after it apart.
                        last.take();
                        return glib::Propagation::Proceed;
                    };
                    paned.add_css_class(DRAGGING);
                    held.replace(Some(paned.clone()));
                    let settings = window.settings();
                    let time = u32::try_from(settings.gtk_double_click_time()).unwrap_or(400);
                    let distance = f64::from(settings.gtk_double_click_distance());
                    let double = (last.take()).is_some_and(|(before, first)| {
                        before == paned && is_double(first, now, time, distance)
                    });
                    if double {
                        pending.replace(Some(paned));
                    } else {
                        // A third press starts a new pair in place of a second reset.
                        last.replace(Some((paned, now)));
                    }
                }
                gdk::EventType::ButtonRelease => {
                    if let Some(paned) = held.take() {
                        paned.remove_css_class(DRAGGING);
                    }
                    // Once the paned's own drag, begun on the same press, has ended, as its next
                    // motion would put the divider straight back under the pointer.
                    if let Some(paned) = pending.take() {
                        let reset = reset.clone();
                        glib::idle_add_local_once(move || reset(&paned));
                    }
                }
                _ => {}
            }
            glib::Propagation::Proceed
        }
    ));
    window.add_controller(controller);
}

/// A press of the primary button in `window`'s coordinates, from the surface's the event has.
fn press(window: &gtk::Window, event: &gdk::Event) -> Option<Click> {
    let button = event.downcast_ref::<gdk::ButtonEvent>()?;
    if button.button() != gdk::BUTTON_PRIMARY {
        return None;
    }
    let (x, y) = event.position()?;
    let (dx, dy) = window.surface_transform();
    Some(Click {
        x: x - dx,
        y: y - dy,
        time: event.time(),
    })
}

/// The paned whose divider is at `(x, y)`, a child of it that is neither of the two it holds, as
/// GTK gives it no accessor.
fn divider_at(window: &gtk::Window, x: f64, y: f64) -> Option<gtk::Paned> {
    let picked = window.pick(x, y, gtk::PickFlags::DEFAULT)?;
    let paned = picked.parent()?.downcast::<gtk::Paned>().ok()?;
    let held = [paned.start_child(), paned.end_child()];
    (!held.contains(&Some(picked))).then_some(paned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_is_soon_and_in_place() {
        let click = |x, time| Click { x, y: 200.0, time };
        let first = click(100.0, 1_000);
        assert!(is_double(first, click(102.0, 1_150), 400, 5.0));
        assert!(!is_double(first, click(102.0, 1_600), 400, 5.0));
        // The divider was dragged in between.
        assert!(!is_double(first, click(120.0, 1_150), 400, 5.0));
    }
}
