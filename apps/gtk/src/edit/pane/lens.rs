//! The Lens Correction group: the photo's LensFun profile with what it corrects, which work only
//! where LensFun knows the lens, and a vignetting amount that works on any photo.

use super::Pane;
use crate::edit::sliders::LENS;
use adw::prelude::*;
use std::rc::Rc;
use violetear_core::develop::Params;

/// A switch of the group: the step it makes, its title, and the field it reads and writes.
type Switch = (
    &'static str,
    &'static str,
    fn(&Params) -> bool,
    fn(&mut Params, bool),
);

/// The profile's switch first, then what the profile corrects.
const SWITCHES: [Switch; 4] = [
    (
        "lens-profile",
        "Profile Correction",
        |p| p.lens.enabled,
        |p, on| p.lens.enabled = on,
    ),
    (
        "lens-distortion",
        "Distortion",
        |p| p.lens.distortion,
        |p, on| p.lens.distortion = on,
    ),
    (
        "lens-tca",
        "Chromatic Aberration",
        |p| p.lens.tca,
        |p, on| p.lens.tca = on,
    ),
    (
        "lens-vignetting",
        "Vignetting",
        |p| p.lens.vignetting,
        |p, on| p.lens.vignetting = on,
    ),
];

impl Pane {
    pub(super) fn lens(self: &Rc<Self>, group: &gtk::ListBox) {
        for (step, title, _, set) in SWITCHES {
            let row = adw::SwitchRow::builder()
                .use_markup(false)
                .title(title)
                .build();
            let weak = Rc::downgrade(self);
            row.connect_active_notify(move |row| {
                let Some(pane) = weak.upgrade().filter(|p| !p.quiet.get()) else {
                    return;
                };
                if let Some(edit) = pane.edit.borrow().upgrade() {
                    let on = row.is_active();
                    edit.change(step, |p| set(p, on));
                    edit.end_step();
                }
            });
            group.append(&row);
            self.switches.borrow_mut().push(row);
        }
        self.sliders(group, LENS);
    }

    /// Leave the profile unsaid until the photo's first render finds it.
    pub fn forget_lens_profile(&self) {
        if let Some(row) = self.switches.borrow().first() {
            row.set_subtitle("");
        }
        self.profile.set(false);
    }

    /// Show the photo's lens profile, `None` where LensFun holds none.
    pub fn show_lens_profile(&self, profile: Option<&str>) {
        let switches = self.switches.borrow();
        if let Some(row) = switches.first() {
            row.set_subtitle(profile.unwrap_or("No profile for this lens"));
        }
        self.profile.set(profile.is_some());
        drop(switches);
        self.refresh_lens(&self.params());
    }

    /// Set the switches to `params`, the profile's only where there is one and the others only
    /// while it is on, writing nothing back.
    pub(super) fn refresh_lens(&self, params: &Params) {
        let quiet = self.quiet.replace(true);
        let profile = self.profile.get();
        for (i, (row, (_, _, get, _))) in self.switches.borrow().iter().zip(SWITCHES).enumerate() {
            row.set_active(get(params));
            row.set_sensitive(profile && (i == 0 || params.lens.enabled));
        }
        self.quiet.set(quiet);
    }
}
