//! A photo's edits as the session holds them: its adjustments, the steps to undo and redo, and
//! what was last saved, none of it written anywhere.

use colibri_core::develop::Params;

#[derive(Debug, Default)]
pub struct History {
    params: Params,
    undo: Vec<Params>,
    redo: Vec<Params>,
    /// The control the step under way is for, whose further changes join it, as a slider's drag
    /// is one step.
    step: Option<&'static str>,
    /// What a save last wrote, so a photo saved as it stands has nothing unsaved.
    saved: Option<Params>,
    /// The last look by its index in `develop::looks()`, with the adjustments before it and with
    /// it, so the next look replaces it and a second click takes it off while nothing else has
    /// changed.
    look: Option<(usize, Params, Params)>,
}

impl History {
    pub fn params(&self) -> &Params {
        &self.params
    }

    /// Change the adjustments, as part of the step under way when it is for the same `step`,
    /// else as a new step. The answer is whether anything changed.
    pub fn change(&mut self, step: &'static str, change: impl FnOnce(&mut Params)) -> bool {
        let mut next = self.params.clone();
        change(&mut next);
        if next == self.params {
            return false;
        }
        if self.step != Some(step) {
            self.undo.push(std::mem::replace(&mut self.params, next));
            self.redo.clear();
            self.step = Some(step);
        } else {
            self.params = next;
        }
        true
    }

    /// End the step under way, so the next change is a step of its own.
    pub fn end_step(&mut self) {
        self.step = None;
    }

    /// Whether there is a step to undo and one to redo.
    pub fn can(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    pub fn undo(&mut self) -> bool {
        let Some(before) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.params, before));
        self.step = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(after) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.params, after));
        self.step = None;
        true
    }

    /// The look laid on last, while nothing has changed since.
    pub fn applied_look(&self) -> Option<usize> {
        let look = self.look.as_ref();
        look.filter(|(_, _, after)| *after == self.params)
            .map(|(index, ..)| *index)
    }

    /// Lay `look`, the look `index`, onto the adjustments as one step, in place of the last look
    /// where nothing has changed since it, so looks tried in turn never pile up. Where that last
    /// look is this one, it is taken off again instead.
    pub fn look(&mut self, index: usize, look: fn(&mut Params)) {
        let (base, again) = match &self.look {
            Some((last, before, after)) if *after == self.params => {
                (before.clone(), *last == index)
            }
            _ => (self.params.clone(), false),
        };
        let mut next = base.clone();
        if !again {
            look(&mut next);
        }
        self.end_step();
        let changed = self.change("look", |p| *p = next.clone());
        self.end_step();
        // A look taken off stays the last, so an undo of that shows it on again.
        if changed && !again {
            self.look = Some((index, base, next));
        }
    }

    /// Note that `params` were saved.
    pub fn saved(&mut self, params: &Params) {
        self.saved = Some(params.clone());
    }

    /// Whether the photo is edited and not saved as it now stands.
    pub fn unsaved(&self) -> bool {
        self.params != Params::default() && self.saved.as_ref() != Some(&self.params)
    }
}

/// What a preset or a paste carries from `params`: everything but the spots and the geometry,
/// which belong to the photo they were placed on.
pub fn portable(params: &Params) -> Params {
    Params {
        retouch: Default::default(),
        geometry: Default::default(),
        ..params.clone()
    }
}

/// `settings` laid onto a photo whose adjustments are `own`, which keeps its spots and geometry.
pub fn onto(settings: &Params, own: &Params) -> Params {
    Params {
        retouch: own.retouch.clone(),
        geometry: own.geometry,
        ..portable(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_is_one_step_and_another_control_starts_the_next() {
        let mut h = History::default();
        for v in [0.1, 0.2, 0.3] {
            assert!(h.change("exposure", |p| p.exposure = v));
        }
        assert!(!h.change("exposure", |p| p.exposure = 0.3), "no change");
        h.change("contrast", |p| p.tone.contrast = 0.5);
        h.end_step();
        h.change("contrast", |p| p.tone.contrast = 0.6);
        assert!(h.unsaved());

        assert!(h.undo());
        assert_eq!(h.params().tone.contrast, 0.5);
        assert!(h.undo());
        assert_eq!((h.params().exposure, h.params().tone.contrast), (0.3, 0.0));
        assert!(h.undo());
        assert_eq!(*h.params(), Params::default());
        assert!(!h.undo() && !h.unsaved());

        assert!(h.redo());
        assert_eq!(h.params().exposure, 0.3);
        // A change after an undo drops what was undone.
        h.change("exposure", |p| p.exposure = 1.0);
        assert!(!h.redo());
    }

    #[test]
    fn a_look_replaces_the_last_look_unless_something_changed_since() {
        let mut h = History::default();
        h.change("exposure", |p| p.exposure = 0.5);
        h.look(0, |p| p.color.saturation = -1.0);
        h.look(1, |p| p.white_balance.temperature = 0.2);
        assert_eq!(h.params().color.saturation, 0.0, "the first look went");
        assert_eq!(
            (h.params().exposure, h.params().white_balance.temperature),
            (0.5, 0.2)
        );
        assert_eq!(h.applied_look(), Some(1));
        h.change("contrast", |p| p.tone.contrast = 0.3);
        assert_eq!(h.applied_look(), None, "a change bakes the look in");
        h.look(2, |p| p.color.vibrance = 0.4);
        assert_eq!(
            h.params().white_balance.temperature,
            0.2,
            "kept under a change"
        );
        assert!(h.undo());
        assert_eq!(
            (h.params().color.vibrance, h.params().tone.contrast),
            (0.0, 0.3)
        );
    }

    #[test]
    fn a_second_click_takes_the_look_off_as_a_step_of_its_own() {
        let mut h = History::default();
        h.change("exposure", |p| p.exposure = 0.5);
        h.end_step();
        h.look(3, |p| p.tone.contrast = 0.2);
        h.look(3, |p| p.tone.contrast = 0.2);
        assert_eq!((h.params().exposure, h.params().tone.contrast), (0.5, 0.0));
        assert_eq!(h.applied_look(), None);
        assert!(h.undo());
        assert_eq!((h.params().tone.contrast, h.applied_look()), (0.2, Some(3)));
        // A look the adjustments hold already changes nothing, so it shows as no look laid on.
        h.change("contrast", |p| p.tone.contrast = 0.1);
        h.look(4, |p| p.tone.contrast = 0.1);
        assert_eq!(h.applied_look(), None);
    }

    #[test]
    fn a_save_leaves_nothing_unsaved_until_the_next_change() {
        let mut h = History::default();
        h.change("exposure", |p| p.exposure = 0.5);
        let now = h.params().clone();
        h.saved(&now);
        assert!(!h.unsaved());
        h.change("exposure", |p| p.exposure = 0.6);
        assert!(h.unsaved());
    }

    #[test]
    fn settings_carry_everything_but_the_spots_and_the_geometry() {
        let mut theirs = Params {
            exposure: 1.0,
            ..Params::default()
        };
        theirs.geometry.rotate = 1;
        let mut own = Params::default();
        own.geometry.straighten = 2.0;
        let laid = onto(&theirs, &own);
        assert_eq!(laid.exposure, 1.0);
        assert_eq!(laid.geometry, own.geometry);
    }
}
