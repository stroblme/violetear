//! Automatic fixes, each a pure function of the pipeline's input that returns the adjustments
//! with its own fields set.

use rayon::prelude::*;

use super::{Params, Rgba32F, WhiteBalance, scene, tone};

/// Middle grey, 18.45 % as darktable's fulcrum puts it, where auto exposure takes the median.
const MIDDLE_GREY: f32 = 0.1845;

/// The most auto exposure moves, in EV either way.
const MAX_EV: f32 = 4.0;

/// The pixels the median is taken over at most, spread evenly across the photo.
const SAMPLES: usize = 1 << 16;

/// `params` with the exposure that brings the median luminance of `input` to middle grey.
pub fn auto_exposure(input: &Rgba32F, params: &Params) -> Params {
    let step = (input.data.len() / 4 / SAMPLES).max(1);
    let mut ys: Vec<f32> = input
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .step_by(step)
        .map(|p| tone::luminance([p[0], p[1], p[2]]))
        .collect();
    if ys.is_empty() {
        return params.clone();
    }
    let mid = ys.len() / 2;
    let median = *ys.select_nth_unstable_by(mid, f32::total_cmp).1;
    let exposure = if median > 0.0 {
        (MIDDLE_GREY / median).log2().clamp(-MAX_EV, MAX_EV)
    } else {
        MAX_EV
    };
    Params {
        exposure,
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
    fn auto_exposure_takes_the_median_to_middle_grey() {
        let input = cast();
        let params = auto_exposure(&input, &Params::default());
        let out = Pipeline::new(input).render(&params).clone();
        let mut ys: Vec<f32> = out
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| tone::luminance([p[0], p[1], p[2]]))
            .collect();
        ys.sort_by(f32::total_cmp);
        assert!((ys[ys.len() / 2] - MIDDLE_GREY).abs() < 1e-3, "{params:?}");
    }
}
