//! The window's history of culling and metadata writes, which Undo and Redo walk wherever the
//! loupe is not in front: ratings, flags and labels, the Info pane's edits, a place cleared, a
//! geotag and a batch rename.
//!
//! Each step is the pair of closures that put the photos back as they were and as the step left
//! them, the same writes the toasts' Undo makes. A new step drops the steps undone before it, the
//! oldest step goes past [`KEPT`], and every step goes with the library it was made in.

use crate::toasts::Toast;
use crate::window::Window;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How many steps the history keeps.
const KEPT: usize = 100;

/// A write back or forth.
type Walk = Rc<dyn Fn(&Rc<Window>)>;

struct Step {
    id: u64,
    undo: Walk,
    redo: Walk,
}

#[derive(Default)]
pub struct History {
    done: RefCell<Vec<Step>>,
    undone: RefCell<Vec<Step>>,
    /// The steps a toast undid before others, with no redo, kept in case that undo fails.
    aside: RefCell<Vec<Step>>,
    /// The id the next step gets.
    next: Cell<u64>,
}

impl History {
    /// Keep a step that `undo` takes back and `redo` makes again, dropping the steps undone
    /// before it, and answer its id.
    fn push(
        &self,
        undo: impl Fn(&Rc<Window>) + 'static,
        redo: impl Fn(&Rc<Window>) + 'static,
    ) -> u64 {
        let id = self.next.get();
        self.next.set(id + 1);
        self.undone.borrow_mut().clear();
        self.aside.borrow_mut().clear();
        let mut done = self.done.borrow_mut();
        done.push(Step {
            id,
            undo: Rc::new(undo),
            redo: Rc::new(redo),
        });
        if done.len() > KEPT {
            done.remove(0);
        }
        id
    }

    /// Whether there is a step to undo and one to redo.
    pub fn can(&self) -> (bool, bool) {
        (
            !self.done.borrow().is_empty(),
            !self.undone.borrow().is_empty(),
        )
    }

    /// Take the step `id`, made before others, out of the steps to undo, and answer its undo.
    fn take(&self, id: u64) -> Option<Walk> {
        let mut done = self.done.borrow_mut();
        let at = done.iter().position(|s| s.id == id)?;
        let step = done.remove(at);
        let undo = step.undo.clone();
        self.aside.borrow_mut().push(step);
        Some(undo)
    }

    /// Put the step `id` back where it was before a walk whose writes failed, an undo with `undo`
    /// true and a redo with it false, so the next walk that way tries it again. A step a newer one
    /// dropped meanwhile stays gone.
    fn failed(&self, id: u64, undo: bool) {
        let mut aside = self.aside.borrow_mut();
        if let Some(at) = aside.iter().position(|s| s.id == id) {
            let mut done = self.done.borrow_mut();
            // Before the steps made after it.
            let place = done.partition_point(|s| s.id < id);
            return done.insert(place, aside.remove(at));
        }
        let (from, to) = match undo {
            true => (&self.undone, &self.done),
            false => (&self.done, &self.undone),
        };
        let mut from = from.borrow_mut();
        if let Some(at) = from.iter().position(|s| s.id == id) {
            to.borrow_mut().push(from.remove(at));
        }
    }

    /// Forget every step, as the library they were made in goes.
    pub fn clear(&self) {
        self.done.borrow_mut().clear();
        self.undone.borrow_mut().clear();
        self.aside.borrow_mut().clear();
    }
}

impl Window {
    /// Keep a step in the window's history that `undo` takes back and `redo` makes again, and
    /// answer its id, which a toast's Undo names.
    pub(crate) fn record(
        &self,
        undo: impl Fn(&Rc<Window>) + 'static,
        redo: impl Fn(&Rc<Window>) + 'static,
    ) -> u64 {
        let id = self.history.push(undo, redo);
        self.sync_front();
        id
    }

    /// Put the step `id` back where it was before an undo, or with `undo` false a redo, whose
    /// writes failed, so the next walk that way tries it again.
    pub(crate) fn walk_failed(&self, id: u64, undo: bool) {
        self.history.failed(id, undo);
        self.sync_front();
    }

    /// Undo the last step of the window's history, or redo the last undone one with `back`
    /// false.
    pub(crate) fn walk_history(self: &Rc<Self>, back: bool) {
        let (from, to) = match back {
            true => (&self.history.done, &self.history.undone),
            false => (&self.history.undone, &self.history.done),
        };
        let Some(step) = from.borrow_mut().pop() else {
            return;
        };
        let walk = match back {
            true => step.undo.clone(),
            false => step.redo.clone(),
        };
        to.borrow_mut().push(step);
        walk(self);
        self.sync_front();
    }

    /// Undo the step `id`, as its toast's Undo does: the last one as `Ctrl+Z` would, one made
    /// before others with no redo, as the steps after it start from what it left, and nothing
    /// for one undone already or gone with its library.
    pub(crate) fn undo_step(self: &Rc<Self>, id: u64) {
        let last = self.history.done.borrow().last().map(|s| s.id);
        if last == Some(id) {
            return self.walk_history(true);
        }
        let Some(undo) = self.history.take(id) else {
            return;
        };
        undo(self);
        self.sync_front();
    }

    /// Say `said` in a toast whose Undo undoes the step `id`.
    pub(crate) fn toast_undo(self: &Rc<Self>, said: &str, id: u64) {
        let weak = Rc::downgrade(self);
        self.toasts.add(Toast::new(said).button("_Undo", move || {
            if let Some(window) = weak.upgrade() {
                window.undo_step(id);
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_drops_the_undone_ones_and_the_oldest_past_the_limit() {
        let history = History::default();
        assert_eq!(history.can(), (false, false));
        let first = history.push(|_| {}, |_| {});
        let step = history.done.borrow_mut().pop().unwrap();
        history.undone.borrow_mut().push(step);
        assert_eq!(history.can(), (false, true));
        for _ in 0..KEPT {
            history.push(|_| {}, |_| {});
        }
        assert_eq!(history.can(), (true, false));
        assert_eq!(history.done.borrow().len(), KEPT);
        assert!(history.done.borrow().iter().all(|s| s.id != first));
        history.clear();
        assert_eq!(history.can(), (false, false));
    }

    #[test]
    fn a_failed_undo_puts_its_step_back_to_be_undone_again() {
        let history = History::default();
        let id = history.push(|_| {}, |_| {});
        let step = history.done.borrow_mut().pop().unwrap();
        history.undone.borrow_mut().push(step);
        history.failed(id, true);
        assert_eq!(history.can(), (true, false));
        history.failed(id, false);
        assert_eq!(history.can(), (false, true));
    }

    /// A toast's Undo of a step made before others, whose writes fail, puts the step back among
    /// them, and one that lands leaves nothing to redo.
    #[test]
    fn a_failed_undo_of_an_earlier_step_puts_it_back_before_the_later_ones() {
        let history = History::default();
        let ids: Vec<u64> = (0..3).map(|_| history.push(|_| {}, |_| {})).collect();
        let done = || -> Vec<u64> { history.done.borrow().iter().map(|s| s.id).collect() };
        assert!(history.take(ids[1]).is_some());
        assert_eq!(done(), [ids[0], ids[2]]);
        assert_eq!(history.can(), (true, false), "it has no redo");
        history.failed(ids[1], true);
        assert_eq!(done(), ids);
    }
}
