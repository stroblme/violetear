use super::*;
use crate::decode;
use std::path::Path;
use std::time::Instant;

/// The generated library's Alps photo, a real camera JPEG turned by Orientation 6.
fn photo() -> Rgba32F {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
    decode::decode(&path).unwrap().pixels
}

/// A `width` × `height` photo of `colour(x, y)`, for the stages' tests.
pub(super) fn paint(width: u32, height: u32, colour: impl Fn(u32, u32) -> [f32; 3]) -> Rgba32F {
    Rgba32F {
        width,
        height,
        data: (0..width * height)
            .flat_map(|i| {
                let [r, g, b] = colour(i % width, i / width);
                [r, g, b, 1.0]
            })
            .collect(),
    }
}

/// Repeatable noise from −1 to 1.
pub(super) fn noise(x: u32, y: u32, seed: u32) -> f32 {
    let n = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ seed)
        .wrapping_mul(2_654_435_761);
    (n >> 8) as f32 / (1u32 << 23) as f32 - 1.0
}

/// Params that set every stage away from its identity.
fn busy() -> Params {
    let mut p = Params {
        detail: Detail {
            luma_nr: 0.3,
            chroma_nr: 0.5,
            sharpen_amount: 0.4,
            sharpen_threshold: 0.1,
            clarity: 0.2,
            ..Detail::default()
        },
        white_balance: WhiteBalance {
            temperature: 0.3,
            tint: -0.2,
        },
        exposure: 0.5,
        tone: Tone {
            contrast: 0.4,
            highlights: -0.6,
            shadows: 0.5,
            whites: 0.2,
            blacks: -0.3,
        },
        color: Color {
            vibrance: 0.4,
            saturation: 0.1,
            ..Color::default()
        },
        rolloff: 0.5,
        lens: Lens {
            enabled: true,
            manual_vignetting: -0.3,
            ..Lens::default()
        },
        retouch: Retouch {
            spots: vec![heal(0.3)],
            red_eye: vec![Disc {
                centre: [0.5, 0.5],
                radius: 0.02,
            }],
            feather: 0.01,
        },
        geometry: Geometry {
            rotate: 1,
            flip_h: true,
            straighten: 2.5,
            perspective: geometry::Perspective {
                vertical: 0.2,
                horizontal: -0.1,
            },
            crop: Some(geometry::Crop {
                x: 0.1,
                y: 0.1,
                width: 0.8,
                height: 0.7,
            }),
            ..Geometry::default()
        },
        ..Params::default()
    };
    p.color.mixer[5] = Band {
        hue: 0.3,
        saturation: -0.2,
        luminance: -0.4,
    };
    p.curves.master = Curve(vec![[0.0, 0.05], [0.5, 0.55], [1.0, 1.0]]);
    p.curves.red = Curve(vec![[0.0, 0.0], [0.4, 0.45], [1.0, 1.0]]);
    p
}

/// A heal spot at `x` across, painted from further right.
fn heal(x: f32) -> Spot {
    Spot {
        kind: SpotKind::Heal,
        dst: Disc {
            centre: [x, 0.4],
            radius: 0.05,
        },
        src: [x + 0.3, 0.4],
    }
}

/// A RAW's baseline is no edit: taken over to a rendered photo it leaves the identity, and a
/// rendered photo's edit taken over to a RAW keeps the RAW's contrast. Its pipeline rolls off
/// what passes white, where a rendered photo's passes it on to the display unchanged.
#[test]
fn a_raw_starts_at_its_baseline() {
    let raw = Params::baseline(Kind::Raw);
    assert_eq!(raw.rebased(Kind::Raw, Kind::Image), Params::default());
    let edit = Params {
        exposure: 0.5,
        ..Params::default()
    };
    let want = Params {
        exposure: 0.5,
        ..raw.clone()
    };
    assert_eq!(edit.rebased(Kind::Image, Kind::Raw), want);
    let bright = Rgba32F {
        width: 1,
        height: 1,
        data: vec![2.0, 2.0, 2.0, 1.0],
    };
    let rendered = Pipeline::new(bright.clone())
        .render(&Params::default())
        .data[0];
    let rolled = (Pipeline::new(bright).with_raw(true))
        .render(&Params::default())
        .data[0];
    assert_eq!(rendered, 2.0);
    assert!((rolled - 0.875).abs() < 1e-6, "{rolled}");
}

#[test]
fn default_params_leave_a_decoded_jpeg_within_one_step_of_its_bytes() {
    let input = photo();
    let before = crate::color::to_srgb8(&input);
    let mut pipeline = Pipeline::new(input);
    let after = crate::color::to_srgb8(pipeline.render(&Params::default()));
    assert!(before.iter().zip(&after).all(|(a, b)| a.abs_diff(*b) <= 1));
}

/// The skip hides a stage's maths at its defaults, so each is run there by force, since a
/// stage that is not the identity would change the photo the moment its slider is touched.
#[test]
fn every_stage_run_at_its_defaults_is_the_identity() {
    let input = photo();
    let mut out = input.clone();
    for stage in STAGES {
        stage.run(
            &Params::default(),
            None,
            &Frame::of(&input),
            Some(&input),
            &mut out,
            &mut detail::Planes::default(),
        );
        for (o, i) in out.data.iter().zip(&input.data) {
            assert!(
                (o - i).abs() <= 1e-5 + 1e-5 * i.abs(),
                "{stage:?}: {o} for {i}"
            );
        }
    }
}

