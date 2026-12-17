//! A RAW's embedded preview, and the EXIF of a RAW that `kamadak-exif` cannot read, through
//! `rawler` (user decision 2026-12-17), the decoder RAW development will read through too.
//!
//! rawler maps a file with `MAP_POPULATE`, which reads all of it, so a read takes the file's
//! first [`HEAD`] bytes and the whole file only where those are not enough, as for a CR3's
//! metadata, part of which lies at its end. A head that ends inside what is read fails, since
//! rawler checks every offset against the bytes it has, and never reads as zeros.

use std::fs::File;
use std::io::Read as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDateTime};
use image::metadata::Orientation;
use rawler::decoders::{Decoder, RawDecodeParams, RawMetadata};
use rawler::formats::tiff::Rational;
use rawler::rawsource::RawSource;

use crate::decode::Source;
use crate::photo::Exif;
use crate::{Error, Result};

/// What a read takes of a RAW first: the metadata and the largest preview of the ARW, CR3, NEF,
/// RAF, ORF and RW2 samples tried lie in it, all but the CR3's metadata, which takes the whole
/// file.
const HEAD: u64 = 8 << 20;

/// `path`'s largest embedded picture as it is stored, the full-size one where rawler finds one,
/// else its preview, else its thumbnail, with the orientation the RAW's metadata gives it.
pub(crate) fn preview(path: &Path) -> Result<Source> {
    let params = RawDecodeParams::default();
    let found = read(path, |file, decoder, whole| {
        // Read first, so a head that lacks it fails before a preview is decoded for nothing.
        let orientation = match decoder.raw_metadata(file, &params) {
            Ok(meta) => meta.exif.orientation,
            // The rest of the file may hold it, as a CR3's does.
            Err(e) if !whole => return Err(e),
            Err(_) => None,
        };
        let orientation = orientation.and_then(|o| Orientation::from_exif(u8::try_from(o).ok()?));
        let image = match decoder.full_image(file, &params)? {
            Some(image) => Some(image),
            None => match decoder.preview_image(file, &params)? {
                Some(image) => Some(image),
                None => decoder.thumbnail_image(file, &params)?,
            },
        };
        let Some(image) = image else {
            return Ok(None);
        };
        Ok(Some((
            image,
            orientation.unwrap_or(Orientation::NoTransforms),
        )))
    })?;
    let (image, orientation) =
        found.ok_or_else(|| Error::Decode(format!("{}: it holds no preview", path.display())))?;
    Ok(Source {
        image,
        icc: None,
        exif: None,
        xmp: None,
        iptc: None,
        orientation,
    })
}

/// What the RAW at `path` says of itself as rawler reads it.
// ponytail: a walk reads a CR3 whole and a RAF, ORF or RW2's first 8 MiB, once a file. A head and
// a tail of 1 MiB each, zeros between, read the six samples' metadata alike, but would read a
// field past them as missing; rawler reading a CR3's metadata without its CTMD is the upgrade.
pub(crate) fn exif(path: &Path) -> Result<Exif> {
    let params = RawDecodeParams::default();
    Ok(fill(&read(path, |file, decoder, _| {
        decoder.raw_metadata(file, &params)
    })?))
}

/// What `f` reads of `path` through rawler, told whether it has the whole file, from the file's
/// head and, where that fails in a file longer than it, from the whole file. A panic, as rawler
/// has on paths a cut or damaged file leads to, fails as an error does.
fn read<T>(
    path: &Path,
    f: impl Fn(&RawSource, &dyn Decoder, bool) -> rawler::Result<T>,
) -> Result<T> {
    let attempt = |file: RawSource, whole: bool| {
        let read = catch_unwind(AssertUnwindSafe(|| {
            let decoder = rawler::get_decoder(&file)?;
            f(&file, decoder.as_ref(), whole)
        }));
        match read {
            Ok(read) => read.map_err(|e| e.to_string()),
            Err(_) => Err("its decoder panicked".to_string()),
        }
    };
    let io = |e| Error::io(path.display(), e);
    let file = File::open(path).map_err(io)?;
    let len = file.metadata().map_err(io)?.len();
    let failed = |why: String| Error::Decode(format!("{}: {why}", path.display()));
    // A placeholder, which rawler would log an error for at each of its decoders.
    if len == 0 {
        return Err(failed("it is empty".to_string()));
    }
    let mut head = Vec::new();
    file.take(HEAD).read_to_end(&mut head).map_err(io)?;
    let cut = len > HEAD;
    match attempt(
        RawSource::new_from_shared_vec(Arc::new(head)).with_path(path),
        !cut,
    ) {
        Err(_) if cut => attempt(RawSource::new(path).map_err(io)?, true).map_err(failed),
        read => read.map_err(failed),
    }
}

