//! The status bar under the main column, after accent's: the zoom of the view in front at its end,
//! which a click fits and a right-click offers Zoom to Fit and Zoom to 100 % for, or the size of
//! the grid's cells as a slider while the grid is in front. The bar fades with the rest of the
//! chrome in focus mode.
//!
//! Right above it lies the window's one operation bar ([`Progress`]), which any work holds while
//! it runs, whatever started it, and a work that can be stopped puts accent's Stop at the bar's
//! start beside it.

use crate::actions::label_of;
use crate::loading::OPENING;
use crate::window::Window;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How often the operation bar pulses while its work counts nothing, accent's, as GTK has no
/// progress bar that moves on its own.
const PULSE: Duration = Duration::from_millis(80);

pub struct Bar {
    row: gtk::Box,
    /// The zoom readout or, while the grid is in front, its size slider, in one place.
    end: gtk::Stack,
    /// The zoom readout, which is the control that fits it.
    zoom: gtk::Button,
    zoom_label: gtk::Label,
    /// The grid's cell size, as which of `grid::SIZES` it is.
    size: gtk::Scale,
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
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "colibri-bar-button"])
            .build();
        // Kept in the layout while it says nothing, so the bar is one height in every view and
        // the photo above it never moves as a video or the grid comes to the front.
        zoom.set_child_visible(false);
        let last = (crate::grid::SIZES.len() - 1) as f64;
        let size = gtk::Scale::builder()
            .adjustment(&gtk::Adjustment::new(0.0, 0.0, last, 1.0, 1.0, 0.0))
            .round_digits(0)
            .width_request(96)
            .tooltip_text("Thumbnail Size")
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .css_classes(["colibri-size"])
            .build();
        size.update_property(&[gtk::accessible::Property::Label("Thumbnail Size")]);
        let end = gtk::Stack::builder()
            .hhomogeneous(false)
            .hexpand(true)
            .halign(gtk::Align::End)
            .build();
        end.add_child(&zoom);
        end.add_child(&size);
        row.append(&end);
        Bar {
            row,
            end,
            zoom,
            zoom_label,
            size,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.row.upcast_ref()
    }

    /// Put the operation bar's Stop at the bar's start.
    pub fn hold_stop(&self, progress: &Progress) {
        self.row.prepend(&progress.stop);
    }

    /// The zoom of the view in front, "Fit" or "120 %", or `None` to show nothing.
    pub fn set_zoom(&self, text: Option<&str>) {
        if let Some(text) = text {
            self.zoom_label.set_label(text);
        }
        self.zoom.set_child_visible(text.is_some());
    }

    /// Show the grid's size slider in the readout's place while the grid is in front.
    pub fn set_grid(&self, grid: bool) {
        match grid {
            true => self.end.set_visible_child(&self.size),
            false => self.end.set_visible_child(&self.zoom),
        }
    }

    /// The grid's size slider, for the resize drill.
    #[cfg(feature = "bench")]
    pub fn size_slider(&self) -> &gtk::Scale {
        &self.size
    }

    /// Show the grid's cells at the size `at` of `grid::SIZES`.
    pub fn show_size(&self, at: usize) {
        self.size.set_value(at as f64);
    }

    /// Open Zoom to Fit and Zoom to 100 % upward from the readout on a right-click, for a photo,
    /// the press taken whatever the view, so it never reaches the window under the bar, and size
    /// the grid's cells from the slider, which starts at the config's size.
    pub fn connect(&self, window: &Rc<Window>) {
        self.show_size(crate::grid::nearest(f64::from(
            window.shell.config.borrow().grid_size,
        )));
        let weak = Rc::downgrade(window);
        self.size.connect_value_changed(move |size| {
            if let Some(window) = weak.upgrade() {
                window.size_grid(crate::grid::SIZES[size.value().round() as usize]);
            }
        });
        let weak = Rc::downgrade(window);
        crate::menu::on_right_click(&self.zoom, move |button, _| {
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
            crate::menu::popup(button, &menu, None).set_position(gtk::PositionType::Top);
        });
    }
}

/// The window's one operation bar, accent's: laid over the bottom of the main column so it reserves
/// no height, inset as the status bar's text is and lifted 4 px off it. It fades in once a work
/// has run for [`OPENING`], so a quick one never flashes it, fills where the work counts and pulses
/// otherwise, and goes at once as the last work holding it ends, before its toast. A work in the
/// background, the analysis pass, shows only while no work the user started holds it.
pub struct Progress {
    bar: gtk::ProgressBar,
    /// How many works hold the bar up.
    held: Cell<usize>,
    /// The pulse's timer, shared with it, as it clears the slot when it stops itself.
    pulsing: Rc<Cell<Option<glib::SourceId>>>,
    /// Stop, shown while the latest work that can be stopped holds the bar up.
    stop: gtk::Button,
    stoppable: RefCell<Weak<Hold>>,
    /// The latest work in the background, which gives way to the user's.
    behind: RefCell<Weak<Hold>>,
}