/// A photo without colour comes out with red, green and blue equal in every pixel, whether it
/// was taken out of it or never there, in a preview, a part and what a save writes.
#[test]
fn a_photo_without_colour_comes_out_grey() {
    let grey = |bytes: &[u8]| {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2])
    };
    let grey16 = |v: &[u16]| {
        v.as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2])
    };
    let colourful = paint(320, 200, |x, y| {
        let (x, y) = (x as f32 / 319.0, y as f32 / 199.0);
        [
            x * x,
            y * y * 0.9 + 0.01 * noise(x.to_bits(), 3, 1),
            0.7 * x * (1.0 - y),
        ]
    });
    // Every 8-bit level of a grey JPEG as the decoder hands it out.
    let levels = image::RgbImage::from_fn(256, 8, |x, _| image::Rgb([x as u8; 3]));
    let levels = Rgba32F {
        width: 256,
        height: 8,
        data: crate::color::to_linear(&levels.into(), &mut None),
    };
    let mut black_and_white = Params::default();
    black_and_white.color.saturation = -1.0;
    black_and_white.tone.contrast = 0.15;
    let graded = Params {
        exposure: 0.37,
        detail: busy().detail,
        tone: busy().tone,
        color: Color {
            vibrance: 1.0,
            saturation: 1.0,
            ..Color::default()
        },
        rolloff: 0.4,
        geometry: Geometry {
            straighten: 1.5,
            ..Geometry::default()
        },
        ..Params::default()
    };
    for (name, input, params) in [
        ("taken out", &colourful, &black_and_white),
        ("never there", &levels, &graded),
    ] {
        let mut pipeline = Pipeline::new(input.clone());
        let shown = pipeline.render(params).clone();
        assert!(grey(&crate::color::to_srgb8(&shown)), "a preview, {name}");
        let out = [20, 2, 100, 4];
        let mut part = Pipeline::part(input, is_grey(input), 1.0, None, params, out).unwrap();
        assert!(
            grey(&crate::color::to_srgb8(part.render(params))),
            "a part, {name}"
        );
        let mut saved = input.clone();
        apply(&mut saved, params, &LensInfo::default());
        assert!(
            grey(&crate::color::Space::srgb().rgba8(&saved)),
            "an 8-bit save, {name}"
        );
        assert!(
            grey16(&crate::color::Space::srgb().rgba16(&saved)),
            "a 16-bit save, {name}"
        );
    }
}

#[test]
fn plus_one_ev_doubles_linear_values_below_the_rolloff() {
    let input = Rgba32F {
        width: 3,
        height: 1,
        data: vec![0.1, 0.2, 0.3, 1.0, 0.05, 0.3, 0.1, 1.0, 0.5, 0.6, 0.7, 1.0],
    };
    let params = Params {
        exposure: 1.0,
        rolloff: 0.4,
        ..Params::default()
    };
    let out = Pipeline::new(input.clone()).render(&params).data.clone();
    // The knee sits at 0.8, so the first two pixels stay under it and the third rolls off.
    for c in (0..8).filter(|c| c % 4 != 3) {
        assert!(
            (out[c] - 2.0 * input.data[c]).abs() < 1e-6,
            "{c}: {}",
            out[c]
        );
    }
    assert!(out[8..11].iter().all(|&v| v < 1.0) && out[10] > out[9]);
}

#[test]
fn a_change_reruns_only_the_stages_from_the_first_it_touches() {
    let mut pipeline = Pipeline::new(photo());
    let mut params = Params::default();
    pipeline.render(&params);
    assert_eq!(pipeline.runs, []);

    params.tone.contrast = 0.3;
    params.curves.master = Curve(vec![[0.0, 0.1], [1.0, 1.0]]);
    pipeline.render(&params);
    assert_eq!(pipeline.runs, [Stage::Tone, Stage::Curve]);

    pipeline.runs.clear();
    params.rolloff = 0.5;
    pipeline.render(&params);
    assert_eq!(pipeline.runs, [Stage::Display]);

    pipeline.runs.clear();
    params.curves.red = Curve(vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]]);
    let changed = pipeline.render(&params).clone();
    assert_eq!(pipeline.runs, [Stage::Curve, Stage::Display]);

    // Color stays at its identity and is skipped.
    pipeline.runs.clear();
    params.exposure = 0.5;
    pipeline.render(&params);
    assert_eq!(
        pipeline.runs,
        [Stage::Scene, Stage::Tone, Stage::Curve, Stage::Display]
    );

    // Back where it was, the result is the earlier one, as a fresh pipeline renders it.
    params.exposure = 0.0;
    let back = pipeline.render(&params).clone();
    assert_eq!(back, changed);
    assert_eq!(Pipeline::new(photo()).render(&params), &back);

    pipeline.runs.clear();
    pipeline.render(&params);
    assert_eq!(pipeline.runs, []);

    // Geometry comes last, so a straighten or a crop re-runs it alone.
    params.geometry.straighten = 1.5;
    pipeline.render(&params);
    params.geometry.crop = Some(geometry::Crop {
        x: 0.2,
        y: 0.2,
        width: 0.5,
        height: 0.5,
    });
    pipeline.render(&params);
    assert_eq!(pipeline.runs, [Stage::Geometry, Stage::Geometry]);

    // A spot sits on the source, so it re-runs every stage not at its identity.
    pipeline.runs.clear();
    params.retouch.spots.push(heal(0.3));
    pipeline.render(&params);
    assert_eq!(
        pipeline.runs,
        [
            Stage::Retouch,
            Stage::Tone,
            Stage::Curve,
            Stage::Display,
            Stage::Geometry
        ]
    );

    // A sharpening radius without an amount does nothing, and an amount re-runs sharpening
    // and what follows it.
    pipeline.runs.clear();
    params.detail.sharpen_radius = 0.001;
    pipeline.render(&params);
    params.detail.sharpen_amount = 0.5;
    pipeline.render(&params);
    assert_eq!(
        pipeline.runs,
        [Stage::Sharpen, Stage::Display, Stage::Geometry]
    );

    // Noise reduction sits right after retouching, so it re-runs all but that.
    pipeline.runs.clear();
    params.detail.luma_nr = 0.4;
    pipeline.render(&params);
    assert_eq!(
        pipeline.runs,
        [
            Stage::Denoise,
            Stage::Tone,
            Stage::Curve,
            Stage::Sharpen,
            Stage::Display,
            Stage::Geometry
        ]
    );

    // Without a lens profile, turning lens correction on leaves the photo as it was.
    pipeline.runs.clear();
    let before = pipeline.render(&params).clone();
    params.lens.enabled = true;
    assert_eq!(pipeline.render(&params), &before);
    assert_eq!(pipeline.runs, []);
    assert!(pipeline.lens_profile().is_none());

    // The manual vignetting needs no profile, and comes first.
    params.lens.manual_vignetting = 0.2;
    pipeline.render(&params);
    assert_eq!(
        pipeline.runs,
        [
            Stage::Lens,
            Stage::Retouch,
            Stage::Denoise,
            Stage::Tone,
            Stage::Curve,
            Stage::Sharpen,
            Stage::Display,
            Stage::Geometry
        ]
    );
}