/// colibri's fields of rawler's `meta`, where the camera comes under the names rawler cleans it
/// to, as `Sony` for `SONY`, and the size is left to the file's header.
fn fill(meta: &RawMetadata) -> Exif {
    let exif = &meta.exif;
    let real = |r: Option<Rational>| r.filter(|r| r.d != 0).map(|r| r.n as f32 / r.d as f32);
    let taken = |t: &Option<String>| {
        NaiveDateTime::parse_from_str(t.as_deref()?.trim(), "%Y:%m:%d %H:%M:%S").ok()
    };
    let zone = |z: &Option<String>| z.as_deref()?.trim().parse::<FixedOffset>().ok();
    // Degrees, minutes and seconds, the sign in the reference letter.
    let degrees = |dms: Option<[Rational; 3]>, reference: &Option<String>, negative: &str| {
        let sum: f64 = (dms?.iter())
            .zip([1.0, 60.0, 3600.0])
            .map(|(r, per)| (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d) / per))
            .sum::<Option<f64>>()?;
        Some(match reference.as_deref().map(str::trim) {
            Some(r) if r == negative => -sum,
            _ => sum,
        })
    };
    let (taken, zone) = match taken(&exif.date_time_original) {
        Some(t) => (Some(t), zone(&exif.offset_time_original)),
        None => (taken(&exif.modify_date), zone(&exif.offset_time)),
    };
    let gps = exif.gps.as_ref().and_then(|gps| {
        let lat = degrees(gps.gps_latitude, &gps.gps_latitude_ref, "S")?;
        Some((
            lat,
            degrees(gps.gps_longitude, &gps.gps_longitude_ref, "W")?,
        ))
    });
    let lens = (exif.lens_model.clone())
        .or_else(|| meta.lens.as_ref().map(|l| l.lens_model.clone()))
        .unwrap_or_default();
    Exif {
        taken,
        zone,
        make: meta.make.trim().to_string(),
        model: meta.model.trim().to_string(),
        lens: lens.trim().to_string(),
        focal_mm: real(exif.focal_length),
        aperture: real(exif.fnumber),
        exposure_s: real(exif.exposure_time),
        iso: (exif.iso_speed_ratings.map(u32::from))
            .or(exif.recommended_exposure_index)
            .or(exif.iso_speed),
        gps,
        orientation: (exif.orientation)
            .and_then(|o| u8::try_from(o).ok())
            .filter(|o| (1..=8).contains(o))
            .unwrap_or(1),
        width: 0,
        height: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rawler::exif::ExifGPS;

    #[test]
    fn rawlers_fields_map_onto_colibris() {
        let r = |n, d| Rational { n, d };
        let meta = RawMetadata {
            exif: rawler::exif::Exif {
                modify_date: Some("2025:08:03 06:43:56".into()),
                offset_time: Some("+02:00".into()),
                fnumber: Some(r(28, 10)),
                exposure_time: Some(r(1, 0)),
                recommended_exposure_index: Some(800),
                orientation: Some(6),
                gps: Some(ExifGPS {
                    gps_latitude_ref: Some("S".into()),
                    gps_latitude: Some([r(33, 1), r(51, 1), r(36, 1)]),
                    gps_longitude: Some([r(151, 1), r(12, 1), r(0, 1)]),
                    ..ExifGPS::default()
                }),
                ..Default::default()
            },
            make: "Sony".into(),
            model: "ILCE-7CM2".into(),
            lens: None,
            unique_image_id: None,
            rating: None,
        };
        let exif = fill(&meta);
        assert_eq!(exif.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        assert_eq!(exif.zone.unwrap().local_minus_utc(), 7200);
        assert_eq!((exif.aperture, exif.exposure_s), (Some(2.8), None));
        assert_eq!((exif.iso, exif.orientation), (Some(800), 6));
        assert_eq!(exif.camera(), "Sony ILCE-7CM2");
        let (lat, lon) = exif.gps.unwrap();
        assert!((lat + 33.86).abs() < 1e-9 && (lon - 151.2).abs() < 1e-9);
        // A CR3 without a fix still hands out a GPS directory, which is no place.
        let mut empty = meta;
        empty.exif.gps = Some(ExifGPS::default());
        assert_eq!(fill(&empty).gps, None);
    }

    /// rawler names the generator's camera by its clean model, where kamadak-exif reads the
    /// EXIF's `Canon EOS R6`, so both read as the same camera.
    #[test]
    fn a_dngs_exif_reads_through_rawler() {
        let dir = tempfile::tempdir().unwrap();
        let jpeg = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let raw = dir.path().join("IMG_0104.DNG");
        let dng = crate::testing::dng(&std::fs::read(jpeg).unwrap(), 6, "2025:08:03 06:43:56");
        std::fs::write(&raw, dng).unwrap();
        let exif = super::exif(&raw).unwrap();
        assert_eq!(
            (exif.camera(), exif.lens.as_str(), exif.orientation),
            ("Canon EOS R6".to_string(), "RF24-105mm F4 L IS USM", 6)
        );
        assert_eq!(exif.taken.unwrap().to_string(), "2025-08-03 06:43:56");
        let exposure = (exif.focal_mm, exif.aperture, exif.exposure_s, exif.iso);
        assert_eq!(exposure, (Some(105.0), Some(4.0), Some(0.004), Some(400)));
        assert_eq!(crate::exif::read(&raw).unwrap().camera(), exif.camera());
    }
}
