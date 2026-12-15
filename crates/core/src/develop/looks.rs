//! Built-in looks, each a few colour and tone adjustments a photo can start from.
//!
//! A look sets only the fields it names, so applying one keeps the photo's lens correction,
//! retouching, detail and geometry, and any adjustment the look leaves alone. Applying a second
//! look sets its own fields over the first's. One list of fields per look lays it, says whether a
//! photo still holds it and takes it off again, so the three never drift apart.

use super::{Curve, Params};

/// A built-in look: its name and the fields it sets.
pub struct Look {
    pub name: &'static str,
    /// Sets each of the look's fields to its own value, or to `from`'s where there is one.
    fields: fn(&mut Params, Option<&Params>),
}

impl Look {
    /// Lay the look onto `p`.
    pub fn lay(&self, p: &mut Params) {
        (self.fields)(p, None);
    }

    /// Whether `p` holds every value the look sets, so it shows as on.
    pub fn holds(&self, p: &Params) -> bool {
        let mut laid = p.clone();
        self.lay(&mut laid);
        laid == *p
    }

    /// Put each value the look sets back as `before` held it, keeping every other.
    pub fn take_off(&self, p: &mut Params, before: &Params) {
        (self.fields)(p, Some(before));
    }
}

/// Each `field = value` set on `p`, or copied from `from` where there is one.
macro_rules! set {
    ($p:ident, $from:ident, $($($field:ident).+ = $value:expr),+ $(,)?) => {
        $($p.$($field).+ = match $from {
            Some(from) => Clone::clone(&from.$($field).+),
            None => $value,
        };)+
    };
}

/// The built-in looks.
pub fn looks() -> &'static [Look] {
    &[
        Look {
            name: "Black & White",
            fields: black_and_white,
        },
        Look {
            name: "Warm",
            fields: warm,
        },
        Look {
            name: "Cool",
            fields: cool,
        },
        Look {
            name: "Vivid",
            fields: vivid,
        },
        Look {
            name: "Matte",
            fields: matte,
        },
        Look {
            name: "Vintage",
            fields: vintage,
        },
    ]
}

/// All colour taken out in Oklab, which keeps each colour's lightness as the eye sees it, and a
/// little contrast, which a photo without colour needs to keep its depth.
fn black_and_white(p: &mut Params, from: Option<&Params>) {
    set!(p, from, color.saturation = -1.0, tone.contrast = 0.15);
}

/// Warmer light, and a touch of vibrance to keep the blues from going grey.
fn warm(p: &mut Params, from: Option<&Params>) {
    set!(
        p,
        from,
        white_balance.temperature = 0.2,
        color.vibrance = 0.1
    );
}

/// Cooler light, and a touch of vibrance to keep skin from going grey.
fn cool(p: &mut Params, from: Option<&Params>) {
    set!(
        p,
        from,
        white_balance.temperature = -0.2,
        color.vibrance = 0.1
    );
}

/// Vibrance more than saturation, so dull colours gain the most and vivid ones do not clip, and
/// some contrast.
fn vivid(p: &mut Params, from: Option<&Params>) {
    set!(
        p,
        from,
        color.vibrance = 0.4,
        color.saturation = 0.1,
        tone.contrast = 0.2,
    );
}

/// Blacks lifted to a dark grey and whites held below white through the master curve, which
/// keeps the midtones' contrast, and slightly muted colour.
fn matte(p: &mut Params, from: Option<&Params>) {
    set!(
        p,
        from,
        curves.master = Curve(vec![[0.0, 0.1], [0.25, 0.27], [0.75, 0.76], [1.0, 0.96]]),
        color.saturation = -0.1,
    );
}