/// A work's hold on the operation bar, from its start until this drops: the bar comes up once the
/// work has run for [`OPENING`] and goes as the last hold drops.
pub struct Operation(Rc<Hold>);

struct Hold {
    progress: Rc<Progress>,
    /// Whether the bar came up for the work.
    up: Cell<bool>,
    /// How far the work says it has got, `None` while it counts nothing.
    fraction: Cell<Option<f64>>,
    /// What stops the work, which Stop calls once.
    stop: RefCell<Option<Box<dyn Fn()>>>,
    /// Whether the work runs in the background, so the user's works show over it.
    behind: bool,
}

impl Progress {
    pub fn new() -> Rc<Progress> {
        let bar = gtk::ProgressBar::builder()
            .margin_start(12)
            .margin_end(12)
            .margin_bottom(4)
            .valign(gtk::Align::End)
            .can_target(false)
            .build();
        // Added, as the builder's `css-classes` would take away its `horizontal`, which sizes it.
        bar.add_css_class("colibri-operation");
        // accent's Stop, a caption beside the line, which a work that can be stopped offers.
        let stop = gtk::Button::builder()
            .child(
                &gtk::Label::builder()
                    .label("Stop")
                    .css_classes(["caption", "dimmed"])
                    .build(),
            )
            .tooltip_text("Stop, keeping only the photos already saved")
            .focus_on_click(false)
            .valign(gtk::Align::Center)
            .visible(false)
            .css_classes(["flat", "colibri-bar-button"])
            .build();
        let progress = Rc::new(Progress {
            bar,
            held: Cell::new(0),
            pulsing: Rc::default(),
            stop,
            stoppable: RefCell::default(),
            behind: RefCell::default(),
        });
        let weak = Rc::downgrade(&progress);
        progress.stop.connect_clicked(move |button| {
            let hold = weak.upgrade().and_then(|p| p.stoppable.borrow().upgrade());
            if let Some(stop) = hold.and_then(|hold| hold.stop.take()) {
                stop();
            }
            button.set_visible(false);
        });
        progress
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.bar.upcast_ref()
    }

    /// A work starting now, which holds the bar from once it has run for [`OPENING`] until the
    /// answer drops, or at once where another of the user's works holds it up, so a work that
    /// takes over from another never has it go out between them.
    pub fn start(self: &Rc<Self>) -> Operation {
        self.hold(false)
    }

    /// A work in the background starting now, as [`start`](Self::start) but showing only while
    /// no other work holds the bar up.
    pub fn start_behind(self: &Rc<Self>) -> Operation {
        self.hold(true)
    }

    fn hold(self: &Rc<Self>, behind: bool) -> Operation {
        let hold = Rc::new(Hold {
            progress: self.clone(),
            up: Cell::new(false),
            fraction: Cell::new(None),
            stop: RefCell::default(),
            behind,
        });
        // Not at once where the bar is up for a work in the background alone, so a quick work of
        // the user's never takes the bar from it.
        let up = self.held.get() > usize::from(self.behind_up().is_some());
        if behind {
            self.behind.replace(Rc::downgrade(&hold));
        }
        if up {
            hold.raise();
            return Operation(hold);
        }
        let weak = Rc::downgrade(&hold);
        glib::timeout_add_local_once(OPENING, move || {
            if let Some(hold) = weak.upgrade() {
                hold.raise();
            }
        });
        Operation(hold)
    }

    /// Show the bar at `fraction`, or pulsing for `None`.
    fn put(&self, fraction: Option<f64>) {
        self.bar.add_css_class("up");
        match fraction {
            Some(fraction) => {
                self.stop();
                self.bar.set_fraction(fraction.clamp(0.0, 1.0));
            }
            None => self.pulse(),
        }
    }

    /// Pulse the bar, a pulse running left alone, as starting it again would hold the bar at the
    /// start of its trough.
    fn pulse(&self) {
        let running = self.pulsing.take().unwrap_or_else(|| {
            let (bar, slot) = (self.bar.downgrade(), self.pulsing.clone());
            glib::timeout_add_local(PULSE, move || {
                // A window closed under the work takes the bar out of its tree.
                match bar.upgrade().filter(|bar| bar.root().is_some()) {
                    Some(bar) => {
                        bar.pulse();
                        glib::ControlFlow::Continue
                    }
                    None => {
                        slot.take();
                        glib::ControlFlow::Break
                    }
                }
            })
        });
        self.pulsing.set(Some(running));
    }

