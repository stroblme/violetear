//! Duplicates and similar photos.
//!
//! Exact duplicates are files whose blake3 hashes match, and only files that share their size
//! with another are read for one, each once while its size and mtime stay, as the index keeps the
//! hash. Similar photos are those whose pHashes, which the worker's
//! analysis pass keeps in the index, differ in at most a few of their 64 bits, a group being
//! every photo linked to another of it by such a pair.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::f32::consts::PI;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::index::SameSize;
use crate::{Error, Result};

/// One photo of a group of similar ones.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Alike {
    pub rel: String,
    /// How many bits its pHash differs in from the group's first photo's, 0 for the first.
    pub distance: u32,
}

/// The perceptual hash (pHash, as Python's ImageHash computes it) of a luma plane `width` pixels
/// wide, its rows one after another: the plane averaged down to 32 × 32, the 8 × 8 lowest
/// frequencies of its DCT, and a bit for each telling whether it lies above their median. It
/// survives a resize, a recompression and a small change of exposure. A dHash, which compares
/// neighbours along rows only, read a photo with no change across, such as a sky or a gradient
/// down, as all but the same as any other.
pub(crate) fn phash(luma: &[u8], width: usize) -> u64 {
    const N: usize = 32;
    let height = luma.len() / width;
    let mut small = [[0f32; N]; N];
    for (cy, row) in small.iter_mut().enumerate() {
        let (top, bottom) = span(cy, N, height);
        for (cx, cell) in row.iter_mut().enumerate() {
            let (left, right) = span(cx, N, width);
            let sum: u32 = (top..bottom)
                .flat_map(|y| &luma[y * width + left..y * width + right])
                .map(|&v| u32::from(v))
                .sum();
            *cell = sum as f32 / ((right - left) * (bottom - top)) as f32;
        }
    }
    // DCT-II along the rows and then down the columns, the lowest 8 frequencies of each.
    let basis = |k: usize, n: usize| (PI / N as f32 * (n as f32 + 0.5) * k as f32).cos();
    let across: Vec<[f32; 8]> = (small.iter())
        .map(|row| std::array::from_fn(|u| (0..N).map(|x| row[x] * basis(u, x)).sum()))
        .collect();
    let low: [f32; 64] = std::array::from_fn(|i| {
        let (v, u) = (i / 8, i % 8);
        (0..N).map(|y| across[y][u] * basis(v, y)).sum()
    });
    let mut sorted = low;
    sorted.sort_unstable_by(f32::total_cmp);
    let median = (sorted[31] + sorted[32]) / 2.0;
    (low.iter()).fold(0, |hash, &c| hash << 1 | u64::from(c > median))
}

/// The pixels the `nth` of `cells` cells across `len` pixels covers, at least one.
fn span(nth: usize, cells: usize, len: usize) -> (usize, usize) {
    let start = nth * len / cells;
    (start, ((nth + 1) * len / cells).max(start + 1))
}

/// Rows of the pair search joined at a time. A pair the blocks before have joined is left out, so a
/// group holds pairs only while its first block is searched, at most this many times its size,
/// about 80 MB for a timelapse of 20,000 alike frames where keeping every pair would take 3 GB.
const BLOCK: usize = 256;

/// The groups of `hashes` linked by pairs at most `max_distance` bits apart, as indices into
/// `hashes` with each one's distance from its group's first, all in the order of `hashes`.
// ponytail: every pair is compared, n²/2 of them on rayon, 1.7 s for 100k photos on eight cores
// (`groups_of_100k_hashes`), most of it a popcount in software, since x86-64's baseline has no
// POPCNT. A BK-tree or multi-index hashing once a library outgrows it.
pub(crate) fn groups(hashes: &[u64], max_distance: u32) -> Vec<Vec<(usize, u32)>> {
    let n = hashes.len();
    let distance = |i: usize, j: usize| (hashes[i] ^ hashes[j]).count_ones();
    // Union-find, a union pointing the later root at the earlier, so each group's root is its
    // first photo.
    let mut first: Vec<usize> = (0..n).collect();
    fn root(first: &mut [usize], mut i: usize) -> usize {
        while first[i] != i {
            first[i] = first[first[i]];
            i = first[i];
        }
        i
    }
    for start in (0..n).step_by(BLOCK) {
        // A pair the blocks before have joined already is neither compared nor kept.
        let roots: Vec<usize> = (0..n).map(|i| root(&mut first, i)).collect();
        let roots = &roots;
        let pairs: Vec<(usize, usize)> = (start..(start + BLOCK).min(n))
            .into_par_iter()
            .flat_map_iter(|i| {
                (i + 1..n)
                    .filter(move |&j| roots[i] != roots[j] && distance(i, j) <= max_distance)
                    .map(move |j| (i, j))
            })
            .collect();
        for (i, j) in pairs {
            let (a, b) = (root(&mut first, i), root(&mut first, j));
            first[a.max(b)] = a.min(b);
        }
    }
    let mut groups: HashMap<usize, Vec<(usize, u32)>> = HashMap::new();
    for i in 0..n {
        let r = root(&mut first, i);
        groups.entry(r).or_default().push((i, distance(i, r)));
    }
    let mut groups: Vec<_> = groups.into_values().filter(|g| g.len() > 1).collect();
    groups.sort_unstable_by_key(|g| g[0].0);
    groups
}