/// Faded film: lifted blacks and dimmed whites, muted colour, and blue shadows and yellow
/// highlights from the blue curve, lifted at the bottom and lowered at the top.
fn vintage(p: &mut Params, from: Option<&Params>) {
    set!(
        p,
        from,
        curves.master = Curve(vec![[0.0, 0.06], [0.5, 0.5], [1.0, 0.94]]),
        curves.red = Curve(vec![[0.0, 0.02], [0.5, 0.52], [1.0, 1.0]]),
        curves.blue = Curve(vec![[0.0, 0.1], [0.5, 0.48], [1.0, 0.88]]),
        color.saturation = -0.25,
        white_balance.temperature = 0.1,
    );
}

#[cfg(test)]
mod tests {
    use super::super::{Detail, Geometry, Lens, Pipeline, Rgba32F};
    use super::*;

    /// A sweep of hues across and of lightness down, in linear Rec.2020.
    fn colours() -> Rgba32F {
        let (w, h) = (120u32, 40u32);
        Rgba32F {
            width: w,
            height: h,
            data: (0..w * h)
                .flat_map(|i| {
                    let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                    let wave = |shift: f32| {
                        let v = 0.5 + 0.5 * (std::f32::consts::TAU * (x + shift)).cos();
                        (0.05 + 0.9 * v) * (0.1 + 0.8 * y)
                    };
                    [wave(0.0), wave(1.0 / 3.0), wave(2.0 / 3.0), 1.0]
                })
                .collect(),
        }
    }

    #[test]
    fn each_look_sets_only_colour_and_changes_the_photo() {
        let input = colours();
        let before = crate::color::to_srgb8(&input);
        for look in looks() {
            let name = look.name;
            let mut params = Params {
                lens: Lens {
                    enabled: true,
                    ..Lens::default()
                },
                detail: Detail {
                    sharpen_amount: 0.3,
                    ..Detail::default()
                },
                geometry: Geometry {
                    rotate: 1,
                    ..Geometry::default()
                },
                ..Params::default()
            };
            let set = params.clone();
            look.lay(&mut params);
            assert_eq!(
                (
                    &params.lens,
                    &params.retouch,
                    &params.detail,
                    &params.geometry
                ),
                (&set.lens, &set.retouch, &set.detail, &set.geometry),
                "{name}"
            );
            let text = toml::to_string(&params).unwrap();
            assert_eq!(toml::from_str::<Params>(&text).unwrap(), params, "{name}");
            assert!(look.holds(&params) && !look.holds(&set), "{name}");
            let mut off = params.clone();
            look.take_off(&mut off, &set);
            assert_eq!(off, set, "{name} takes off all it laid");

            let mut look_only = Params::default();
            look.lay(&mut look_only);
            let after = Pipeline::new(input.clone()).render(&look_only).clone();
            let bytes = crate::color::to_srgb8(&after);
            let moved = before
                .iter()
                .zip(&bytes)
                .filter(|(a, b)| a.abs_diff(**b) > 4);
            assert!(moved.count() > before.len() / 4, "{name}");
            if name == "Black & White" {
                for p in after.data.as_chunks::<4>().0 {
                    assert!((p[0] - p[1]).abs().max((p[1] - p[2]).abs()) < 1e-3 * p[1].max(1e-3));
                }
            }
        }
    }

    #[test]
    fn several_looks_hold_at_once_and_each_takes_off_only_its_own_values() {
        let look = |name| looks().iter().find(|l| l.name == name).unwrap();
        let (bw, warm) = (look("Black & White"), look("Warm"));
        let mut p = Params::default();
        assert!(!looks().iter().any(|l| l.holds(&p)));
        p.tone.contrast = 0.3;
        let before = p.clone();
        bw.lay(&mut p);
        warm.lay(&mut p);
        p.exposure = 0.5;
        assert!(bw.holds(&p) && warm.holds(&p), "a later edit keeps both on");
        bw.take_off(&mut p, &before);
        assert_eq!(
            (p.color.saturation, p.tone.contrast, p.exposure),
            (0.0, 0.3, 0.5)
        );
        assert!(!bw.holds(&p) && warm.holds(&p));
    }
}
