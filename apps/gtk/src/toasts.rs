//! Up to [`MAX`] toasts at once, newest above oldest, after accent's.
//!
//! `AdwToastOverlay` shows one toast and queues the rest, so a newer toast waits behind every
//! older one. Each toast here has its own timeout instead, and a fourth takes the oldest away.
//!
//! The widgets use Adwaita's `toast` styling and announcements. Pointer hover or keyboard
//! focus pauses expiry, and Escape dismisses the newest.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// How many toasts stand at once.
const MAX: usize = 3;

/// What a toast says and offers.
pub struct Toast {
    title: String,
    button: Option<(String, Box<dyn Fn()>)>,
    /// Seconds before it goes by itself.
    timeout: u32,
}

impl Toast {
    /// A toast saying `title`, which goes after libadwaita's 5 s.
    pub fn new(title: &str) -> Self {
        Toast {
            title: title.to_string(),
            button: None,
            timeout: 5,
        }
    }

    /// A button saying `label` that runs `act`, the toast going with the press.
    pub fn button(mut self, label: &str, act: impl Fn() + 'static) -> Self {
        self.button = Some((label.to_string(), Box::new(act)));
        self
    }
}

/// The toasts over the window's content.
pub struct Toasts {
    overlay: gtk::Overlay,
    pile: Pile,
    /// What the pile stands above where it would cover it ([`Toasts::leave_free`]).
    free: Rc<glib::WeakRef<gtk::Widget>>,
    /// The toasts standing, newest first.
    up: RefCell<Vec<Rc<Up>>>,
}

/// A toast standing: its widget, and the timeout that takes it away unless something holds it.
pub struct Up {
    revealer: gtk::Revealer,
    seconds: u32,
    timer: RefCell<Option<glib::SourceId>>,
    held: Cell<u32>,
}

