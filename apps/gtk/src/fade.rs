//! Focus mode, after the chrome half of accent's `fade.rs` at its Medium level: the header bars,
//! the tab bar and the sidebar's panes fade while photos are stepped through from the keyboard,
//! and come back the moment attention leaves them.
//!
//! They fade by a CSS opacity transition on `.chrome-hidden`, opacity only, so nothing moves and
//! every widget keeps its size and focus order. GTK runs no stylesheet transition while
//! `gtk-enable-animations` is off, so then the class toggles at once.

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

/// How long the chrome takes to fade out or come back, accent's.
const RAMP_MS: u32 = 250;

/// The fade's CSS, once for the display.
pub fn css() -> String {
    format!(
        ".chrome-fade {{ transition: opacity {RAMP_MS}ms ease; }} .chrome-hidden {{ opacity: 0; }}"
    )
}

/// Fade the chrome, unless focus mode is off or something open needs it, a dialog or a popover
/// holding the keyboard. The views that step through photos call this on each step they take.
pub fn hide(window: &Window) {
    if !window.shell.config.borrow().focus_mode || busy(window) {
        return;
    }
    for widget in window.chrome() {
        widget.add_css_class("chrome-hidden");
    }
}

/// Bring back whatever [`hide`] faded.
pub fn show(window: &Window) {
    for widget in window.chrome() {
        widget.remove_css_class("chrome-hidden");
    }
}

/// Whether a dialog is up or a popover has the keyboard, which the chrome stays up for.
fn busy(window: &Window) -> bool {
    window.window.visible_dialog().is_some()
        || focus(window).is_some_and(|w| w.ancestor(gtk::Popover::static_type()).is_some())
}

/// Whether the keyboard is on the photos: in the main column's tabs, and neither in a popover
/// there nor in a text being typed into, such as the grid's search or a terminal.
fn on_photos(window: &Window, widget: &gtk::Widget) -> bool {
    widget.is_ancestor(&window.tabs)
        && widget.ancestor(gtk::Popover::static_type()).is_none()
        && !widget.is::<gtk::Editable>()
        && !widget.is::<vte4::Terminal>()
}

/// `Root` and `GtkWindow` both spell this `focus`, so the window's one is named here once.
fn focus(window: &Window) -> Option<gtk::Widget> {
    gtk::prelude::GtkWindowExt::focus(&window.window)
}

/// Hide the chrome on a step through the photos, and bring it back on pointer motion, a wheel or
/// touchpad scroll, Escape, the keyboard leaving the photos, and a dialog. Hover is never the
/// only way back, or a keyboard-only user would be stuck.
pub fn install(window: &Rc<Window>) {
    for widget in window.chrome() {
        widget.add_css_class("chrome-fade");
    }
    let win = &window.window;
    let weak = Rc::downgrade(window);

    // GTK also reports motion when the widget under a pointer at rest changes, so only an event
    // that moved the pointer counts.
    let motion = gtk::EventControllerMotion::new();
    let last = Cell::new(None);
    motion.connect_motion({
        let weak = weak.clone();
        move |_, x, y| {
            if last.replace(Some((x, y))) != Some((x, y))
                && let Some(window) = weak.upgrade()
            {
                show(&window);
            }
        }
    });
    win.add_controller(motion);

    // A touchpad scroll need not move the pointer at all. Capture, so a scroller that takes the
    // event on its way down cannot hide it, and the event goes on to it untouched.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    scroll.connect_scroll({
        let weak = weak.clone();
        move |_, _, _| {
            if let Some(window) = weak.upgrade() {
                show(&window);
            }
            glib::Propagation::Proceed
        }
    });
    win.add_controller(scroll);

    // Heard at the window, before the view it goes to can use it up.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let weak = weak.clone();
        move |_, key, _, state| {
            let Some(window) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape {
                show(&window);
            } else if navigates(key, state)
                && focus(&window).is_some_and(|w| on_photos(&window, &w))
            {
                hide(&window);
            }
            glib::Propagation::Proceed
        }
    });
    win.add_controller(keys);

    // The keyboard going from one photo to the next stays on the photos, which is a step, not a
    // change of focus.
    win.connect_notify_local(Some("focus-widget"), {
        let weak = weak.clone();
        move |_, _| {
            if let Some(window) = weak.upgrade()
                && !focus(&window).is_some_and(|w| on_photos(&window, &w))
            {
                show(&window);
            }
        }
    });
    win.connect_visible_dialog_notify(move |win| {
        if let Some(window) = weak.upgrade().filter(|_| win.visible_dialog().is_some()) {
            show(&window);
        }
    });
}

/// Whether `key` steps through photos: the arrows, Page Up and Down, Home, End and Space alone or
/// with Shift or Ctrl, and the culling keys alone (`0`–`9`, `P`, `X`, `U`). Alt and Super make a
/// command, and Ctrl a culling key's chord.
pub fn navigates(key: gdk::Key, state: gdk::ModifierType) -> bool {
    use gdk::{Key, ModifierType as M};
    if state.intersects(M::ALT_MASK | M::SUPER_MASK | M::META_MASK | M::HYPER_MASK) {
        return false;
    }
    match key {
        Key::Up | Key::Down | Key::Left | Key::Right => true,
        Key::KP_Up | Key::KP_Down | Key::KP_Left | Key::KP_Right => true,
        Key::Home | Key::End | Key::Page_Up | Key::Page_Down => true,
        Key::KP_Home | Key::KP_End | Key::KP_Page_Up | Key::KP_Page_Down => true,
        Key::space | Key::KP_Space => true,
        _ => {
            !state.contains(M::CONTROL_MASK)
                && key
                    .to_unicode()
                    .is_some_and(|c| matches!(c.to_ascii_lowercase(), '0'..='9' | 'p' | 'x' | 'u'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::navigates;
    use gtk::gdk::{Key, ModifierType as M};

    #[test]
    fn a_step_is_a_navigation_key_or_a_culling_key_alone() {
        for key in [Key::Down, Key::Page_Up, Key::Home, Key::space] {
            for state in [M::empty(), M::SHIFT_MASK, M::CONTROL_MASK, M::LOCK_MASK] {
                assert!(navigates(key, state), "{key:?} {state:?}");
            }
            assert!(!navigates(key, M::ALT_MASK), "{key:?} with Alt");
        }
        for key in [Key::_0, Key::_5, Key::_9, Key::KP_3, Key::p, Key::X, Key::u] {
            assert!(navigates(key, M::empty()), "{key:?}");
            assert!(!navigates(key, M::CONTROL_MASK), "{key:?} with Ctrl");
        }
        for key in [Key::a, Key::q, Key::Return, Key::Tab, Key::Escape, Key::F9] {
            assert!(!navigates(key, M::empty()), "{key:?}");
        }
    }
}