/// The detail stages' planes still hold the last run's values, which no run may read.
#[test]
fn a_pipeline_rendering_again_matches_a_fresh_one() {
    let input = paint(120, 80, |x, y| {
        [0.3 + 0.1 * noise(x, y, 1), 0.4, 0.2 + 0.1 * noise(x, y, 2)]
    });
    let mut pipeline = Pipeline::new(input.clone());
    let mut params = busy();
    let moves: [fn(&mut Params); 12] = [
        |p| p.detail.sharpen_radius = 0.01,
        |p| p.detail.sharpen_amount = 0.8,
        |p| p.detail.clarity = -0.5,
        |p| p.detail.chroma_nr = 0.2,
        |p| p.detail.luma_nr = 0.8,
        |p| p.detail.chroma_nr = 0.0,
        |p| p.detail.clarity = 0.0,
        |p| p.detail.chroma_nr = 0.9,
        // Before sharpening, and before noise reduction.
        |p| p.exposure = 0.9,
        |p| p.lens.manual_vignetting = 0.4,
        |p| p.detail.clarity = 0.3,
        |p| p.detail.luma_nr = 0.0,
    ];
    for change in moves {
        change(&mut params);
        let fresh = Pipeline::new(input.clone()).render(&params).clone();
        assert_eq!(pipeline.render(&params), &fresh);
    }
}

/// A spot that comes, moves, grows or goes re-runs the stages by pixel on the rows it changed
/// alone, which leaves the photo as a fresh render has it, with a stage that reads a pixel's
/// neighbours among them or not.
#[test]
fn a_moved_spot_renders_as_a_fresh_pipeline_does() {
    let input = paint(120, 80, |x, y| {
        [0.3 + 0.1 * noise(x, y, 1), 0.4, 0.2 + 0.1 * noise(x, y, 2)]
    });
    for detail in [Detail::default(), busy().detail] {
        let mut params = Params {
            detail,
            retouch: Retouch::default(),
            ..busy()
        };
        let mut pipeline = Pipeline::new(input.clone());
        pipeline.render(&params);
        let moves: [fn(&mut Vec<Spot>); 6] = [
            |spots| spots.push(heal(0.3)),
            |spots| spots[0].dst.centre = [0.4, 0.7],
            |spots| spots.push(heal(0.1)),
            |spots| spots[1].dst.radius = 0.1,
            |spots| {
                spots.remove(0);
            },
            |spots| spots.clear(),
        ];
        for change in moves {
            change(&mut params.retouch.spots);
            let fresh = Pipeline::new(input.clone()).render(&params).clone();
            assert_eq!(pipeline.render(&params), &fresh);
        }
    }
}

/// A save renders in place, the photo's own buffer holding noise reduction's planes and a
/// crop alone moving its rows, to what a pipeline renders from each stage's input into its
/// output, opaque or not.
#[test]
fn a_save_in_place_renders_as_a_pipeline_does() {
    let opaque = paint(240, 160, |x, y| {
        [0.3 + 0.1 * noise(x, y, 1), x as f32 / 240.0, 0.4]
    });
    let mut clear = opaque.clone();
    for (i, px) in clear.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[3] = (i % 7) as f32 / 6.0;
    }
    let canon = lens::tests::canon();
    let mut every = busy();
    every.lens.enabled = true;
    let cropped = Params {
        detail: every.detail,
        geometry: Geometry {
            crop: every.geometry.crop,
            ..Geometry::default()
        },
        ..Params::default()
    };
    for input in [&opaque, &clear] {
        for params in [&every, &cropped] {
            let mut pixels = input.clone();
            apply(&mut pixels, params, &canon);
            let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
            let want = pipeline.render(params);
            assert_eq!((pixels.width, pixels.height), (want.width, want.height));
            // The colour filter sums its scales up in another order on a save.
            for (got, want) in pixels.data.iter().zip(&want.data) {
                assert!((got - want).abs() < 1e-5, "{got} against {want}");
            }
        }
    }
}

