//! Highlights past the sensor's white rebuilt from the colours that are not, ported from
//! darktable's "inpaint opposed", `src/iop/hlreconstruct/opposed.c` (GPL-3.0-or-later, Copyright
//! (C) 2022-2026 darktable developers, worked out by garagecoder and Iain of the G'MIC team with
//! Hanno Schwalm).
//!
//! The mean of the two other colours about a blown photosite, taken of their cube roots, is a
//! good guess at the colour it lost. How far that guess is off on average, for the unblown
//! photosites of a colour close to its blown ones, is added to it, which keeps the light's cast.
//! A photosite is only ever raised, as its light was at least what the sensor held.
//!
//! Where all three colours are blown the guess has nothing to go by and would leave the white
//! balance's gains as a pink cast, which darktable's tone mapping bleaches and violetear's
//! roll-off, which keeps the hue, does not. So as the last of the colours fills up, all three go to
//! the largest of them here, white.

use rayon::prelude::*;

/// The share of the sensor's white from which a photosite counts as blown, darktable's, since
/// noise and a sensor that saturates a little early leave some of them below it.
const BLOWN: f32 = 0.987;

/// How full the least filled colour is where a highlight starts to turn white.
const FILLED: f32 = 0.6;

/// The photosites of a colour close to blown ones that its mean offset takes, or it has none, and
/// those on its highest value where that stands for the sensor's white.
const ENOUGH: u32 = 100;

/// The value the samples of a mosaic stop at, `width` a row, where that is below the `white` its
/// file names over `black`, as in the DNGs of a Huawei P10, which stop at 959 of 1023 as if a black
/// of 64 had been taken off the samples alone, and of a YIAC 3. Nothing in them would count as
/// blown, which left a blown sky in the pink of the white balance's gains.
///
/// All three colours stop at the one value there and many photosites hold it, as only blown ones
/// do. The highest sample alone, which LibRaw goes by from three quarters of the white on, may as
/// well be the brightest spot of a photo with nothing blown.
pub(super) fn reached(
    data: &[u16],
    width: usize,
    (black, white): (f32, f32),
    color: impl Fn(usize, usize) -> usize,
) -> Option<u16> {
    let top = data.iter().copied().max()?;
    if !(0.75..BLOWN).contains(&((f32::from(top) - black) / (white - black))) {
        return None;
    }
    let mut held = [0; 3];
    for (at, _) in data.iter().enumerate().filter(|(_, v)| **v == top) {
        held[color(at / width, at % width)] += 1;
    }
    held.iter().all(|&n| n > ENOUGH).then_some(top)
}

