//! Stacks: a RAW+JPEG pair and a burst shown as one photo.
//!
//! A stack is worked out from the photos a query returns each time it runs, so nothing about it
//! is stored and it always holds just the photos the query matches. Partners, the files of one
//! folder that share a stem, are stacked first under their rendered file, and a burst then
//! chains those stacks of one folder and one camera whose tops were taken at most a gap apart.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::Path;
use std::time::Duration;

use chrono::{NaiveDateTime, TimeDelta};

use crate::photo::{Kind, Photo};

/// Photos shown as one, its top standing for the others.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Stack {
    /// The top first, the rendered file of a pair and the first shot of a burst, then the others
    /// in capture order, each pair's rendered file before its partners.
    pub photos: Vec<Photo>,
}

impl Stack {
    pub fn top(&self) -> &Photo {
        &self.photos[0]
    }
}

/// `photos`, in capture order as the index returns them, with partners alone stacked, each stack
/// where its rendered file is, as the phone shows a RAW+JPEG pair.
pub fn partners(photos: Vec<Photo>) -> Vec<Stack> {
    let mut pairs = paired(photos);
    // A CR3 reads no capture time, so a pair sits where its rendered file does.
    pairs.sort_by_key(|pair| pair[0].0);
    unplaced(pairs)
}

/// `photos`, the closest first as the index returns a search by content, with partners alone
/// stacked, each stack where its closest file is.
pub fn closest_partners(photos: Vec<Photo>) -> Vec<Stack> {
    unplaced(paired(photos))
}

/// `photos` with the partners of each together, its rendered file first, and each photo's place in
/// `photos` beside it, in the order of the first of each to come.
fn paired(photos: Vec<Photo>) -> Vec<Vec<(usize, Photo)>> {
    let mut pairs: Vec<Vec<(usize, Photo)>> = Vec::new();
    let mut by_stem: HashMap<(String, String), usize> = HashMap::new();
    for (at, photo) in photos.into_iter().enumerate() {
        let path = Path::new(&photo.rel);
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let key = (folder(&photo.rel).to_string(), stem.into_owned());
        match by_stem.entry(key) {
            Entry::Occupied(e) => pairs[*e.get()].push((at, photo)),
            Entry::Vacant(e) => {
                e.insert(pairs.len());
                pairs.push(vec![(at, photo)]);
            }
        }
    }
    for pair in &mut pairs {
        if let Some(rendered) = pair.iter().position(|(_, p)| p.kind == Kind::Image) {
            pair[..=rendered].rotate_right(1);
        }
    }
    pairs
}

fn unplaced(pairs: Vec<Vec<(usize, Photo)>>) -> Vec<Stack> {
    (pairs.into_iter())
        .map(|pair| Stack {
            photos: pair.into_iter().map(|(_, photo)| photo).collect(),
        })
        .collect()
}

/// `photos`, in capture order as the index returns them, as stacks in the order of their tops.
/// A photo with no partner and no burst is a stack of its own.
pub fn stacks(photos: Vec<Photo>, burst_gap: Duration) -> Vec<Stack> {
    (bursts(photos, burst_gap).into_iter())
        .map(joined)
        .collect()
}

/// `photos`, the closest first as the index returns a search by content, as the stacks they make in
/// capture order, each where its closest photo stands. That photo is on top, or the rendered file
/// it is the partner of, and its partners come right after it.
pub fn closest(mut photos: Vec<Photo>, burst_gap: Duration) -> Vec<Stack> {
    let places: HashMap<String, usize> = (photos.iter().enumerate())
        .map(|(at, photo)| (photo.rel.clone(), at))
        .collect();
    let place = |pair: &Stack| pair.photos.iter().map(|p| places[&p.rel]).min();
    photos.sort_by(|a, b| order(a).cmp(&order(b)));
    let mut bursts = bursts(photos, burst_gap);
    for burst in &mut bursts {
        let closest = (0..burst.len()).min_by_key(|&at| place(&burst[at]));
        burst[..=closest.unwrap_or(0)].rotate_right(1);
    }
    bursts.sort_by_key(|burst| place(&burst[0]));
    bursts.into_iter().map(joined).collect()
}

/// What the index sorts a listing in capture order by, the capture time, the name and the folder,
/// but for an undated photo's, which it sorts by its partner's time.
fn order(photo: &Photo) -> (Option<NaiveDateTime>, &str, &str) {
    let (folder, name) = photo.rel.rsplit_once('/').unwrap_or(("", &photo.rel));
    (photo.exif.taken, name, folder)
}

/// The stack of a burst's pairs.
fn joined(burst: Vec<Stack>) -> Stack {
    Stack {
        photos: burst.into_iter().flat_map(|pair| pair.photos).collect(),
    }
}