impl Toasts {
    /// The toasts over `child`, which stand at the bottom of it.
    pub fn new(child: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let pile: Pile = glib::Object::builder()
            .property("orientation", gtk::Orientation::Vertical)
            .property("spacing", 6)
            .property("halign", gtk::Align::Center)
            .property("valign", gtk::Align::End)
            .property("margin-start", 12)
            .property("margin-end", 12)
            .property("margin-bottom", 24)
            .build();
        pile.add_css_class("violetear-toasts");
        let overlay = gtk::Overlay::builder().child(child).build();
        overlay.add_overlay(&pile);
        let free = Rc::new(glib::WeakRef::new());
        let left = free.clone();
        overlay.connect_get_child_position(move |overlay, pile| above(overlay, pile, &left));
        let toasts = Rc::new(Toasts {
            overlay,
            pile,
            free,
            up: RefCell::default(),
        });
        // Escape takes the newest away, as it takes libadwaita's one toast, and goes on to the
        // window when none stands.
        let weak = Rc::downgrade(&toasts);
        let escape = gtk::ShortcutController::new();
        escape.add_shortcut(gtk::Shortcut::new(
            Some(gtk::KeyvalTrigger::new(
                gdk::Key::Escape,
                gdk::ModifierType::empty(),
            )),
            Some(gtk::CallbackAction::new(move |_, _| {
                let Some(toasts) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let newest = toasts.up.borrow().first().cloned();
                match newest {
                    Some(up) => {
                        toasts.dismiss(&up);
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            })),
        ));
        toasts.overlay.add_controller(escape);
        toasts
    }

    pub fn widget(&self) -> &gtk::Overlay {
        &self.overlay
    }

    /// Have the pile stand above the bar that `widget` is in, a button at the bottom of the window,
    /// while it shows and the window is so narrow that a toast would cover it.
    pub fn leave_free(&self, widget: &impl IsA<gtk::Widget>) {
        self.free.set(Some(widget.upcast_ref()));
        let overlay = self.overlay.downgrade();
        widget.connect_map(move |_| {
            if let Some(overlay) = overlay.upgrade() {
                overlay.queue_allocate();
            }
        });
    }

    /// Whether any toast stands, for the drills.
    #[cfg(feature = "bench")]
    pub fn up(&self) -> bool {
        !self.up.borrow().is_empty()
    }

    /// Put `toast` on top of the pile, and answer it, for [`Self::dismiss`], while it stands.
    pub fn add(self: &Rc<Self>, toast: Toast) -> Weak<Up> {
        let announcement = match &toast.button {
            Some((label, _)) => format!("{}. Action: {label}", toast.title),
            None => toast.title.clone(),
        };
        let up = self.draw(toast.title, toast.button, toast.timeout);
        for gone in push(&mut self.up.borrow_mut(), up.clone()) {
            hide(&gone);
        }
        self.pile.prepend(&up.revealer);
        up.revealer.set_reveal_child(true);
        self.start(&up);
        self.overlay
            .announce(&announcement, gtk::AccessibleAnnouncementPriority::Medium);
        Rc::downgrade(&up)
    }

    /// Wire toast controls and expiry, pausing timeout while hovered or focused.
    fn draw(
        self: &Rc<Self>,
        title: String,
        button: Option<(String, Box<dyn Fn()>)>,
        seconds: u32,
    ) -> Rc<Up> {
        let toast = gtk::Box::builder()
            .css_name("toast")
            .accessible_role(gtk::AccessibleRole::Alert)
            .build();
        toast.append(
            &gtk::Label::builder()
                .label(title)
                // A second line before it is cut, a line break of its own shown as a sign.
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .single_line_mode(true)
                .xalign(0.0)
                .hexpand(true)
                .margin_start(6)
                .margin_end(6)
                .css_classes(["heading"])
                .build(),
        );
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .halign(gtk::Align::Center)
            .child(&toast)
            .build();
        let up = Rc::new(Up {
            revealer,
            seconds,
            timer: RefCell::default(),
            held: Cell::new(0),
        });
        let (toasts, weak) = (Rc::downgrade(self), Rc::downgrade(&up));
        let dismiss = move || {
            if let (Some(toasts), Some(up)) = (toasts.upgrade(), weak.upgrade()) {
                toasts.dismiss(&up);
            }
        };
        if let Some((label, act)) = button {
            let pressed = gtk::Button::builder()
                .label(label)
                .use_underline(true)
                .valign(gtk::Align::Center)
                .focus_on_click(false)
                .can_shrink(true)
                .build();
            let dismiss = dismiss.clone();
            pressed.connect_clicked(move |_| {
                act();
                dismiss();
            });
            toast.append(&pressed);
        }
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Dismiss")
            .valign(gtk::Align::Center)
            .focus_on_click(false)
            .css_classes(["circular", "flat"])
            .build();
        close.connect_clicked(move |_| dismiss());
        toast.append(&close);

        let hold = {
            let (toasts, weak) = (Rc::downgrade(self), Rc::downgrade(&up));
            move |on: bool| {
                if let (Some(toasts), Some(up)) = (toasts.upgrade(), weak.upgrade()) {
                    toasts.hold(&up, on);
                }
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let (enter, leave) = (hold.clone(), hold.clone());
        motion.connect_enter(move |_, _, _| enter(true));
        motion.connect_leave(move |_| leave(false));
        let focus = gtk::EventControllerFocus::new();
        let enter = hold.clone();
        focus.connect_enter(move |_| enter(true));
        focus.connect_leave(move |_| hold(false));
        toast.add_controller(motion);
        toast.add_controller(focus);

        // Gone from the pile once it has slid away, at once where animations are off.
        up.revealer.connect_child_revealed_notify(|revealer| {
            if !revealer.reveals_child()
                && !revealer.is_child_revealed()
                && let Some(pile) = revealer.parent().and_downcast::<gtk::Box>()
            {
                pile.remove(revealer);
            }
        });
        up
    }

    /// Take `up` away before its time.
    pub fn dismiss(&self, up: &Rc<Up>) {
        self.up
            .borrow_mut()
            .retain(|standing| !Rc::ptr_eq(standing, up));
        hide(up);
    }

    /// Hold `up`'s timeout while `on`, and start it again once nothing holds it.
    fn hold(self: &Rc<Self>, up: &Rc<Up>, on: bool) {
        match on {
            true => {
                up.held.set(up.held.get() + 1);
                if let Some(timer) = up.timer.take() {
                    timer.remove();
                }
            }
            false => {
                up.held.set(up.held.get().saturating_sub(1));
                if up.held.get() == 0 {
                    self.start(up);
                }
            }
        }
    }

    fn start(self: &Rc<Self>, up: &Rc<Up>) {
        if up.timer.borrow().is_some() {
            return;
        }
        let (toasts, weak) = (Rc::downgrade(self), Rc::downgrade(up));
        let timer =
            glib::timeout_add_local_once(Duration::from_secs(up.seconds.into()), move || {
                if let (Some(toasts), Some(up)) = (toasts.upgrade(), weak.upgrade()) {
                    up.timer.take();
                    toasts.dismiss(&up);
                }
            });
        up.timer.replace(Some(timer));
    }
}

/// The part of `overlay` that `pile` stands in to leave the bar `free` is in free, `None` for all of
/// it where `free` does not show, lies beside the pile or stands too high up for it.
fn above(
    overlay: &gtk::Overlay,
    pile: &gtk::Widget,
    free: &glib::WeakRef<gtk::Widget>,
) -> Option<gdk::Rectangle> {
    let free = free.upgrade().filter(|w| w.is_mapped())?;
    let bar = free.parent()?.compute_bounds(overlay)?;
    let free = free.compute_bounds(overlay)?;
    let (width, height) = (overlay.width(), overlay.height());
    let pile = pile.measure(gtk::Orientation::Horizontal, -1).1.min(width);
    let covers = (width + pile) as f32 / 2.0 > free.x() && free.y() > height as f32 / 2.0;
    covers.then(|| gdk::Rectangle::new(0, 0, width, bar.y() as i32))
}

/// Slide `up` away, its timeout with it.
fn hide(up: &Up) {
    if let Some(timer) = up.timer.take() {
        timer.remove();
    }
    up.revealer.set_can_target(false);
    up.revealer.set_reveal_child(false);
}

/// Put `new` on top of `up`, newest first, and take off the oldest past [`MAX`].
fn push<T>(up: &mut Vec<T>, new: T) -> Vec<T> {
    up.insert(0, new);
    up.drain(MAX.min(up.len())..).collect()
}

mod imp {
    use gtk::glib;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct Pile;

    #[glib::object_subclass]
    impl ObjectSubclass for Pile {
        const NAME: &'static str = "VioletearToastPile";
        type Type = super::Pile;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Pile {}

    /// Pass presses between and beside toasts through to the window.
    impl WidgetImpl for Pile {
        fn contains(&self, _x: f64, _y: f64) -> bool {
            false
        }
    }

    impl BoxImpl for Pile {}
}

glib::wrapper! {
    /// The column the toasts stand in.
    pub struct Pile(ObjectSubclass<imp::Pile>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_goes_on_top_and_displaces_the_oldest() {
        let mut up = Vec::new();
        for title in ["one", "two", "three"] {
            assert!(push(&mut up, title).is_empty());
        }
        assert_eq!(push(&mut up, "four"), ["one"]);
        assert_eq!(up, ["four", "three", "two"]);
    }
}