/// Rebuild the blown photosites of `data`, `width` a row, whose colours `color` tells by row and
/// column and whose sensor's white lies at the gain in `wb` of each colour, `cpp` of them to a
/// pixel, one in a mosaic. Where none is blown nothing changes.
pub(super) fn rebuild(
    data: &mut [f32],
    width: usize,
    cpp: usize,
    wb: [f32; 3],
    color: impl Fn(usize, usize) -> usize + Sync,
) {
    let clip = wb.map(|gain| gain * BLOWN);
    let height = data.len() / width;
    // In cells of 3 × 3 photosites, a bit for each colour blown in one.
    let cols = width.div_ceil(3);
    let mut blown = vec![0u8; cols * height.div_ceil(3)];
    (blown.par_chunks_mut(cols))
        .zip(data.par_chunks(3 * width))
        .enumerate()
        .for_each(|(band, (cells, lines))| {
            for (y, line) in lines.chunks(width).enumerate() {
                for (col, &v) in line.iter().enumerate() {
                    let c = color(3 * band + y, col);
                    cells[col / 3] |= u8::from(v >= clip[c]) << c;
                }
            }
        });
    if blown.iter().all(|&cell| cell == 0) {
        return;
    }
    // And blown in one or close to it, a round of three cells.
    let near: Vec<u8> = (0..blown.len())
        .into_par_iter()
        .map(|i| {
            let (row, col) = (i / cols, i % cols);
            (row.saturating_sub(3)..(row + 4).min(blown.len() / cols))
                .flat_map(|r| (col.saturating_sub(3)..(col + 4).min(cols)).map(move |c| (r, c)))
                .filter(|&(r, c)| r.abs_diff(row) + c.abs_diff(col) < 6)
                .fold(0, |bits, (r, c)| bits | blown[r * cols + c])
        })
        .collect();
    let about = |row: usize, col: usize| near[row / 3 * cols + col / 3];

    // The mean of each colour in the 3 × 3 photosites about one, or in its pixel where that holds
    // them all, and whether any there is blown.
    let from = &*data;
    let means = |row: usize, col: usize| {
        let (mut sum, mut n, mut any) = ([0.0f32; 3], [0u8; 3], false);
        let pixel = col - col % cpp;
        let (rows, cols) = match cpp {
            1 => (
                row.saturating_sub(1)..(row + 2).min(height),
                col.saturating_sub(1)..(col + 2).min(width),
            ),
            _ => (row..row + 1, pixel..pixel + cpp),
        };
        for r in rows {
            for k in cols.clone() {
                let (v, c) = (from[r * width + k], color(r, k));
                sum[c] += v;
                n[c] += 1;
                any |= v >= clip[c];
            }
        }
        ([0, 1, 2].map(|c| sum[c] / f32::from(n[c].max(1))), any)
    };
    let guess = |means: [f32; 3], c: usize| {
        let root = (means[(c + 1) % 3].cbrt() + means[(c + 2) % 3].cbrt()) / 2.0;
        root * root * root
    };

    // Summed by row and then in their order, so a photo comes out the same each time.
    let rows: Vec<_> = (0..height)
        .into_par_iter()
        .map(|row| {
            let mut sums = [(0.0f64, 0u32); 3];
            for col in 0..width {
                let (v, c) = (from[row * width + col], color(row, col));
                if v < clip[c] && v > 0.2 * clip[c] && about(row, col) >> c & 1 == 1 {
                    sums[c].0 += f64::from(v - guess(means(row, col).0, c));
                    sums[c].1 += 1;
                }
            }
            sums
        })
        .collect();
    let offset = [0, 1, 2].map(|c| {
        let (sum, n) = (rows.iter()).fold((0.0, 0), |(sum, n), r| (sum + r[c].0, n + r[c].1));
        if n > ENOUGH {
            (sum / f64::from(n)) as f32
        } else {
            0.0
        }
    });

    let filled = |mean: f32, c: usize| {
        let t = ((mean / clip[c] - FILLED) / (1.0 - FILLED)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let rebuilt: Vec<(usize, f32)> = (0..height)
        .into_par_iter()
        .flat_map_iter(|row| {
            let mut line = Vec::new();
            for col in (0..width).filter(|&col| about(row, col) != 0) {
                let (at, c) = (row * width + col, color(row, col));
                let (mut v, (means, any)) = (from[at], means(row, col));
                if v >= clip[c] {
                    v = v.max(guess(means, c) + offset[c]);
                }
                if any {
                    let share: f32 = (0..3).map(|c| filled(means[c], c)).product();
                    let white = means[0].max(means[1]).max(means[2]);
                    line.push((at, v + share * (white - v)));
                }
            }
            line
        })
        .collect();
    for (at, v) in rebuilt {
        data[at] = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAINS: [f32; 3] = [2.0, 1.0, 1.5];
    const WIDTH: usize = 384;

    fn bayer(row: usize, col: usize) -> usize {
        row % 2 + col % 2
    }

    fn xtrans(row: usize, col: usize) -> usize {
        const PATTERN: [&[u8; 6]; 6] = [
            b"GBGGRG", b"RGRBGB", b"GBGGRG", b"GRGGBG", b"BGBRGR", b"GRGGBG",
        ];
        match PATTERN[row % 6][col % 6] {
            b'R' => 0,
            b'G' => 1,
            _ => 2,
        }
    }

    /// 48 rows of what a sensor makes of `light` by column, balanced.
    fn sensed(color: fn(usize, usize) -> usize, light: impl Fn(usize) -> [f32; 3]) -> Vec<f32> {
        (0..48 * WIDTH)
            .map(|i| {
                let c = color(i / WIDTH, i % WIDTH);
                light(i % WIDTH)[c].min(GAINS[c])
            })
            .collect()
    }

    fn linear(_: usize, col: usize) -> usize {
        col % 3
    }

    /// Grey light that rises across the photo stays grey past where green and then blue are
    /// blown and ends in white where red is too, while its unblown part stays to the bit.
    #[test]
    fn a_blown_grey_stays_grey_and_turns_white() {
        type Color = fn(usize, usize) -> usize;
        for (cpp, color) in [(1, bayer as Color), (1, xtrans), (3, linear)] {
            let light = |col: usize| 2.4 * col as f32 / WIDTH as f32;
            let was = sensed(color, |col| [light(col); 3]);
            let mut now = was.clone();
            rebuild(&mut now, WIDTH, cpp, GAINS, color);
            for (i, (now, was)) in now.iter().zip(&was).enumerate() {
                let col = i % WIDTH;
                if light(col) < 0.95 {
                    assert_eq!(now, was);
                }
                let want = light(col).min(GAINS[0]);
                let near = if light(col) > 2.1 { 1e-3 } else { 0.1 };
                assert!((now - want).abs() < near, "{col}: {now} for {want}");
            }
        }
    }

    /// A lamp that blows red alone keeps what red held at least and leaves green and blue as
    /// they were, so it stays red.
    #[test]
    fn a_red_lamp_stays_red() {
        let lamp = |col: usize| if col > 200 { [3.0, 0.3, 0.2] } else { [0.1; 3] };
        let was = sensed(bayer, lamp);
        let mut now = was.clone();
        rebuild(&mut now, WIDTH, 1, GAINS, bayer);
        for (i, (now, was)) in now.iter().zip(&was).enumerate() {
            match bayer(i / WIDTH, i % WIDTH) {
                0 => assert!(now >= was),
                _ => assert_eq!(now, was),
            }
        }
    }

    /// A sky that stops at 959 of the 1023 its file names in all three colours, as a P10's does,
    /// puts the white there, where one colour that stops short of it, a level the samples come
    /// close enough to and one far above them leave it.
    #[test]
    fn a_white_no_sample_reaches_is_put_where_all_colours_stop() {
        let end = |data: &[u16], white| reached(data, WIDTH, (0.0, white), bayer);
        let mut data: Vec<u16> = (0..48 * WIDTH)
            .map(|i| if i % WIDTH < 100 { 959 } else { 400 })
            .collect();
        assert_eq!(end(&data, 1023.0), Some(959));
        assert_eq!(end(&data, 965.0), None);
        assert_eq!(end(&data, 4095.0), None);
        for (i, v) in data.iter_mut().enumerate() {
            *v -= u16::from(bayer(i / WIDTH, i % WIDTH) == 2);
        }
        assert_eq!(end(&data, 1023.0), None);
    }
}