/// A resampling keeps the colour of a shape on a transparent ground up to its very edge,
/// whatever the pixels that show nothing hold.
#[test]
fn a_transparent_ground_leaves_no_fringe() {
    let ink = [0.8, 0.3, 0.1];
    let mut input = paint(300, 200, |_, _| ink);
    for (i, px) in input.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % 300) as f32 - 60.0, (i / 300) as f32 - 50.0);
        // A soft edge of two pixels, black where nothing shows.
        let alpha = (40.0 - x.hypot(y)).clamp(0.0, 2.0) / 2.0;
        let [r, g, b] = if alpha > 0.0 { ink } else { [0.0; 3] };
        *px = [r, g, b, alpha];
    }
    let canon = lens::tests::canon();
    let lens = |tca| Params {
        lens: Lens {
            enabled: true,
            vignetting: false,
            tca,
            ..Lens::default()
        },
        ..Params::default()
    };
    let straightened = Params {
        geometry: Geometry {
            straighten: 3.0,
            ..Geometry::default()
        },
        ..Params::default()
    };
    for (name, params) in [
        ("lens", lens(false)),
        ("lens with TCA", lens(true)),
        ("straighten", straightened),
    ] {
        let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
        let out = pipeline.render(&params);
        let mut soft = 0;
        for px in out.data.as_chunks::<4>().0.iter().filter(|p| p[3] > 0.01) {
            soft += i32::from(px[3] < 0.99);
            for c in 0..3 {
                assert!((px[c] - ink[c]).abs() < 1e-3, "{name}: {px:?}");
            }
        }
        assert!(
            soft > 200,
            "{name}: the edge stays soft, {soft} pixels of it"
        );
    }
}

/// Every 8-bit level of grey counts as none in sRGB and the wide spaces, whatever their
/// profiles' rounding makes of it, and one level of difference as a colour.
#[test]
fn a_colour_profile_leaves_a_grey_photo_grey() {
    use moxcms::ColorProfile;
    for profile in [
        ColorProfile::new_srgb(),
        ColorProfile::new_adobe_rgb(),
        ColorProfile::new_display_p3(),
        ColorProfile::new_pro_photo_rgb(),
    ] {
        let read = |blue: u8| {
            let levels = image::RgbImage::from_fn(255, 1, |x, _| {
                image::Rgb([x as u8, x as u8, x as u8 + blue])
            });
            Rgba32F {
                width: 255,
                height: 1,
                data: crate::color::to_linear(&levels.into(), &mut Some(profile.encode().unwrap())),
            }
        };
        assert!(is_grey(&read(0)));
        let coloured = |px: &[f32; 4]| {
            !is_grey(&Rgba32F {
                width: 1,
                height: 1,
                data: px.to_vec(),
            })
        };
        let pixels = read(1);
        // A single level of blue on black is as dark as a wide space's rounding.
        let mut lit = pixels.data.as_chunks::<4>().0.iter().skip(2);
        assert_eq!(lit.find(|px| !coloured(px)), None);
    }
}

/// A line chart without colour keeps red, green and blue equal under a lens whose profile moves
/// red and blue, while a grey area of a colour photo has them moved, by the whole photo and by a
/// part that holds no colour itself.
#[test]
fn only_a_photo_without_colour_is_spared_the_tca_correction() {
    let chart = |colour: f32| {
        paint(600, 400, |x, y| {
            let line = f32::from(u8::from((x + y) / 4 % 2 == 0)) * 0.8 + 0.1;
            match x < 40 {
                true => [line, line, line * colour],
                false => [line; 3],
            }
        })
    };
    let canon = lens::tests::canon();
    let mut params = Params::default();
    params.lens.enabled = true;
    let fringed = |image: &Rgba32F, from: u32| {
        (image.data.as_chunks::<4>().0.iter().enumerate())
            .filter(|(i, _)| *i as u32 % image.width >= from)
            .filter(|(_, p)| (p[0] - p[1]).abs().max((p[2] - p[1]).abs()) > 1e-3)
            .count()
    };
    let render = |image: Rgba32F| {
        let mut pipeline = Pipeline::new(image).with_lens(canon.clone());
        pipeline.render(&params).clone()
    };
    assert_eq!(fringed(&render(chart(1.0)), 0), 0);
    assert!(fringed(&render(chart(0.5)), 100) > 1000);

    let part = |whole: &Rgba32F| {
        let out = [400, 200, 190, 190];
        let mut part =
            Pipeline::part(whole, is_grey(whole), 1.0, lens::find(&canon), &params, out).unwrap();
        assert!(is_grey(&part.input), "the part holds no colour itself");
        fringed(part.render(&params), 0)
    };
    assert_eq!(part(&chart(1.0)), 0);
    assert!(part(&chart(0.5)) > 1000);
}

