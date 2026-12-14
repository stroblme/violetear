//! Saving an edit, the photo decoded whole, rendered, encoded and written beside its sidecar.
//!
//! The output is sRGB in this slice, converted exactly from linear Rec.2020 through moxcms and
//! tagged with moxcms's own sRGB profile. A JPEG and a PNG carry the original's EXIF along, its
//! Orientation upright as the pixels already are, while a TIFF does not yet. JPEGs are written by
//! jpeg-encoder, which is based in part on the work of the Independent JPEG Group.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::{DynamicImage, ImageBuffer, ImageEncoder};
use rayon::prelude::*;

use crate::decode::{self, Rgba32F};
use crate::develop::{self, LensInfo, Params};
use crate::fs::Etag;
use crate::{Error, Result, color, sidecar};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// 8-bit and 4:2:0, at a `quality` from 1 to 100.
    Jpeg { quality: u8 },
    /// 16-bit.
    Png,
    /// 16-bit and uncompressed.
    Tiff,
}

impl Format {
    /// The extensions a file of this format may have, the first the one a batch names it with.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Format::Jpeg { .. } => &["jpg", "jpeg"],
            Format::Png => &["png"],
            Format::Tiff => &["tif", "tiff"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOptions {
    pub format: Format,
    /// Whether an existing file may be written over, the source among them.
    pub overwrite: bool,
    /// What [`export_batch`] puts after each source's name.
    pub suffix: String,
}

impl Default for ExportOptions {
    fn default() -> ExportOptions {
        ExportOptions {
            format: Format::Jpeg { quality: 90 },
            overwrite: false,
            suffix: String::new(),
        }
    }
}

/// Render `source` with `params` and save it as `dest`, with the source's sidecar beside it.
///
/// A `dest` that exists, or whose sidecar does, is refused as [`Error::Exists`] unless
/// `opts.overwrite` allows it. Writing over the source leaves its sidecar where it is, and is
/// refused as [`Error::ChangedOnDisk`] if the source changed after it was read.
pub fn export(source: &Path, params: &Params, dest: &Path, opts: &ExportOptions) -> Result<()> {
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");
    let exts = opts.format.extensions();
    // A WebP or GIF source has no encoder here, so it is never written over in another format.
    if !exts.contains(&ext.to_ascii_lowercase().as_str()) {
        return Err(Error::Encode(format!(
            "{}: this format is named .{}",
            dest.display(),
            exts.join(" or .")
        )));
    }
    let dest_sidecar = sidecar::path_for(dest);
    // Taken before the source is read, so that any change to it from here on fails the write.
    let expected = etag(dest)?;
    if !opts.overwrite && (expected.is_some() || etag(&dest_sidecar)?.is_some()) {
        return Err(Error::Exists(dest.display().to_string()));
    }
    let canonical = |p: &Path| p.canonicalize().map_err(|e| Error::io(p.display(), e));
    let same = expected.is_some() && canonical(source)? == canonical(dest)?;

    let decoded = decode::decode(source)?;
    let mut pixels = decoded.pixels;
    // Lens correction looks its profile up by the camera and lens the source's EXIF names.
    let lens = match params.lens.enabled {
        true => LensInfo::from(&crate::exif::read(source)?),
        false => LensInfo::default(),
    };
    develop::apply(&mut pixels, params, &lens);
    let bytes = encode(pixels, decoded.exif.as_deref(), opts.format)
        .map_err(|e| Error::Encode(format!("{}: {e}", dest.display())))?;
    crate::fs::write(dest, &bytes, expected)?;

    if !same {
        match crate::fs::read(&sidecar::path_for(source)) {
            Ok((xmp, _)) => {
                crate::fs::write(&dest_sidecar, &xmp, None)?;
            }
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// [`export`] for each of `sources` into `dest_dir`, one file per core, each named
/// `{name}{suffix}.{ext}` after its source's name without the extension.
///
/// The results come in the order of `sources`, and a name two sources share goes to the first of
/// them, the others refused as [`Error::Exists`]. `progress` hears how many are done after each.
pub fn export_batch(
    sources: &[PathBuf],
    params: &Params,
    dest_dir: &Path,
    opts: &ExportOptions,
    progress: impl Fn(usize) + Sync,
) -> Vec<Result<PathBuf>> {
    let dests: Vec<PathBuf> = sources
        .iter()
        .map(|source| {
            let mut name = source.file_stem().unwrap_or_default().to_owned();
            name.push(&opts.suffix);
            name.push(".");
            name.push(opts.format.extensions()[0]);
            dest_dir.join(name)
        })
        .collect();
    let done = AtomicUsize::new(0);
    sources
        .par_iter()
        .zip(dests.par_iter())
        .enumerate()
        .map(|(i, (source, dest))| {
            let result = if dests[..i].contains(dest) {
                Err(Error::Exists(dest.display().to_string()))
            } else {
                export(source, params, dest, opts).map(|()| dest.clone())
            };
            progress(done.fetch_add(1, Ordering::Relaxed) + 1);
            result
        })
        .collect()
}

/// The etag of `path`, `None` where nothing is there.
fn etag(path: &Path) -> Result<Option<Etag>> {
    match Etag::of(path) {
        Ok(etag) => Ok(Some(etag)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `pixels` in sRGB as `format`, tagged with the sRGB profile and carrying `exif`. The linear
/// pixels are dropped once quantised, before the encoder's own buffers grow.
fn encode(pixels: Rgba32F, exif: Option<&[u8]>, format: Format) -> Result<Vec<u8>, String> {
    let icc = moxcms::ColorProfile::new_srgb()
        .encode()
        .map_err(|e| format!("encoding the sRGB profile: {e}"))?;
    let (width, height) = (pixels.width, pixels.height);
    let mut out = Vec::new();
    match format {
        Format::Jpeg { quality } => {
            let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
                return Err(format!(
                    "a JPEG holds 65,535 pixels a side, not {width}×{height}"
                ));
            };
            let failed = |e: jpeg_encoder::EncodingError| e.to_string();
            let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
            // jpeg-encoder's own default turns to 4:4:4 from quality 90.
            encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
            encoder.add_icc_profile(&icc).map_err(failed)?;
            // A JPEG's EXIF is one APP1 segment of under 64 KiB, which a PNG's or TIFF's can
            // outgrow, and the photo is then saved without it.
            if let Some(Err(e)) = exif.map(|exif| encoder.add_exif_metadata(exif)) {
                tracing::warn!("leaving out EXIF too large for a JPEG: {e}");
            }
            let rgba = color::to_srgb8_exact(&pixels);
            drop(pixels);
            encoder
                .encode(&rgba, w, h, jpeg_encoder::ColorType::Rgba)
                .map_err(failed)?;
        }
        Format::Png | Format::Tiff => {
            let opaque = pixels.data.as_chunks::<4>().0.iter().all(|p| p[3] >= 1.0);
            let rgba = color::to_srgb16(&pixels);
            drop(pixels);
            let image = if opaque {
                let rgb = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]]);
                DynamicImage::ImageRgb16(
                    ImageBuffer::from_raw(width, height, rgb.collect())
                        .expect("three values a pixel"),
                )
            } else {
                DynamicImage::ImageRgba16(
                    ImageBuffer::from_raw(width, height, rgba).expect("four values a pixel"),
                )
            };
            let failed = |e: image::ImageError| e.to_string();
            let unsupported = |e: image::error::UnsupportedError| e.to_string();
            if format == Format::Png {
                let mut encoder = PngEncoder::new(&mut out);
                encoder.set_icc_profile(icc).map_err(unsupported)?;
                if let Some(exif) = exif {
                    encoder
                        .set_exif_metadata(exif.to_vec())
                        .map_err(unsupported)?;
                }
                image.write_with_encoder(encoder).map_err(failed)?;
            } else {
                let mut encoder = TiffEncoder::new(Cursor::new(&mut out));
                encoder.set_icc_profile(icc).map_err(unsupported)?;
                image.write_with_encoder(encoder).map_err(failed)?;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The generated library's Alps photo, a Canon JPEG turned by Orientation 6, copied into
    /// `dir` with a sidecar beside it.
    fn photo(dir: &Path) -> PathBuf {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let path = dir.join("IMG_0104.JPG");
        std::fs::copy(fixture, &path).unwrap();
        std::fs::write(sidecar::path_for(&path), XMP).unwrap();
        path
    }

    const XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;

    fn icc_and_size(path: &Path) -> (Option<Vec<u8>>, (u32, u32)) {
        use image::ImageDecoder;
        let mut decoder = image::ImageReader::open(path)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .into_decoder()
            .unwrap();
        (decoder.icc_profile().unwrap(), decoder.dimensions())
    }

    #[test]
    fn a_jpeg_saves_with_the_srgb_profile_the_exif_and_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("out").join("IMG_0104.jpg");
        std::fs::create_dir(dest.parent().unwrap()).unwrap();
        let params = Params {
            exposure: 0.5,
            ..Params::default()
        };
        export(&source, &params, &dest, &ExportOptions::default()).unwrap();

        // Turned upright as decoding turned it, so the EXIF says upright too.
        let (icc, size) = icc_and_size(&dest);
        assert_eq!(size, (400, 600));
        // The profile's header holds the time it was made at, in bytes 24 to 35.
        let srgb = moxcms::ColorProfile::new_srgb().encode().unwrap();
        let icc = icc.unwrap();
        assert_eq!((&icc[..24], &icc[36..]), (&srgb[..24], &srgb[36..]));
        let exif = crate::exif::read(&dest).unwrap();
        assert_eq!(
            (exif.make.as_str(), exif.model.as_str()),
            ("Canon", "Canon EOS R6")
        );
        assert_eq!(exif.orientation, 1);
        assert_eq!(
            std::fs::read_to_string(sidecar::path_for(&dest)).unwrap(),
            XMP
        );
    }

    #[test]
    fn an_export_takes_the_size_of_its_crop() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let dest = dir.path().join("cropped.jpg");
        let params = Params {
            geometry: develop::Geometry {
                crop: Some(develop::geometry::Crop {
                    x: 0.25,
                    y: 0.25,
                    width: 0.5,
                    height: 0.5,
                }),
                ..Default::default()
            },
            ..Params::default()
        };
        export(&source, &params, &dest, &ExportOptions::default()).unwrap();
        assert_eq!(icc_and_size(&dest).1, (200, 300));
    }

    /// The source's EXIF names a Canon EOS R6 with its RF 24-105, which LensFun holds, so turning
    /// lens correction on changes the photo.
    #[test]
    fn lens_correction_finds_the_lens_the_sources_exif_names() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let opts = ExportOptions {
            format: Format::Png,
            ..ExportOptions::default()
        };
        let mut params = Params::default();
        let (plain, corrected) = (dir.path().join("plain.png"), dir.path().join("lens.png"));
        export(&source, &params, &plain, &opts).unwrap();
        params.lens.enabled = true;
        export(&source, &params, &corrected, &opts).unwrap();
        let pixels = |path: &Path| image::open(path).unwrap().into_rgb16().into_raw();
        assert_ne!(pixels(&plain), pixels(&corrected));
    }

    /// A 16-bit grey that is no 8-bit level comes back to within a step, which a byte-order slip
    /// or an 8-bit detour would miss by far.
    #[test]
    fn png_and_tiff_save_sixteen_bits() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("grey.png");
        // `image` reads a TIFF's tags into a buffer as large as the image, at about 32 bytes for
        // each byte of a tag, so the photo is made large enough to bring its profile back.
        let grey: Vec<u16> = [12_345, 40_000, 51_234].repeat(64 * 64);
        DynamicImage::ImageRgb16(ImageBuffer::from_raw(64, 64, grey.clone()).unwrap())
            .save(&source)
            .unwrap();
        for (format, name) in [(Format::Png, "out.png"), (Format::Tiff, "out.tif")] {
            let dest = dir.path().join(name);
            let opts = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &dest, &opts).unwrap();
            assert!(icc_and_size(&dest).0.is_some(), "{name}");
            let back = image::open(&dest).unwrap().into_rgb16().into_raw();
            for (b, g) in back.iter().zip(&grey) {
                assert!(b.abs_diff(*g) <= 1, "{name}: {b} for {g}");
            }
        }
    }

    #[test]
    fn writing_over_a_file_needs_the_flag_and_keeps_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let source = photo(dir.path());
        let before = std::fs::read(&source).unwrap();
        let opts = ExportOptions::default();
        assert_eq!(
            export(&source, &Params::default(), &source, &opts),
            Err(Error::Exists(source.display().to_string()))
        );
        assert_eq!(std::fs::read(&source).unwrap(), before);

        let overwrite = ExportOptions {
            overwrite: true,
            ..opts
        };
        export(&source, &Params::default(), &source, &overwrite).unwrap();
        assert_ne!(std::fs::read(&source).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(sidecar::path_for(&source)).unwrap(),
            XMP
        );
        let entries = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(entries, 2, "no sidecar copy and no temp file left");
    }

    #[test]
    fn a_batch_names_by_the_source_and_gives_a_shared_name_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = photo(dir.path());
        let second = dir.path().join("IMG_0104.png");
        std::fs::copy(&first, &second).unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let opts = ExportOptions {
            suffix: "-edit".into(),
            ..ExportOptions::default()
        };
        let calls = AtomicUsize::new(0);
        let results = export_batch(&[first, second], &Params::default(), &out, &opts, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
        });
        let named = out.join("IMG_0104-edit.jpg");
        assert_eq!(results[0], Ok(named.clone()));
        assert_eq!(results[1], Err(Error::Exists(named.display().to_string())));
        assert_eq!(calls.into_inner(), 2);
    }

    /// A 24 MP JPEG export on the P-cores of a release build:
    /// `nice -n 10 taskset -c 0-7 cargo test --release -p colibri-core -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, run by hand"]
    fn timings() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("big.jpg");
        let (w, h) = (6000u32, 4000u32);
        let rgb: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let n = (i.wrapping_mul(2_654_435_761) >> 29) as u8;
                [(x / 24) as u8 ^ n, (y / 16) as u8, ((x + y) / 40) as u8 ^ n]
            })
            .collect();
        let mut bytes = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut bytes, 90);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
        encoder
            .encode(&rgb, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
            .unwrap();
        std::fs::write(&source, bytes).unwrap();

        let params = Params {
            exposure: 0.3,
            tone: develop::Tone {
                contrast: 0.3,
                shadows: 0.4,
                ..Default::default()
            },
            color: develop::Color {
                vibrance: 0.3,
                ..Default::default()
            },
            rolloff: 0.3,
            ..Params::default()
        };
        let formats = [
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("jpeg", Format::Jpeg { quality: 90 }),
            ("png", Format::Png),
            ("tiff", Format::Tiff),
        ];
        for (run, (name, format)) in formats.into_iter().enumerate() {
            let dest = dir.path().join(format!("{run}.{}", format.extensions()[0]));
            let opts = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            let start = std::time::Instant::now();
            export(&source, &params, &dest, &opts).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1e3;
            println!("bench export-24mp-{name} {ms:.0} ms");
        }
    }
}