/// `photos`, in capture order, as bursts in the order of their first shots, each photo with its
/// partners a stack of its burst.
fn bursts(photos: Vec<Photo>, burst_gap: Duration) -> Vec<Vec<Stack>> {
    let gap = TimeDelta::from_std(burst_gap).unwrap_or(TimeDelta::MAX);
    let mut bursts: Vec<Vec<Stack>> = Vec::new();
    // The burst each folder's camera last shot into, and when its last top was taken.
    let mut last: HashMap<(String, String, String), (usize, NaiveDateTime)> = HashMap::new();
    for pair in partners(photos) {
        let top = pair.top();
        let camera = (
            folder(&top.rel).to_string(),
            top.exif.make.clone(),
            top.exif.model.clone(),
        );
        // A video started as the shutter closed is no shot of the burst.
        let taken = top.exif.taken.filter(|_| top.kind != Kind::Video);
        let burst = taken.and_then(|taken| {
            let joined = match last.get(&camera) {
                Some(&(at, before)) if taken - before <= gap => at,
                _ => bursts.len(),
            };
            last.insert(camera, (joined, taken));
            bursts.get_mut(joined)
        });
        match burst {
            Some(burst) => burst.push(pair),
            None => bursts.push(vec![pair]),
        }
    }
    bursts
}

/// The folder of the photo at `rel`, `""` for the root.
fn folder(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(folder, _)| folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::Exif;

    fn photo(rel: &str, camera: &str, taken: Option<&str>) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::of(Path::new(rel)).unwrap(),
            size: 1,
            mtime_ns: 1,
            exif: Exif {
                taken: taken.map(|t| {
                    let at = format!("2025-08-03 {t}");
                    NaiveDateTime::parse_from_str(&at, "%Y-%m-%d %H:%M:%S").unwrap()
                }),
                model: camera.to_string(),
                ..Default::default()
            },
            meta: Default::default(),
        }
    }

    #[test]
    fn a_pair_stacks_under_its_rendered_file_and_a_burst_chains_one_cameras_shots() {
        // In the index's order, the undated first and then by capture time and name.
        let photos = vec![
            photo("Alps/IMG_0102.CR3", "R6", None),
            photo("Alps/scan.png", "", None),
            photo("Alps/IMG_0101.JPG", "R6", Some("10:00:00")),
            photo("Alps/DSCF0001.JPG", "X-T4", Some("10:00:01")),
            photo("Alps/IMG_0102.JPG", "R6", Some("10:00:01")),
            photo("Alps/IMG_0103.JPG", "R6", Some("10:00:02")),
            photo("Alps/MVI_0104.MP4", "R6", Some("10:00:03")),
            photo("Alps/IMG_0104.JPG", "R6", Some("10:00:05")),
            photo("Lisbon/DSC00001.ARW", "A7C", Some("10:00:05")),
            photo("Lisbon/DSC00001.HIF", "A7C", Some("10:00:05")),
            photo("Lisbon/IMG_0105.JPG", "R6", Some("10:00:05")),
        ];
        let stacks = stacks(photos, Duration::from_secs(1));
        let rels: Vec<Vec<&str>> = (stacks.iter())
            .map(|s| s.photos.iter().map(|p| p.rel.as_str()).collect())
            .collect();
        assert_eq!(
            rels,
            [
                vec!["Alps/scan.png"],
                vec![
                    "Alps/IMG_0101.JPG",
                    "Alps/IMG_0102.JPG",
                    "Alps/IMG_0102.CR3",
                    "Alps/IMG_0103.JPG"
                ],
                vec!["Alps/DSCF0001.JPG"],
                vec!["Alps/MVI_0104.MP4"],
                vec!["Alps/IMG_0104.JPG"],
                vec!["Lisbon/DSC00001.HIF", "Lisbon/DSC00001.ARW"],
                vec!["Lisbon/IMG_0105.JPG"],
            ]
        );
        assert_eq!(stacks[1].top().rel, "Alps/IMG_0101.JPG");
    }

    #[test]
    fn a_search_by_content_keeps_the_folders_stacks_each_where_its_closest_photo_stands() {
        // The closest first, as the index returns them.
        let photos = vec![
            photo("Alps/late.JPG", "R6", Some("12:00:00")),
            photo("Alps/IMG_0102.CR3", "R6", None),
            photo("Alps/IMG_0102.JPG", "R6", Some("10:00:01")),
            photo("Alps/early.JPG", "R6", Some("09:00:00")),
            photo("Alps/IMG_0103.JPG", "R6", Some("10:00:02")),
            photo("Alps/IMG_0101.JPG", "R6", Some("10:00:00")),
        ];
        let rels = |stacks: &[Stack]| -> Vec<Vec<String>> {
            (stacks.iter())
                .map(|s| s.photos.iter().map(|p| p.rel.clone()).collect())
                .collect()
        };
        // Without its bursts each pair alone stands where its closest file does.
        assert_eq!(
            rels(&closest_partners(photos.clone())),
            [
                vec!["Alps/late.JPG"],
                vec!["Alps/IMG_0102.JPG", "Alps/IMG_0102.CR3"],
                vec!["Alps/early.JPG"],
                vec!["Alps/IMG_0103.JPG"],
                vec!["Alps/IMG_0101.JPG"],
            ]
        );
        assert_eq!(
            rels(&closest(photos, Duration::from_secs(1))),
            [
                vec!["Alps/late.JPG"],
                vec![
                    "Alps/IMG_0102.JPG",
                    "Alps/IMG_0102.CR3",
                    "Alps/IMG_0101.JPG",
                    "Alps/IMG_0103.JPG"
                ],
                vec!["Alps/early.JPG"],
            ]
        );
    }
}