    fn stop(&self) {
        if let Some(id) = self.pulsing.take() {
            id.remove();
        }
    }

    /// A hold let go, the bar gone at once with the last of them, or back to the work in the
    /// background where that is the one left.
    fn release(&self) {
        self.held.set(self.held.get().saturating_sub(1));
        if self.held.get() == 0 {
            self.stop();
            self.bar.remove_css_class("up");
            self.bar.set_fraction(0.0);
        } else if let Some(behind) = self.behind_up().filter(|_| self.held.get() == 1) {
            self.put(behind.fraction.get());
        }
    }

    /// The work in the background while it holds the bar up.
    fn behind_up(&self) -> Option<Rc<Hold>> {
        self.behind.borrow().upgrade().filter(|hold| hold.up.get())
    }

    /// Show Stop while the latest work that can be stopped holds the bar up and has not been
    /// stopped.
    fn offer_stop(&self) {
        let hold = self.stoppable.borrow().upgrade();
        let offered = hold.is_some_and(|hold| hold.up.get() && hold.stop.borrow().is_some());
        self.stop.set_visible(offered);
    }

    /// Whether Stop shows, for the drills.
    #[cfg(feature = "bench")]
    pub fn stop_shown(&self) -> bool {
        self.stop.is_visible()
    }

    /// Press Stop, for the drills.
    #[cfg(feature = "bench")]
    pub fn press_stop(&self) {
        self.stop.emit_clicked();
    }

    /// What the bar shows, for the drills: `off` while it is faded out, `pulse`, or how far along
    /// it is.
    #[cfg(feature = "bench")]
    pub fn shown(&self) -> String {
        let pulsing = self.pulsing.take();
        let shown = match (self.bar.has_css_class("up"), pulsing.is_some()) {
            (false, _) => "off".to_string(),
            (true, true) => "pulse".to_string(),
            (true, false) => format!("{:.2}", self.bar.fraction()),
        };
        self.pulsing.set(pulsing);
        shown
    }
}

impl Hold {
    /// Bring the bar up for the work.
    fn raise(&self) {
        self.up.set(true);
        self.progress.held.set(self.progress.held.get() + 1);
        if self.shows() {
            self.progress.put(self.fraction.get());
        }
        self.progress.offer_stop();
    }

    /// Whether the bar shows the work: one the user started, or one in the background that alone
    /// holds the bar up.
    fn shows(&self) -> bool {
        !self.behind || self.progress.held.get() == 1
    }
}

impl Operation {
    /// Offer Stop beside the bar while the work holds it up, which calls `stop` once.
    pub fn stoppable(&self, stop: impl Fn() + 'static) {
        self.0.stop.replace(Some(Box::new(stop)));
        self.0.progress.stoppable.replace(Rc::downgrade(&self.0));
        self.0.progress.offer_stop();
    }

    /// How far the work has got, from 0 to 1, which fills the bar in place of its pulse.
    pub fn fill(&self, fraction: f64) {
        self.0.fraction.set(Some(fraction));
        if self.0.up.get() && self.0.shows() {
            self.0.progress.put(Some(fraction));
        }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // Down first, so the bar never goes back to the very work in the background ending.
        if self.0.up.replace(false) {
            self.0.progress.release();
        }
        // A work that ended can no longer be stopped.
        self.0.stop.take();
        self.0.progress.offer_stop();
    }
}

/// A zoom as the readout says it, accent's image tab's: "Fit" while fitted, else whole percent.
pub fn zoom_text(zoom: Option<f64>) -> String {
    match zoom {
        Some(zoom) => format!("{} %", (zoom * 100.0).round() as i64),
        None => "Fit".to_string(),
    }
}

/// The bar's own CSS: accent's padding, a button and a slider held to the caption's line, where
/// Adwaita's button minimum would make the bar 46 px tall in place of 29, and the operation bar
/// fading in but going at once. A scroller of the main column draws no line where it meets the bar, which
/// Adwaita's undershoot draws while there is more below.
pub fn css() -> &'static str {
    ".colibri-statusbar { padding: 6px 12px; } \
     .colibri-bar-button { min-height: 0; padding: 0 6px; border-radius: 6px; } \
     .colibri-size { min-height: 0; padding: 0 6px; } \
     .colibri-size > trough > slider { min-width: 14px; min-height: 14px; margin: -5px; } \
     .colibri-operation { opacity: 0; } \
     .colibri-operation.up { opacity: 1; transition: opacity 250ms ease; } \
     .colibri-main scrolledwindow > undershoot.bottom { box-shadow: none; background: none; }"
}
