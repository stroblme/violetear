//! Ratio Corrected Demosaicing (RCD) 2.3 by Luis Sanz Rodríguez, ported from darktable's
//! `src/iop/demosaicing/rcd.c` (GPL-3.0-or-later, Copyright (C) 2010-2026 darktable developers,
//! tiling by Ingo Weyrich of RawTherapee, optimised with Hanno Schwalm), itself from
//! <https://github.com/LuisSR/RCD-Demosaicing> under the GNU GPL version 3.
//!
//! RCD interpolates green along the direction a pixel's neighbourhood varies least, each
//! neighbour corrected by the ratio of a low-pass filter's values, and then red and blue from
//! their differences to green along the diagonals and the cardinals. Unlike rawler's PPG it
//! leaves no zipper along hard edges nor mazes in fine detail.
//!
//! The photo is worked in tiles of [`TILE`] pixels a side, each reading [`BORDER`] pixels past
//! the part it writes, in bands of tiles on rayon. Where a tile reaches past the photo it reads the
//! photosites mirrored about its edge, which keeps the colour pattern, so the edges are
//! demosaiced as the rest is. Every buffer is a tile's full size, where darktable keeps the low
//! pass and the diagonals at half size, which shifts some of their reads by a pixel.

use rayon::prelude::*;

/// A tile's side and the border it reads past what it writes, which darktable found has to be
/// 10 pixels for the result to be the same whatever the tiling.
const TILE: usize = 256;
const BORDER: usize = 10;
const VALID: usize = TILE - 2 * BORDER;

const EPS: f32 = 1e-5;
const EPSSQ: f32 = 1e-10;

const W1: usize = TILE;
const W2: usize = 2 * TILE;
const W3: usize = 3 * TILE;

/// `cfa`, `width` × `height` photosites whose colours `pattern` gives by row and column parity,
/// 0 red, 1 green and 2 blue, demosaiced into RGB.
pub(super) fn demosaic(
    cfa: &[f32],
    width: usize,
    height: usize,
    pattern: [[usize; 2]; 2],
) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; width * height];
    out.par_chunks_mut(VALID * width)
        .enumerate()
        .for_each(|(band, rows)| {
            let mut tile = Tile::new();
            let (row0, nrows) = (band * VALID, rows.len() / width);
            for col0 in (0..width).step_by(VALID) {
                let ncols = VALID.min(width - col0);
                tile.fill(cfa, width, height, (row0, col0), pattern);
                tile.run(nrows + 2 * BORDER, ncols + 2 * BORDER, pattern);
                for r in 0..nrows {
                    let from = (r + BORDER) * TILE + BORDER;
                    let line = &mut rows[r * width + col0..][..ncols];
                    for (c, px) in line.iter_mut().enumerate() {
                        *px = [0, 1, 2].map(|ch| tile.rgb[ch][from + c].max(0.0));
                    }
                }
            }
        });
    out
}

/// `i` mirrored about the edges of `0..n`, which keeps its parity.
fn mirror(i: isize, n: usize) -> usize {
    let last = n as isize - 1;
    let i = i.abs();
    let i = if i > last { 2 * last - i } else { i };
    i.clamp(0, last) as usize
}

/// One tile's buffers, each [`TILE`] × [`TILE`].
struct Tile {
    cfa: Vec<f32>,
    rgb: [Vec<f32>; 3],
    vh_dir: Vec<f32>,
    lpf: Vec<f32>,
    pq_dir: Vec<f32>,
    p_hpf: Vec<f32>,
    q_hpf: Vec<f32>,
}

fn sqr(v: f32) -> f32 {
    v * v
}

/// `a` towards `b` by `t`.
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The eps of a green estimate, full on flat pixels and none at edges, which darktable adds so a
/// flat grey area keeps its green and no maze.
fn cardinal_eps(grad: f32) -> f32 {
    let flat_end = EPS + 1e-4;
    let edge_start = EPS + 1e-3;
    let u = ((grad - flat_end) / (edge_start - flat_end)).clamp(0.0, 1.0);
    EPS * (1.0 - u * u * (3.0 - 2.0 * u))
}

impl Tile {
    fn new() -> Tile {
        let plane = || vec![0.0; TILE * TILE];
        Tile {
            cfa: plane(),
            rgb: [plane(), plane(), plane()],
            vh_dir: plane(),
            lpf: plane(),
            pq_dir: plane(),
            p_hpf: plane(),
            q_hpf: plane(),
        }
    }

