//! Automatic fixes, each a pure function of the pipeline's input that returns the adjustments
//! with its own fields set.

use rayon::prelude::*;

use super::{Params, Rgba32F, WhiteBalance, scene, tone};

/// Middle grey, 18.45 % as darktable's fulcrum puts it, towards which auto exposure takes the
/// median.
const MIDDLE_GREY: f32 = 0.1845;

/// How much of the way in EV auto exposure goes and the most it moves, as it brightens and as it
/// darkens, so that a night stays dark and snow white (user decisions 2026-12-25).
const BRIGHTEN: (f32, f32) = (0.5, 1.5);
const DARKEN: (f32, f32) = (0.25, 0.5);

/// The share of the pixels that brightening may take past white, as a lamp or a small blown sky
/// covers. At 1 % a few lamps held a dim room back, and at 5 % a lit wall at night went white.
const CLIPPED: f32 = 0.03;

/// The pixels auto exposure looks at, spread evenly across the photo.
const SAMPLES: usize = 1 << 16;

/// `params` with the exposure that brings the median luminance of `input` part of the way to middle
/// grey, brightening only until the highlights reach white, where the display clips a rendered
/// photo and a RAW's roll-off still has room.
pub fn auto_exposure(input: &Rgba32F, params: &Params) -> Params {
    let pixels = input.data.as_chunks::<4>().0;
    if pixels.is_empty() {
        return params.clone();
    }
    let step = (pixels.len() / SAMPLES).max(1);
    let quantile = |share: f32, value: fn([f32; 3]) -> f32| {
        let sampled = pixels.iter().step_by(step);
        let mut values: Vec<f32> = sampled.map(|p| value([p[0], p[1], p[2]])).collect();
        let at = (values.len() - 1) as f32 * share;
        *values.select_nth_unstable_by(at as usize, f32::total_cmp).1
    };
    let median = quantile(0.5, tone::luminance);
    let highlight = quantile(1.0 - CLIPPED, |[r, g, b]| r.max(g).max(b));
    // Black is infinitely far from either, which the limit holds.
    let way = (MIDDLE_GREY / median.max(0.0)).log2();
    let room = (1.0 / highlight.max(0.0)).log2().max(0.0);
    Params {
        exposure: match way > 0.0 {
            true => (BRIGHTEN.0 * way).min(BRIGHTEN.1).min(room),
            false => (DARKEN.0 * way).max(-DARKEN.1),
        },
        ..params.clone()
    }
}

/// `params` with the white balance that turns the average colour of `input` grey, the grey world
/// assumption (Buchsbaum, 1980). Clipped pixels are left out, since they are white whatever the
/// light was.
pub fn auto_white_balance(input: &Rgba32F, params: &Params) -> Params {
    let (sum, n) = input
        .data
        .par_chunks(4 * 4096)
        .map(|band| {
            band.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3].iter().all(|v| (0.0..0.99).contains(v)))
                .fold(([0.0f64; 3], 0usize), |(sum, n), p| {
                    (std::array::from_fn(|c| sum[c] + f64::from(p[c])), n + 1)
                })
        })
        .reduce(
            || ([0.0; 3], 0),
            |(a, n), (b, m)| (std::array::from_fn(|c| a[c] + b[c]), n + m),
        );
    if n == 0 || sum.iter().any(|&v| v <= 0.0) {
        return params.clone();
    }
    let wb = scene::neutralising(sum.map(|v| v / n as f64));
    // A cone that sees nothing of a deep blue average leaves no ratio to correct.
    if !(wb.temperature.is_finite() && wb.tint.is_finite()) {
        return params.clone();
    }
    Params {
        white_balance: WhiteBalance {
            temperature: wb.temperature.clamp(-1.0, 1.0),
            tint: wb.tint.clamp(-1.0, 1.0),
        },
        ..params.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Pipeline;
    use super::*;

    /// A grey ramp lit by tungsten (CIE illuminant A) and balanced for daylight, the strongest
    /// cast temperature's travel takes out, with a clipped highlight beside it.
    fn cast() -> Rgba32F {
        let cast = [1.618, 1.0, 0.350];
        let mut data: Vec<f32> = (0..1000)
            .flat_map(|i| {
                let grey = 0.05 + 0.55 * i as f32 / 1000.0;
                [grey * cast[0], grey * cast[1], grey * cast[2], 1.0]
            })
            .collect();
        data.extend([1.0, 1.0, 1.0, 1.0]);
        Rgba32F {
            width: 1001,
            height: 1,
            data,
        }
    }

    #[test]
    fn auto_white_balance_turns_a_cast_grey() {
        let input = cast();
        let params = auto_white_balance(&input, &Params::default());
        assert!(params.white_balance.temperature < 0.0, "{params:?}");
        let out = Pipeline::new(input).render(&params).clone();
        for p in out.data.as_chunks::<4>().0.iter().take(1000) {
            let mean = (p[0] + p[1] + p[2]) / 3.0;
            assert!(
                p[..3].iter().all(|v| (v - mean).abs() <= 2e-3 * mean),
                "{p:?}"
            );
        }
    }

    #[test]
    fn auto_exposure_goes_part_of_the_way_and_keeps_the_highlights() {
        // A grey `ev` from middle grey with `bright` of a hundred pixels at `peak`.
        let auto = |ev: f32, bright: usize, peak: f32| {
            let data = (0..100).flat_map(|i| {
                let grey = if i < bright {
                    peak
                } else {
                    MIDDLE_GREY * ev.exp2()
                };
                [grey, grey, grey, 1.0]
            });
            let input = Rgba32F {
                width: 100,
                height: 1,
                data: data.collect(),
            };
            auto_exposure(&input, &Params::default()).exposure
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{a} is not {b}");
        near(auto(-2.0, 0, 0.0), 1.0);
        near(auto(-6.0, 0, 0.0), 1.5);
        near(auto(1.0, 0, 0.0), -0.25);
        near(auto(2.4, 0, 0.0), -0.5);
        near(auto(-2.0, 20, 0.8), 0.322);
        near(auto(-2.0, 2, 1.0), 1.0);
        // Highlights at white already leave nothing to brighten, and never darken.
        assert_eq!(auto(-2.0, 20, 1.5), 0.0);
        near(auto(1.0, 20, 1.5), -0.25);
    }
}