/// The blake3 hash of each of `files`, under `root`, that the index keeps none of, read on
/// rayon, as the files that share their size with another, without their hash, are what a
/// duplicates find reads. A file that does not read stays without one.
pub(crate) fn hash(root: &Path, files: &mut [SameSize]) {
    files
        .par_iter_mut()
        .filter(|file| file.hash.is_none())
        .for_each(|file| {
            file.hash = (content(&root.join(&file.rel)))
                .inspect_err(|e| tracing::debug!("{e}"))
                .ok();
        });
}

/// The groups of `files` whose hashes match, each and all in the order of `files`.
pub(crate) fn duplicates(files: Vec<SameSize>) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut by_hash: HashMap<blake3::Hash, usize> = HashMap::new();
    for file in files {
        let Some(hash) = file.hash else {
            continue;
        };
        match by_hash.entry(hash) {
            Entry::Occupied(e) => groups[*e.get()].push(file.rel),
            Entry::Vacant(e) => {
                e.insert(groups.len());
                groups.push(vec![file.rel]);
            }
        }
    }
    groups.retain(|g| g.len() > 1);
    groups
}

/// The blake3 hash of the file at `path`.
pub(crate) fn content(path: &Path) -> Result<blake3::Hash> {
    content_until(path, &AtomicBool::new(false))
}

/// [`content`], which `stop` ends as [`Error::Cancelled`] at the next MiB.
pub(crate) fn content_until(path: &Path, stop: &AtomicBool) -> Result<blake3::Hash> {
    let failed = |e| Error::io(path.display(), e);
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let mut hasher = blake3::Hasher::new();
    while !stop.load(Ordering::Relaxed) {
        let before = hasher.count();
        (hasher.update_reader((&mut file).take(1 << 20))).map_err(failed)?;
        if hasher.count() == before {
            return Ok(hasher.finalize());
        }
    }
    Err(Error::Cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pair found in a later block joins the group an earlier block made.
    #[test]
    fn a_file_is_hashed_to_its_end_or_to_the_stop() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let bytes = vec![7; (2 << 20) + 5];
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(content(file.path()), Ok(blake3::hash(&bytes)));
        let stopped = content_until(file.path(), &AtomicBool::new(true));
        assert_eq!(stopped, Err(crate::Error::Cancelled));
    }

    #[test]
    fn a_chain_across_blocks_is_one_group() {
        let mut state = 1u64;
        let mut hashes: Vec<u64> = (0..BLOCK + 50)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                state
            })
            .collect();
        // Row 3's block finds the first, and the next block the second link.
        hashes[BLOCK + 40] = hashes[3] ^ 0b001;
        hashes[BLOCK + 44] = hashes[3] ^ 0b111;
        assert_eq!(
            groups(&hashes, 2),
            [vec![(3, 0), (BLOCK + 40, 1), (BLOCK + 44, 3)]]
        );
    }

    #[test]
    fn groups_link_every_pair_within_the_distance() {
        let hashes = [0b0000, 0xFFFF_0000, 0b0011, 0b1111, 0xFFFF_0001];
        let groups = groups(&hashes, 2);
        assert_eq!(
            groups,
            [vec![(0, 0), (2, 2), (3, 4)], vec![(1, 0), (4, 1)]],
            "0b1111 joins through 0b0011, four bits from the first"
        );
    }

    /// Times the pass over every pair at the size the ponytail note above names.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn groups_of_100k_hashes() {
        let mut state = 42u64;
        let mut hashes: Vec<u64> = (0..100_000)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                state
            })
            .collect();
        let started = std::time::Instant::now();
        let found = groups(&hashes, 8);
        let random = started.elapsed();
        // A timelapse of 20,000 alike frames among them.
        hashes[..20_000].fill(7);
        let started = std::time::Instant::now();
        let alike = groups(&hashes, 8);
        println!(
            "bench similar_groups 100000 hashes {random:?} {} groups, with 20000 alike {:?} {} groups",
            found.len(),
            started.elapsed(),
            alike.len()
        );
    }
}