    /// Read the tile whose written part starts at `at` in the photo, [`BORDER`] pixels around it
    /// included, each photosite's own colour set in `rgb` and in the other colour of its row, as
    /// darktable starts them.
    fn fill(
        &mut self,
        cfa: &[f32],
        width: usize,
        height: usize,
        (row0, col0): (usize, usize),
        pattern: [[usize; 2]; 2],
    ) {
        for plane in [&mut self.vh_dir].into_iter().chain(self.rgb.iter_mut()) {
            plane.fill(0.0);
        }
        for r in 0..TILE {
            let y = mirror(row0 as isize + r as isize - BORDER as isize, height);
            let line = &cfa[y * width..][..width];
            let (c0, c1) = (pattern[r & 1][0], pattern[r & 1][1]);
            for c in 0..TILE {
                let x = mirror(col0 as isize + c as isize - BORDER as isize, width);
                let v = line[x].max(0.0);
                let i = r * TILE + c;
                self.cfa[i] = v;
                self.rgb[c0][i] = v;
                self.rgb[c1][i] = v;
            }
        }
    }

    /// RCD over the tile's first `rows` × `cols`, its pattern starting at `pattern[0][0]`, since
    /// [`BORDER`] and [`VALID`] are even.
    fn run(&mut self, rows: usize, cols: usize, pattern: [[usize; 2]; 2]) {
        let fc = |r: usize, c: usize| pattern[r & 1][c & 1];
        let Tile {
            cfa,
            rgb,
            vh_dir,
            lpf,
            pq_dir,
            p_hpf,
            q_hpf,
        } = self;
        // The square of a colour difference's high pass along a line through `i` by `step`.
        let hpf = |i: usize, s: usize| {
            sqr((cfa[i - 3 * s] - cfa[i - s] - cfa[i + s] + cfa[i + 3 * s])
                - 3.0 * (cfa[i - 2 * s] + cfa[i + 2 * s])
                + 6.0 * cfa[i])
        };

        // Step 1: the vertical against the horizontal strength of each pixel's neighbourhood.
        for r in 4..rows - 4 {
            for c in 4..cols - 4 {
                let i = r * TILE + c;
                let v = EPSSQ.max(hpf(i - W1, W1) + hpf(i, W1) + hpf(i + W1, W1));
                let h = EPSSQ.max(hpf(i - 1, 1) + hpf(i, 1) + hpf(i + 1, 1));
                vh_dir[i] = v / (v + h);
            }
        }

        // Step 2: a low pass of the red and blue photosites' neighbourhoods.
        for r in 2..rows - 2 {
            for c in (2 + (fc(r, 0) & 1)..cols - 2).step_by(2) {
                let i = r * TILE + c;
                lpf[i] = cfa[i]
                    + 0.5 * (cfa[i - W1] + cfa[i + W1] + cfa[i - 1] + cfa[i + 1])
                    + 0.25
                        * (cfa[i - W1 - 1] + cfa[i - W1 + 1] + cfa[i + W1 - 1] + cfa[i + W1 + 1]);
            }
        }

        // The refined discrimination of `dir` at `i`, from its diagonal neighbours where they are
        // surer of their direction.
        let refined = |dir: &[f32], i: usize| {
            let central = dir[i];
            let around =
                0.25 * (dir[i - W1 - 1] + dir[i - W1 + 1] + dir[i + W1 - 1] + dir[i + W1 + 1]);
            match (0.5 - central).abs() < (0.5 - around).abs() {
                true => around,
                false => central,
            }
        };

        // Step 3: green at the red and blue photosites.
        for r in 4..rows - 4 {
            for c in (4 + (fc(r, 0) & 1)..cols - 4).step_by(2) {
                let i = r * TILE + c;
                let at = cfa[i];
                let grad = |s: usize, sign: isize| {
                    let n = |k: usize| cfa[(i as isize + sign * (k * s) as isize) as usize];
                    let m = |k: usize| cfa[(i as isize - sign * (k * s) as isize) as usize];
                    EPS + (n(1) - m(1)).abs()
                        + (at - n(2)).abs()
                        + (n(1) - n(3)).abs()
                        + (n(2) - n(4)).abs()
                };
                let (n_grad, s_grad) = (grad(W1, -1), grad(W1, 1));
                let (w_grad, e_grad) = (grad(1, -1), grad(1, 1));
                let eps = cardinal_eps(n_grad.max(s_grad).max(w_grad).max(e_grad));
                let l = lpf[i];
                let est = |n: usize, far: usize| (cfa[n] * (l + l + eps)) / (EPS + l + lpf[far]);
                let n_est = est(i - W1, i - W2);
                let s_est = est(i + W1, i + W2);
                let w_est = est(i - 1, i - 2);
                let e_est = est(i + 1, i + 2);
                let v_est = (s_grad * n_est + n_grad * s_est) / (n_grad + s_grad);
                let h_est = (w_grad * e_est + e_grad * w_est) / (e_grad + w_grad);
                rgb[1][i] = mix(v_est, h_est, refined(vh_dir, i).clamp(0.0, 1.0));
            }
        }

        // Step 4.0: the high passes along the diagonals.
        for r in 3..rows - 3 {
            for c in 3..cols - 3 {
                let i = r * TILE + c;
                p_hpf[i] = hpf(i, W1 + 1);
                q_hpf[i] = hpf(i, W1 - 1);
            }
        }

        // Step 4.1: the strength of one diagonal against the other at the red and blue photosites.
        for r in 4..rows - 4 {
            for c in (4 + (fc(r, 0) & 1)..cols - 4).step_by(2) {
                let i = r * TILE + c;
                let p = EPSSQ.max(p_hpf[i - W1 - 1] + p_hpf[i] + p_hpf[i + W1 + 1]);
                let q = EPSSQ.max(q_hpf[i - W1 + 1] + q_hpf[i] + q_hpf[i + W1 - 1]);
                pq_dir[i] = p / (p + q);
            }
        }

        // Step 4.2: red at the blue photosites and blue at the red ones.
        for r in 4..rows - 4 {
            for c in (4 + (fc(r, 0) & 1)..cols - 4).step_by(2) {
                let i = r * TILE + c;
                let ch = 2 - fc(r, c);
                let (x, g) = (&rgb[ch], &rgb[1]);
                let nw_grad = EPS
                    + (x[i - W1 - 1] - x[i + W1 + 1]).abs()
                    + (x[i - W1 - 1] - x[i - W3 - 3]).abs()
                    + (g[i] - g[i - W2 - 2]).abs();
                let ne_grad = EPS
                    + (x[i - W1 + 1] - x[i + W1 - 1]).abs()
                    + (x[i - W1 + 1] - x[i - W3 + 3]).abs()
                    + (g[i] - g[i - W2 + 2]).abs();
                let sw_grad = EPS
                    + (x[i - W1 + 1] - x[i + W1 - 1]).abs()
                    + (x[i + W1 - 1] - x[i + W3 - 3]).abs()
                    + (g[i] - g[i + W2 - 2]).abs();
                let se_grad = EPS
                    + (x[i - W1 - 1] - x[i + W1 + 1]).abs()
                    + (x[i + W1 + 1] - x[i + W3 + 3]).abs()
                    + (g[i] - g[i + W2 + 2]).abs();
                let diff = |j: usize| x[j] - g[j];
                let p_est =
                    (nw_grad * diff(i + W1 + 1) + se_grad * diff(i - W1 - 1)) / (nw_grad + se_grad);
                let q_est =
                    (ne_grad * diff(i + W1 - 1) + sw_grad * diff(i - W1 + 1)) / (ne_grad + sw_grad);
                let v = g[i] + mix(p_est, q_est, refined(pq_dir, i).clamp(0.0, 1.0));
                rgb[ch][i] = v;
            }
        }

        // Step 4.3: red and blue at the green photosites.
        for r in 4..rows - 4 {
            for c in (4 + (fc(r, 1) & 1)..cols - 4).step_by(2) {
                let i = r * TILE + c;
                let disc = refined(vh_dir, i).clamp(0.0, 1.0);
                let g = &rgb[1];
                let gi = g[i];
                let n1 = EPS + (gi - g[i - W2]).abs();
                let s1 = EPS + (gi - g[i + W2]).abs();
                let w1 = EPS + (gi - g[i - 2]).abs();
                let e1 = EPS + (gi - g[i + 2]).abs();
                let (gn, gs, gw, ge) = (g[i - W1], g[i + W1], g[i - 1], g[i + 1]);
                for ch in [0, 2] {
                    let x = &rgb[ch];
                    let sn = (x[i - W1] - x[i + W1]).abs();
                    let ew = (x[i - 1] - x[i + 1]).abs();
                    let n_grad = n1 + sn + (x[i - W1] - x[i - W3]).abs();
                    let s_grad = s1 + sn + (x[i + W1] - x[i + W3]).abs();
                    let w_grad = w1 + ew + (x[i - 1] - x[i - 3]).abs();
                    let e_grad = e1 + ew + (x[i + 1] - x[i + 3]).abs();
                    let v_est =
                        (n_grad * (x[i + W1] - gs) + s_grad * (x[i - W1] - gn)) / (n_grad + s_grad);
                    let h_est =
                        (e_grad * (x[i - 1] - gw) + w_grad * (x[i + 1] - ge)) / (e_grad + w_grad);
                    rgb[ch][i] = gi + mix(v_est, h_est, disc);
                }
            }
        }
    }
}
