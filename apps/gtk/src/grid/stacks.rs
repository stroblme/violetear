//! Stacks in the grid: a RAW+JPEG pair or a burst as one cell, its top photo with a count, which
//! opens in place to show the others after it.
//!
//! The grid keeps the stacks of its last answer, so opening or closing one lays the store out
//! again without asking the library, and `S` switches between stacks and every photo on its own.
//!
//! A closed stack's top stands for its partners, the RAW beside its JPEG, so an edit of the top
//! reaches them too and both sidecars say the same, as darktable and Lightroom each read their
//! own. The rest of a burst is left as it was, since its shots are photos of their own. The
//! partners are kept by the top's item, so a rename of the pair, which the index hears of only
//! from the watcher, never parts them.

use super::Grid;
use crate::cull;
use crate::item::Item;
use gtk::gdk;
use gtk::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use violetear_core::Photo;
use violetear_core::stack::Stack;

/// One cell of the grid as an answer lays it out: the photo, how many photos the stack it heads
/// holds (0 for none) and whether it lies in a stack shown open.
pub type Row = (Photo, u32, bool);

impl Grid {
    /// Whether the grid shows stacks, as its toggle says.
    pub fn stacked(&self) -> bool {
        self.stacks.is_active()
    }

    /// Lay the store out from the last answer, each stack its top alone or, opened, its top and
    /// the rest after it, `same` saying that it lists the folder and the search it did.
    pub(super) fn lay_out(&self, same: bool) {
        let rows = rows(&self.answer.borrow(), &self.opened.borrow());
        let (left, placed) = self.merge(rows, self.answered.get(), same);
        let mut kept: HashSet<Item> = self.hide_partners(left, &placed);
        kept.extend(self.items());
        // The other views' photos stay waited for, as a scan of theirs may still name them as they
        // were.
        kept.extend(self.window.upgrade().map(|w| w.held()).unwrap_or_default());
        self.renamed.borrow_mut().left(&kept);
        self.landed(self.answered.get());
    }

    /// Keep an item for each partner a closed stack hides under its top's item in `placed`, by
    /// the path the answer gives the top: the item renamed away from its path, or the item `known`
    /// gives its path, the store's, a tab's or a partner's before, so an edit of the top reaches
    /// it. One renamed that the answer lacks for the moment stays its top's. Answers the partners'
    /// items.
    fn hide_partners(
        &self,
        mut known: HashMap<String, Item>,
        placed: &HashMap<String, Item>,
    ) -> HashSet<Item> {
        let ticket = self.answered.get();
        let opened = self.opened.borrow();
        let mut renamed = self.renamed.borrow_mut();
        let mut partners = HashMap::new();
        for stack in self.answer.borrow().iter() {
            let top = stack.top();
            let Some(item) = placed.get(&top.rel) else {
                continue;
            };
            if stack.photos.len() < 2 || opened.contains(&top.rel) {
                continue;
            }
            let hidden: Vec<Item> = (stack.photos[1..].iter())
                .filter(|photo| partners_by_name(&top.rel, &photo.rel))
                .map(|photo| match renamed.take(photo, &mut known) {
                    Some((item, false)) => item,
                    Some((item, true)) => {
                        item.update(photo.clone(), ticket);
                        item
                    }
                    None => Item::new(photo.clone()),
                })
                .collect();
            if !hidden.is_empty() {
                partners.insert(item.clone(), hidden);
            }
        }
        let mut hidden: HashSet<Item> = partners.values().flatten().cloned().collect();
        for (top, mut stay) in self.partners.take() {
            stay.retain(|item| renamed.waits(item) && !hidden.contains(item));
            stay.retain(|item| self.store.find(item).is_none());
            if !stay.is_empty() && self.store.find(&top).is_some() {
                hidden.extend(stay.iter().cloned());
                partners.entry(top).or_default().extend(stay);
            }
        }
        self.partners.replace(partners);
        hidden
    }

    /// Every photo of the last answer in its order, those closed stacks hide among them, as the
    /// geotag dialog places the whole folder.
    pub fn photos(&self) -> Vec<Photo> {
        let answer = self.answer.borrow();
        answer
            .iter()
            .flat_map(|s| s.photos.iter().cloned())
            .collect()
    }

    /// The stacks shown closed, each a cell of its top alone, which a deletion of the top takes
    /// whole where Delete Whole Stacks is on.
    pub fn closed(&self) -> Vec<Stack> {
        let opened = self.opened.borrow();
        (self.answer.borrow().iter())
            .filter(|s| s.photos.len() > 1 && !opened.contains(&s.top().rel))
            .cloned()
            .collect()
    }

    /// `items` with the partners each closed stack's top among them hides, which an edit of the
    /// top writes to as well.
    pub fn with_partners(&self, items: &[Item]) -> Vec<Item> {
        let partners = self.partners.borrow();
        let mut all = items.to_vec();
        let mut seen: HashSet<&Item> = items.iter().collect();
        for item in items {
            for partner in partners.get(item).into_iter().flatten() {
                if seen.insert(partner) {
                    all.push(partner.clone());
                }
            }
        }
        all
    }

