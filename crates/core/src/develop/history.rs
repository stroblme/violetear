//! A photo's edits as the session holds them: its adjustments, the steps to undo and redo, and
//! what was last saved, none of it written anywhere.

use super::{Params, looks};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct History {
    params: Params,
    undo: Vec<Params>,
    redo: Vec<Params>,
    /// The control the step under way is for, whose further changes join it, as a slider's drag
    /// is one step, and what there was to redo before it.
    step: Option<(&'static str, Vec<Params>)>,
    /// What a save last wrote, so a photo saved as it stands has nothing unsaved.
    saved: Option<Params>,
    /// The adjustments as they were before each look was last laid, by the look's index in
    /// `looks()`, which taking that look off puts its values back from.
    befores: HashMap<usize, Params>,
    /// What the photo's adjustments start at, a RAW's baseline or the identity, which is no edit.
    baseline: Params,
}

impl History {
    /// The history of a photo whose adjustments start at `baseline`.
    pub fn starting(baseline: Params) -> History {
        History {
            params: baseline.clone(),
            baseline,
            ..History::default()
        }
    }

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
        if (self.step.as_ref()).is_none_or(|(of, _)| *of != step) {
            self.end_step();
            self.undo.push(self.params.clone());
            self.step = Some((step, std::mem::take(&mut self.redo)));
        }
        self.params = next;
        true
    }

    /// End the step under way, so the next change is a step of its own. One that ends where it
    /// began is none, as if nothing had changed, and the answer is whether it was.
    pub fn end_step(&mut self) -> bool {
        let Some((_, redo)) = self.step.take() else {
            return false;
        };
        let none = self.undo.last() == Some(&self.params);
        if none {
            self.undo.pop();
            self.redo = redo;
        }
        none
    }

    /// Whether there is a step to undo and one to redo.
    pub fn can(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    pub fn undo(&mut self) -> bool {
        self.end_step();
        let Some(before) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(&mut self.params, before));
        true
    }

    pub fn redo(&mut self) -> bool {
        self.end_step();
        let Some(after) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.params, after));
        true
    }

    /// Take the look `index` off where the photo holds it, putting back its values as they were
    /// before it, or else lay it in place of every look the photo holds, as one step either way.
    pub fn look(&mut self, index: usize) {
        let looks = looks();
        let on = looks[index].holds(&self.params);
        let mut next = self.params.clone();
        for (i, look) in looks.iter().enumerate() {
            if look.holds(&self.params) && (i == index || !on) {
                let before = self.befores.get(&i);
                look.take_off(&mut next, before.unwrap_or(&self.baseline));
            }
        }
        if !on {
            self.befores.insert(index, next.clone());
            looks[index].lay(&mut next);
        }
        self.end_step();
        self.change("look", |p| *p = next);
        self.end_step();
    }

    /// Note that `params` were saved.
    pub fn saved(&mut self, params: &Params) {
        self.saved = Some(params.clone());
    }

    /// Whether the photo is edited and not saved as it now stands.
    pub fn unsaved(&self) -> bool {
        self.params != self.baseline && self.saved.as_ref() != Some(&self.params)
    }
}

/// `settings` laid onto a photo whose adjustments are `own`, which keeps its spots and geometry.
pub fn onto(settings: &Params, own: &Params) -> Params {
    Params {
        retouch: own.retouch.clone(),
        geometry: own.geometry,
        ..settings.portable()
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
    fn a_step_that_ends_where_it_began_is_none() {
        let mut h = History::default();
        let contrast = |v: f32| move |p: &mut Params| p.tone.contrast = v;
        h.change("contrast", contrast(0.5));
        h.change("exposure", |p| p.exposure = 1.0);
        assert!(h.undo());
        // Away and back, which leaves what was undone before it to redo.
        h.change("contrast", contrast(0.8));
        h.change("contrast", contrast(0.5));
        h.end_step();
        assert_eq!(h.can(), (true, true));
        // One that another control's change ends, or an Undo that then takes back the step before.
        h.change("contrast", contrast(0.8));
        h.change("contrast", contrast(0.5));
        h.change("vibrance", |p| p.color.vibrance = 0.1);
        h.change("vibrance", |p| p.color.vibrance = 0.0);
        assert!(h.undo());
        assert_eq!(*h.params(), Params::default());
        assert!(!h.undo());
    }

    /// The index of the built-in look `name`.
    fn look(name: &str) -> usize {
        looks().iter().position(|l| l.name == name).unwrap()
    }

    /// The looks `h`'s photo shows as on.
    fn shown(h: &History) -> Vec<&'static str> {
        let looks = looks().iter();
        looks
            .filter(|l| l.holds(h.params()))
            .map(|l| l.name)
            .collect()
    }

    #[test]
    fn a_look_shows_while_held_and_a_second_click_puts_back_only_its_values() {
        let mut h = History::default();
        h.change("contrast", |p| p.tone.contrast = 0.3);
        h.look(look("Black & White"));
        h.change("exposure", |p| p.exposure = 0.5);
        assert_eq!(shown(&h), ["Black & White"], "a later edit keeps it on");
        h.change("temperature", |p| p.white_balance.temperature = 0.2);
        h.change("vibrance", |p| p.color.vibrance = 0.1);
        assert_eq!(shown(&h), ["Black & White", "Warm"]);
        h.look(look("Black & White"));
        let p = h.params();
        assert_eq!(
            (p.color.saturation, p.tone.contrast, p.exposure),
            (0.0, 0.3, 0.5)
        );
        assert_eq!(shown(&h), ["Warm"]);
        assert!(h.undo());
        assert_eq!(shown(&h), ["Black & White", "Warm"]);
        assert!(h.redo());
        assert_eq!(shown(&h), ["Warm"]);
    }

    #[test]
    fn a_look_laid_replaces_the_looks_shown() {
        let mut h = History::default();
        h.change("exposure", |p| p.exposure = 0.5);
        let edited = h.params().clone();
        h.look(look("Black & White"));
        h.look(look("Cool"));
        assert_eq!(shown(&h), ["Cool"]);
        assert_eq!(h.params().color.saturation, 0.0, "Black & White went");
        h.look(look("Cool"));
        assert_eq!(*h.params(), edited, "taken off, back to before both");
        assert!(h.undo() && h.undo());
        assert_eq!(shown(&h), ["Black & White"]);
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