/// A part renders as the whole photo does, cut to it, with every stage on, a heal reaching in
/// from beside it and the lens's distortion and TCA, in the middle of the output and at its
/// corner.
#[test]
fn a_part_renders_as_the_whole_photo_cut_to_it() {
    let input = paint(360, 240, |x, y| {
        let n = noise(x, y, 7);
        [
            0.3 + 0.1 * n,
            0.2 + x as f32 / 900.0,
            0.4 + y as f32 / 600.0,
        ]
    });
    let mut params = busy();
    params.lens.manual_vignetting = 0.0;
    params.retouch.spots.push(Spot {
        kind: SpotKind::Clone,
        dst: Disc {
            centre: [0.45, 0.5],
            radius: 0.04,
        },
        src: [0.8, 0.2],
    });
    let canon = lens::tests::canon();
    check_part(&input, &canon, &params);
    // The lens alone too, whose distortion the margins of the other stages would hide, on a
    // photo large enough for it to move pixels further than the bicubic's taps reach.
    let lens = Params {
        lens: params.lens,
        ..Params::default()
    };
    let large = paint(1500, 1000, |x, y| [noise(x, y, 3), x as f32 / 1500.0, 0.5]);
    check_part(&large, &canon, &lens);
    // A part made while lens correction was off has the profile for when it goes on.
    let (off, all) = (Params::default(), [0, 0, 360, 240]);
    let mut part =
        Pipeline::part(&input, is_grey(&input), 1.0, lens::find(&canon), &off, all).unwrap();
    assert!(part.covers(1.0, &lens, all) && part.render(&lens) != &input);
    // And noise reduction alone, whose boxes clarity's would hide.
    let denoise = Params {
        detail: Detail {
            luma_nr: 0.5,
            chroma_nr: 0.5,
            ..Detail::default()
        },
        ..Params::default()
    };
    check_part(&large, &canon, &denoise);
    // At half size, where the part is cut from the whole decode and shrunk, against the
    // whole photo shrunk first, both by the same whole number of pixels, away from the
    // shrink's edges.
    let ramp = paint(360, 240, |x, y| [x as f32 / 360.0, y as f32 / 240.0, 0.5]);
    let straightened = Params {
        exposure: 0.3,
        geometry: Geometry {
            straighten: 2.0,
            ..Geometry::default()
        },
        ..Params::default()
    };
    let small = decode::resized(ramp.clone(), 180, 120, false).unwrap();
    let whole = Pipeline::new(small).render(&straightened).clone();
    let out = [40, 30, 60, 40];
    let mut part = Pipeline::part(&ramp, is_grey(&ramp), 0.5, None, &straightened, out).unwrap();
    let got = part.render(&straightened);
    for row in 3..out[3] - 3 {
        for col in 3..out[2] - 3 {
            let i = ((row * out[2] + col) * 4) as usize;
            let j = (((out[1] + row) * whole.width + out[0] + col) * 4) as usize;
            for c in 0..3 {
                let (a, b) = (got.data[i + c], whole.data[j + c]);
                assert!(
                    (a - b).abs() < 2e-3,
                    "half size at {col},{row}: {a} for {b}"
                );
            }
        }
    }
}

fn check_part(input: &Rgba32F, canon: &LensInfo, params: &Params) {
    let mut whole = Pipeline::new(input.clone()).with_lens(canon.clone());
    let rendered = whole.render(params).clone();
    let (fw, fh) = (rendered.width, rendered.height);
    for out in [[fw / 4, fh / 3, fw / 3, fh / 4], [0, 0, fw / 2, fh / 3]] {
        let mut part =
            Pipeline::part(input, is_grey(input), 1.0, lens::find(canon), params, out).unwrap();
        assert!(part.covers(1.0, params, out) && !part.covers(0.5, params, out));
        let got = part.render(params);
        let [x, y, w, h] = out;
        assert_eq!((got.width, got.height), (w, h));
        for row in 0..h {
            for col in 0..w {
                let i = ((row * w + col) * 4) as usize;
                let j = (((y + row) * fw + x + col) * 4) as usize;
                for c in 0..4 {
                    let (a, b) = (got.data[i + c], rendered.data[j + c]);
                    assert!((a - b).abs() < 1e-3, "{out:?} at {col},{row}: {a} for {b}");
                }
            }
        }
    }
}

/// A dark dot near a corner, which lens correction moves by more than its size, stays under the
/// spot that hides it whatever the lens corrects, in a preview, a part and a save.
#[test]
fn a_spot_stays_on_its_content_as_lens_correction_goes_on() {
    let photo = paint(1200, 800, |x, y| {
        let dot = (x as f32 - 96.0).hypot(y as f32 - 80.0) < 4.0;
        [if dot { 0.0 } else { 0.5 }; 3]
    });
    let canon = lens::tests::canon();
    let dots = |image: &Rgba32F| image.data.iter().filter(|v| **v < 0.4).count();
    for distortion in [false, true] {
        let mut params = Params::default();
        params.lens.enabled = true;
        params.lens.distortion = distortion;
        let mut preview = Pipeline::new(photo.clone()).with_lens(canon.clone());
        assert!(dots(preview.render(&params)) > 0, "the dot is in view");
        params.retouch.spots.push(Spot {
            kind: SpotKind::Clone,
            dst: Disc {
                centre: [96.5 / 1200.0, 80.5 / 800.0],
                radius: 7.0 / 800.0,
            },
            src: [0.2, 0.1],
        });
        assert_eq!(dots(preview.render(&params)), 0);
        let (profile, out) = (lens::find(&canon), [0, 0, 300, 200]);
        let mut part = Pipeline::part(&photo, is_grey(&photo), 1.0, profile, &params, out).unwrap();
        assert_eq!(dots(part.render(&params)), 0);
        let mut saved = photo.clone();
        apply(&mut saved, &params, &canon);
        assert_eq!(dots(&saved), 0);
    }
}