    /// What `S` does in the grid: alone it switches between stacks and every photo on its own,
    /// and with Shift it opens or closes the stacks of the selected photos. Whether it was one.
    pub(crate) fn stack_key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        if !matches!(key, gdk::Key::s | gdk::Key::S) || !cull::alone(state) {
            return false;
        }
        match state.contains(gdk::ModifierType::SHIFT_MASK) {
            true => self.toggle_stacks(&self.selected()),
            false => self.stacks.set_active(!self.stacks.is_active()),
        }
        true
    }

    /// Open the stacks `items` lie in, or close them all where every one is open already, and
    /// select the first one's top. A stack opened for a pick of the Folders pane is then the
    /// user's to close.
    pub fn toggle_stacks(&self, items: &[Item]) {
        let rels: HashSet<String> = items.iter().map(Item::rel).collect();
        let tops: Vec<String> = (self.answer.borrow().iter())
            .filter(|s| s.photos.len() > 1 && s.photos.iter().any(|p| rels.contains(&p.rel)))
            .map(|s| s.top().rel.clone())
            .collect();
        let Some(first) = tops.first().cloned() else {
            return;
        };
        self.revealed.take();
        let mut opened = self.opened.borrow_mut();
        if tops.iter().all(|top| opened.contains(top)) {
            for top in &tops {
                opened.remove(top);
            }
        } else {
            opened.extend(tops);
        }
        drop(opened);
        self.lay_out(true);
        if let Some(top) = self.items().find(|i| i.photo().rel == first) {
            self.select(&top);
        }
    }
}

/// The cells `stacks` make with the stacks whose tops `opened` names shown open.
pub fn rows(stacks: &[Stack], opened: &HashSet<String>) -> Vec<Row> {
    let mut rows = Vec::with_capacity(stacks.len());
    for stack in stacks {
        let n = stack.photos.len() as u32;
        let open = n > 1 && opened.contains(&stack.top().rel);
        rows.push((stack.top().clone(), if n > 1 { n } else { 0 }, open));
        if open {
            rows.extend(stack.photos[1..].iter().map(|p| (p.clone(), 0, true)));
        }
    }
    rows
}

/// The top of the stack of `stacks` that the photo at `rel` lies in.
pub fn top_of(stacks: &[Stack], rel: &str) -> Option<String> {
    let mut stacks = stacks.iter();
    let stack = stacks.find(|s| s.photos.iter().any(|p| p.rel == rel))?;
    Some(stack.top().rel.clone())
}

/// Have `opened` name the stacks it holds by their tops in `stacks`, as another photo of a stack
/// heads it once it is the closest of a search by content.
pub fn follow_tops(opened: &mut HashSet<String>, stacks: &[Stack]) {
    if opened.is_empty() {
        return;
    }
    for stack in stacks.iter().filter(|s| s.photos.len() > 1) {
        // Each photo looked for, as two stacks opened may be one now.
        let held = (stack.photos.iter()).filter(|p| opened.remove(&p.rel));
        if held.count() > 0 {
            opened.insert(stack.top().rel.clone());
        }
    }
}

/// Whether the photos at `a` and `b` are partners, the files of one folder that share a stem, as
/// `stack` pairs them.
fn partners_by_name(a: &str, b: &str) -> bool {
    Path::new(a).with_extension("") == Path::new(b).with_extension("")
}

/// The config's `burst_gap_s` as a gap, none for a negative or NaN one and the longest there is
/// for one too large, since `Duration::from_secs_f64` panics on all of them.
pub fn burst_gap(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds.max(0.0)).unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use violetear_core::Kind;

    fn photo(rel: &str) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::Image,
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Default::default(),
        }
    }

    #[test]
    fn a_stack_is_its_top_until_opened() {
        let stacks = [
            Stack {
                photos: vec![photo("a"), photo("b"), photo("c")],
            },
            Stack {
                photos: vec![photo("d")],
            },
        ];
        let laid = |opened: &[&str]| -> Vec<(String, u32, bool)> {
            let opened = opened.iter().map(|s| s.to_string()).collect();
            (rows(&stacks, &opened).into_iter())
                .map(|(p, n, open)| (p.rel, n, open))
                .collect()
        };
        let row = |rel: &str, n, open| (rel.to_string(), n, open);
        assert_eq!(laid(&[]), [row("a", 3, false), row("d", 0, false)]);
        assert_eq!(
            laid(&["a", "d"]),
            [
                row("a", 3, true),
                row("b", 0, true),
                row("c", 0, true),
                row("d", 0, false)
            ]
        );
    }

    #[test]
    fn a_stack_opened_stays_open_under_another_top() {
        let stack = |rels: &[&str]| Stack {
            photos: rels.iter().map(|rel| photo(rel)).collect(),
        };
        let set =
            |rels: &[&str]| -> HashSet<String> { rels.iter().map(|r| r.to_string()).collect() };
        let mut opened = set(&["a", "d", "elsewhere"]);
        follow_tops(
            &mut opened,
            &[stack(&["c", "a", "b"]), stack(&["d"]), stack(&["e", "f"])],
        );
        assert_eq!(opened, set(&["c", "d", "elsewhere"]));
        follow_tops(&mut opened, &[stack(&["a", "b", "c", "d"])]);
        assert_eq!(
            opened,
            set(&["a", "elsewhere"]),
            "two stacks opened are one"
        );
    }

    #[test]
    fn partners_share_a_folder_and_a_stem() {
        assert!(partners_by_name("Alps/IMG_1.JPG", "Alps/IMG_1.CR3"));
        assert!(!partners_by_name("Alps/IMG_1.JPG", "Alps/IMG_2.JPG"));
        assert!(!partners_by_name("Alps/IMG_1.JPG", "Lisbon/IMG_1.CR3"));
    }

    #[test]
    fn a_gap_out_of_range_never_panics() {
        assert_eq!(burst_gap(1.5), Duration::from_millis(1500));
        assert_eq!(burst_gap(-1.0), Duration::ZERO);
        assert_eq!(burst_gap(f64::NAN), Duration::ZERO);
        assert_eq!(burst_gap(f64::INFINITY), Duration::MAX);
    }
}