/// A preview shrunk with Lanczos3 holds negatives and values above 1 at hard edges.
#[test]
fn values_outside_zero_to_one_stay_finite_through_every_stage() {
    let input = Rgba32F {
        width: 4,
        height: 1,
        data: vec![
            -0.02, 0.1, 0.3, 1.0, 1.4, 0.9, -0.01, 1.0, 0.0, 0.0, 0.0, 1.0, 20.0, 30.0, 25.0, 1.0,
        ],
    };
    let out = Pipeline::new(input).render(&busy()).clone();
    assert!(out.data.iter().all(|v| v.is_finite()), "{:?}", out.data);
}

#[test]
fn params_round_trip_through_toml() {
    let params = busy();
    let text = toml::to_string(&params).unwrap();
    assert_eq!(toml::from_str::<Params>(&text).unwrap(), params);
    // An older preset that lacks fields reads with their defaults.
    let old: Params = toml::from_str("exposure = 1.5\n[tone]\nshadows = 0.2\n").unwrap();
    assert_eq!(old.exposure, 1.5);
    assert_eq!(old.tone.shadows, 0.2);
    assert_eq!(old.curves, Curves::default());
}

/// A photo of gradients and noise, for the timings.
fn synthetic(width: u32, height: u32) -> Rgba32F {
    paint(width, height, |x, y| {
        let n = ((y * width + x).wrapping_mul(2_654_435_761) >> 24) as f32 / 2550.0;
        let (x, y) = (x as f32 / width as f32, y as f32 / height as f32);
        [x * x + n, y * 0.8 + n, 0.5 * x + 0.2 + n]
    })
}

fn median(mut runs: Vec<f64>) -> f64 {
    runs.sort_by(f64::total_cmp);
    runs[runs.len() / 2]
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

/// The engine's timings on a synthetic photo, run on the P-cores of a release build:
/// `nice -n 10 taskset -c 0-7 cargo test --release -p violetear-core -- --ignored --nocapture --exact develop::tests::timings`.
#[test]
#[ignore = "timing, run by hand"]
fn timings() {
    let mut pipeline = Pipeline::new(synthetic(2048, 1365));
    // Without retouching, detail or geometry, so the colour sliders time only their own
    // stages.
    let mut params = Params {
        lens: Lens::default(),
        retouch: Retouch::default(),
        detail: Detail::default(),
        geometry: Geometry::default(),
        ..busy()
    };
    pipeline.render(&params);
    let mut slider = |name: &str, change: &dyn Fn(&mut Params, f32)| {
        let runs = (0..9)
            .map(|i| {
                change(&mut params, i as f32 / 20.0);
                let start = Instant::now();
                pipeline.render(&params);
                ms(start)
            })
            .collect();
        println!("bench preview-2048 {name} {:.1} ms", median(runs));
    };
    slider("rolloff", &|p, v| p.rolloff = 0.3 + v);
    slider("curve", &|p, v| {
        p.curves.blue = Curve(vec![[0.0, v], [1.0, 1.0]])
    });
    slider("hsl", &|p, v| p.color.mixer[2].hue = v);
    slider("tone", &|p, v| p.tone.shadows = v);
    slider("white-balance", &|p, v| p.white_balance.tint = v);
    slider("straighten", &|p, v| p.geometry.straighten = 1.0 + v);
    slider("perspective", &|p, v| {
        p.geometry.perspective.vertical = 0.2 + v
    });
    slider("crop-on-warp", &|p, v| {
        p.geometry.crop = Some(geometry::Crop {
            x: v / 4.0,
            y: 0.1,
            width: 0.7,
            height: 0.7,
        })
    });
    slider("rolloff-on-warp", &|p, v| p.rolloff = 0.3 + v);
    slider("heal-spot", &|p, v| p.retouch.spots = vec![heal(0.1 + v)]);
    let shown = pipeline.render(&params).clone();
    let start = Instant::now();
    let bytes = crate::color::to_srgb8(&shown);
    println!("bench preview-2048 to_srgb8 {:.1} ms", ms(start));
    let start = Instant::now();
    Histogram::from_srgb8(&bytes);
    println!("bench preview-2048 histogram {:.1} ms", ms(start));
    let mut source = pipeline.input().clone();
    let start = Instant::now();
    retouch::apply(&params.retouch, &Frame::of(&source), &mut source);
    println!("bench preview-2048 heal-spot stage {:.1} ms", ms(start));
    // The largest spot the loupe draws, as it is dragged and on its own.
    let largest = |x: f32| Retouch {
        spots: vec![Spot {
            dst: Disc {
                centre: [x, 0.4],
                radius: 0.25,
            },
            ..heal(x)
        }],
        feather: 0.01,
        ..Retouch::default()
    };
    params.geometry = Geometry::default();
    pipeline.render(&params);
    let runs = (0..9)
        .map(|i| {
            params.retouch = largest(0.3 + i as f32 / 100.0);
            let start = Instant::now();
            pipeline.render(&params);
            ms(start)
        })
        .collect();
    println!(
        "bench preview-2048 largest heal-spot {:.1} ms",
        median(runs)
    );
    for (name, photo) in [
        ("preview-2048", &mut source),
        ("full-24mp", &mut synthetic(6000, 4000)),
    ] {
        let frame = Frame::of(photo);
        let start = Instant::now();
        (0..5).for_each(|i| retouch::apply(&largest(0.3 + i as f32 / 100.0), &frame, photo));
        println!(
            "bench {name} largest heal-spot alone {:.1} ms",
            ms(start) / 5.0
        );
    }
    // Each stage alone, lens correction through the RF 24-105's profile.
    let canon = lens::tests::canon();
    let profile = lens::find(&canon);
    let input = pipeline.input().clone();
    let (frame, mut out) = (Frame::of(&input), input.clone());
    let mut planes = detail::Planes::default();
    let mut stage = |name: &str, stage: Stage, params: &Params| {
        let runs = (0..9)
            .map(|_| {
                let start = Instant::now();
                stage.run(
                    params,
                    profile.as_ref(),
                    &frame,
                    Some(&input),
                    &mut out,
                    &mut planes,
                );
                ms(start)
            })
            .collect();
        println!("bench preview-2048 {name} stage {:.1} ms", median(runs));
    };
    stage("color", Stage::Color, &params);
    params.color.mixer = Default::default();
    stage("color without mixer", Stage::Color, &params);
    let corrected = Lens {
        enabled: true,
        ..Lens::default()
    };
    let detail = Params {
        lens: corrected,
        detail: busy().detail,
        ..Params::default()
    };
    stage("denoise", Stage::Denoise, &detail);
    stage("sharpen and clarity", Stage::Sharpen, &detail);
    stage("lens", Stage::Lens, &detail);

    // The detail and lens sliders each on their own, over the colour stages of `busy`
    // without retouching or geometry.
    let without = Params {
        lens: Lens::default(),
        detail: Detail::default(),
        ..busy()
    };
    let base = Params {
        retouch: Retouch::default(),
        geometry: Geometry::default(),
        ..without.clone()
    };
    let mut pipeline = Pipeline::new(synthetic(2048, 1365)).with_lens(canon.clone());
    pipeline.lens_profile();
    type Slider = (&'static str, fn(&mut Params, f32));
    let sliders: [Slider; 5] = [
        ("luma-nr", |p, v| p.detail.luma_nr = 0.3 + v),
        ("chroma-nr", |p, v| p.detail.chroma_nr = 0.3 + v),
        ("sharpen", |p, v| p.detail.sharpen_amount = 0.3 + v),
        ("clarity", |p, v| p.detail.clarity = 0.1 + v),
        ("lens", |p, v| {
            p.lens = Lens {
                enabled: true,
                manual_vignetting: v,
                ..Lens::default()
            }
        }),
    ];
    for (name, change) in sliders {
        let mut params = base.clone();
        pipeline.render(&params);
        let runs = (0..9)
            .map(|i| {
                change(&mut params, i as f32 / 20.0);
                let start = Instant::now();
                pipeline.render(&params);
                ms(start)
            })
            .collect();
        println!("bench preview-2048 {name} {:.1} ms", median(runs));
    }

    let full = synthetic(6000, 4000);
    let everything = Params {
        lens: corrected,
        ..busy()
    };
    for (name, params, lens) in [
        ("all stages", &without, LensInfo::default()),
        ("with lens and detail", &everything, canon.clone()),
    ] {
        let mut pixels = full.clone();
        let start = Instant::now();
        apply(&mut pixels, params, &lens);
        println!("bench full-24mp {name} in place {:.0} ms", ms(start));
    }
}

/// The timings of the part of a 24 MP photo a 1400 × 900 view shows at 1:1, as a zoom past the
/// preview renders it: made and first rendered, and rendered again as exposure moves, which keeps
/// the stages before it. In a process of its own, since what other renders leave with the allocator
/// moves the first one by up to half:
/// `nice -n 10 taskset -c 0-7 cargo test --release -p violetear-core -- --ignored --nocapture --exact develop::tests::part_timings`.
#[test]
#[ignore = "timing, run by hand"]
fn part_timings() {
    let canon = lens::tests::canon();
    let full = synthetic(6000, 4000);
    let without = Params {
        lens: Lens::default(),
        detail: Detail::default(),
        ..busy()
    };
    let everything = Params {
        lens: Lens {
            enabled: true,
            ..Lens::default()
        },
        ..busy()
    };
    for (name, params) in [("colour", &without), ("lens and detail", &everything)] {
        let out = [2000, 1300, 1400, 900];
        let start = Instant::now();
        let mut part =
            Pipeline::part(&full, is_grey(&full), 1.0, lens::find(&canon), params, out).unwrap();
        part.render(params);
        let first = ms(start);
        let mut params = params.clone();
        let runs = (0..9)
            .map(|i| {
                params.exposure = i as f32 / 20.0;
                let start = Instant::now();
                part.render(&params);
                ms(start)
            })
            .collect();
        println!(
            "bench part-24mp-1400x900 {name} first {first:.0} ms exposure {:.1} ms",
            median(runs)
        );
    }
}

/// A hash of every stage's output alone, of a pipeline's renders as its sliders move, of a
/// part and of a save's in-place render, for telling whether a change to the engine keeps its
/// output to the bit: run it on two builds and compare the lines,
/// `cargo test --release -p violetear-core -- --ignored --nocapture hashes`.
#[test]
#[ignore = "compares two builds, run by hand"]
fn hashes() {
    let hash = |name: &str, image: &Rgba32F| {
        let bytes: Vec<u8> = image.data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let hex = blake3::hash(&bytes).to_hex();
        println!(
            "hash {name} {}x{} {}",
            image.width,
            image.height,
            &hex[..16]
        );
    };
    let canon = lens::tests::canon();
    let profile = lens::find(&canon);
    let mut all = busy();
    all.lens.enabled = true;
    let detail = |luma_nr, chroma_nr, sharpen_amount, clarity| Params {
        detail: Detail {
            luma_nr,
            chroma_nr,
            sharpen_amount,
            sharpen_threshold: 0.1,
            clarity,
            ..Detail::default()
        },
        ..Params::default()
    };
    let lens = |tca, distortion, manual_vignetting| Params {
        lens: Lens {
            enabled: true,
            tca,
            distortion,
            manual_vignetting,
            ..Lens::default()
        },
        ..Params::default()
    };
    let geometry = |geometry| Params {
        geometry,
        ..Params::default()
    };
    let cases = [
        ("lens", Stage::Lens, lens(true, true, -0.3)),
        ("lens-no-tca", Stage::Lens, lens(false, true, 0.0)),
        ("lens-tca-only", Stage::Lens, lens(true, false, 0.0)),
        ("lens-vignetting", Stage::Lens, lens(false, false, 0.4)),
        ("retouch", Stage::Retouch, all.clone()),
        ("luma-nr", Stage::Denoise, detail(0.4, 0.0, 0.0, 0.0)),
        ("chroma-nr", Stage::Denoise, detail(0.0, 0.6, 0.0, 0.0)),
        ("denoise", Stage::Denoise, detail(0.3, 0.5, 0.0, 0.0)),
        ("sharpen", Stage::Sharpen, detail(0.0, 0.0, 0.5, 0.0)),
        ("clarity", Stage::Sharpen, detail(0.0, 0.0, 0.0, -0.4)),
        (
            "sharpen-clarity",
            Stage::Sharpen,
            detail(0.0, 0.0, 0.4, 0.3),
        ),
        ("scene", Stage::Scene, all.clone()),
        ("tone", Stage::Tone, all.clone()),
        ("color", Stage::Color, all.clone()),
        ("curve", Stage::Curve, all.clone()),
        ("display", Stage::Display, all.clone()),
        ("geometry", Stage::Geometry, all.clone()),
        (
            "straighten",
            Stage::Geometry,
            geometry(Geometry {
                straighten: -3.0,
                ..Geometry::default()
            }),
        ),
        (
            "turn-crop",
            Stage::Geometry,
            geometry(Geometry {
                rotate: 3,
                flip_v: true,
                crop: all.geometry.crop,
                ..Geometry::default()
            }),
        ),
    ];
    // An odd size, and the timing test's preview, whose clarity box is wider than a band of
    // rows.
    for (width, height) in [(777, 519), (2048, 1365)] {
        let input = paint(width, height, |x, y| {
            let n = noise(x, y, 5);
            [
                0.3 + 0.1 * n + x as f32 / (2 * width) as f32,
                0.2 + 0.05 * noise(x, y, 6) + y as f32 / (2 * height) as f32,
                0.4 + 0.08 * noise(x, y, 7),
            ]
        });
        let frame = Frame::of(&input);
        for (name, stage, params) in &cases {
            let mut out = input.clone();
            let planes = &mut detail::Planes::default();
            stage.run(
                params,
                profile.as_ref(),
                &frame,
                Some(&input),
                &mut out,
                planes,
            );
            hash(&format!("{width} stage {name}"), &out);
        }
        // A pipeline as sliders move, each render after a change of an earlier stage.
        let mut pipeline = Pipeline::new(input.clone()).with_lens(canon.clone());
        let mut params = all.clone();
        type Move = (&'static str, fn(&mut Params));
        let moves: [Move; 7] = [
            ("busy", |_| {}),
            ("luma-nr", |p| p.detail.luma_nr = 0.6),
            ("chroma-nr", |p| p.detail.chroma_nr = 0.2),
            ("sharpen", |p| p.detail.sharpen_amount = 0.7),
            ("clarity", |p| p.detail.clarity = -0.3),
            ("lens", |p| p.lens.manual_vignetting = 0.2),
            ("exposure", |p| p.exposure = -0.4),
        ];
        for (name, change) in moves {
            change(&mut params);
            hash(&format!("{width} render {name}"), pipeline.render(&params));
        }
        let mut pixels = input.clone();
        apply(&mut pixels, &all, &canon);
        hash(&format!("{width} apply"), &pixels);
        let out = [width / 5, height / 4, width / 2, height / 3];
        let mut part =
            Pipeline::part(&input, is_grey(&input), 1.0, lens::find(&canon), &all, out).unwrap();
        hash(&format!("{width} part"), part.render(&all));
        part.render(&params);
        hash(&format!("{width} part moved"), part.render(&params));
    }
}

/// A save's render of a 24 MP photo with lens correction and every detail stage on, for its
/// peak memory: `/usr/bin/time -v <test binary> --ignored --exact develop::tests::memory`.
#[test]
#[ignore = "memory, run by hand"]
fn memory() {
    let peak = || {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            / 1024
    };
    let mut pixels = paint(6000, 4000, |x, y| {
        [0.3 + 0.1 * noise(x, y, 1), y as f32 / 8000.0, 0.5]
    });
    let canon = lens::tests::canon();
    lens::database();
    let before = peak();
    let mut params = busy();
    params.lens.enabled = true;
    let start = Instant::now();
    apply(&mut pixels, &params, &canon);
    let ms = start.elapsed().as_secs_f64() * 1e3;
    println!(
        "bench memory-24mp apply {ms:.0} ms peak {} MB over the photo's {before} MB",
        peak() - before
    );
}
