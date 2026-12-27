//! HEIF and AVIF photos, read by `heifer`.
//!
//! The file crops and turns its picture itself (`clap`, `irot` and `imir`), which the decoder does,
//! so the Orientation of its EXIF counts for nothing (ISO/IEC 23008-12). HEVC, which a HEIF is
//! mostly coded in, is read with the feature `hevc` alone.

use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use heifer::{Error as Failed, HeifFile, Image, ItemId, Options};
use heifer_isobmff::boxes::{ColorInfo, Property};
use image::metadata::Orientation;
use image::{DynamicImage, ImageBuffer};

use crate::decode::{MAX_ALLOC, Source, stands_in};
use crate::photo::Kind;
use crate::{Error, Result, color};

/// Whether a file that starts with `head` is made of the boxes a HEIF and an AVIF are.
pub(crate) fn is(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
}

/// The photo at `path`, decoded on at most `threads` threads, one for each core where that is 0.
pub(crate) fn read(path: &Path, threads: usize) -> Result<Source> {
    let bytes = std::fs::read(path).map_err(|e| Error::io(path.display(), e))?;
    attempt(|| {
        let file = parse(&bytes)?;
        let id = file.primary_id;
        let image = match heifer::item_info(&file, id)?.bit_depth {
            // In half the memory, which no file of the fault `parse` mends is spared.
            8 => shallow(heifer::decode_rgba8(&bytes, &options(threads))?),
            _ => deep(heifer::decode_item(&file, id, &options(threads))?),
        };
        // Only a save reads these, so one that does not read costs only itself.
        Ok(Source {
            exif: file.exif(id).ok().flatten(),
            xmp: file.xmp(id).ok().flatten(),
            iptc: file.iptc(id).ok().flatten(),
            ..source(image, &file, id)
        })
    })
    .map_err(|e| Error::Decode(format!("{}: {e}", path.display())))
}

/// The largest preview a camera filed in the HEIF or AVIF at `path` that may stand in for the
/// photo, decoded on `threads` threads as [`read`] is, `None` where its longer side is under
/// `least` and for a file of any other kind.
pub(crate) fn preview(path: &Path, least: u32, threads: usize) -> Option<Source> {
    // By its name first, since a video starts alike and would be read whole.
    let mut file =
        (Kind::of(path) == Some(Kind::Image)).then(|| std::fs::File::open(path).ok())??;
    let mut bytes = Vec::new();
    file.by_ref().take(12).read_to_end(&mut bytes).ok()?;
    if !is(&bytes) {
        return None;
    }
    file.read_to_end(&mut bytes).ok()?;
    attempt(|| {
        let file = parse(&bytes)?;
        let size = |id| heifer::item_info(&file, id).map(|info| (info.width, info.height));
        let photo = size(file.primary_id)?;
        let mut previews: Vec<_> = (file.referencing_items(file.primary_id, b"thmb").into_iter())
            // One in a JPEG, which the decoder reads none of, has no size either.
            .filter_map(|id| Some((size(id).ok()?, id)))
            .filter(|&(size, _)| size.0.max(size.1) >= least && stands_in(size, photo))
            .collect();
        previews.sort_unstable();
        let (_, id) = previews.pop().ok_or(Failed::Invalid("no preview"))?;
        let image = heifer::decode_item(&file, id, &options(threads))?;
        Ok(source(deep(image), &file, id))
    })
    .ok()
}

/// What `read` makes of a file, a panic on a damaged one failing as an error does.
fn attempt<T>(read: impl FnOnce() -> Result<T, Failed>) -> Result<T, Failed> {
    catch_unwind(AssertUnwindSafe(read)).unwrap_or(Err(Failed::Invalid("its decoder panicked")))
}

/// The decoder's limits, which it holds a file's own numbers against before it allocates.
fn options(threads: usize) -> Options {
    Options::new()
        .with_max_threads(threads)
        .with_max_pixels(MAX_ALLOC / 8)
        .with_max_memory_bytes(MAX_ALLOC)
}

/// The file in `bytes`, a Sony camera's with the range its samples have.
///
/// A Sony's file calls its samples limited in range in its container and full in its HEVC, and
/// they are full, as the JPEG preview beside them shows, while the container goes first by the
/// standard, which would stretch the contrast by a sixth. A file of another make is read as it says.
fn parse(bytes: &[u8]) -> Result<HeifFile<'_>, Failed> {
    #[allow(unused_mut)]
    let mut file = HeifFile::parse(bytes)?;
    #[cfg(feature = "hevc")]
    if full_in_stream(&file) && sony(&file) {
        for property in &mut file.properties {
            if let Property::Color(ColorInfo::Nclx { full_range, .. }) = property {
                *full_range = true;
            }
        }
    }
    Ok(file)
}

/// Whether the EXIF of `file` names Sony as the maker of its camera.
#[cfg(feature = "hevc")]
fn sony(file: &HeifFile) -> bool {
    let exif = file.exif(file.primary_id).ok().flatten();
    exif.is_some_and(|exif| crate::exif::make(exif).eq_ignore_ascii_case("sony"))
}

/// Whether every picture in `file` is HEVC whose stream says its samples have the full range.
#[cfg(feature = "hevc")]
fn full_in_stream(file: &HeifFile) -> bool {
    let mut streams = (file.properties.iter())
        .filter_map(|property| match property {
            Property::HevcConfig(config) => Some(&config.nal_units),
            _ => None,
        })
        .peekable();
    streams.peek().is_some()
        && streams.all(|units| {
            heifer_hevc_dec::decoder::parse_base_parameter_sets(units).is_ok_and(|sets| {
                let mut sps = sets.sps.iter().flatten().peekable();
                sps.peek().is_some()
                    && sps.all(|sps| {
                        (sps.vui.as_ref()).is_some_and(|said| said.video_full_range_flag)
                    })
            })
        })
}

/// `image` as the picture of the item `id`, in the item's colours and upright.
fn source(image: DynamicImage, file: &HeifFile, id: ItemId) -> Source {
    Source {
        image,
        icc: profile(file, id),
        exif: None,
        xmp: None,
        iptc: None,
        orientation: Orientation::NoTransforms,
    }
}

/// The profile of the item `id`, its ICC profile or one made of its code points, or that of the
/// first tile of a grid, which names them where the grid does not. `None` stands for sRGB, as MIAF
/// has it for a file that says nothing.
fn profile(file: &HeifFile, id: ItemId) -> Option<Vec<u8>> {
    let tile = file.referenced_items(id, b"dimg").first();
    [Some(&id), tile].into_iter().flatten().find_map(|&id| {
        if let Ok(Some(icc)) = file.icc_profile(id) {
            return Some(icc.to_vec());
        }
        file.item_properties(id).ok()?.find_map(|property| {
            let Property::Color(ColorInfo::Nclx {
                primaries,
                transfer,
                ..
            }) = property
            else {
                return None;
            };
            color::cicp_profile((*primaries).try_into().ok()?, (*transfer).try_into().ok()?)
        })
    })
}

/// `image` of 8 bits a sample, without its alpha where that is opaque.
fn shallow(image: Image<u8>) -> DynamicImage {
    let (width, height) = (image.width, image.height);
    let made = match image.has_alpha {
        true => ImageBuffer::from_raw(width, height, image.data).map(DynamicImage::ImageRgba8),
        false => {
            ImageBuffer::from_raw(width, height, image.into_rgb8()).map(DynamicImage::ImageRgb8)
        }
    };
    made.expect("the decoder fills its picture")
}

/// `image` of more bits a sample in 16, without its alpha where that is opaque, in its own memory.
fn deep(image: Image<u16>) -> DynamicImage {
    let (width, height, mut data) = (image.width, image.height, image.data);
    let most = (1u32 << image.bit_depth) - 1;
    let wide = |v: u16| ((u32::from(v) * 65535 + most / 2) / most) as u16;
    if image.has_alpha {
        data.iter_mut().for_each(|v| *v = wide(*v));
        return ImageBuffer::from_raw(width, height, data)
            .map(DynamicImage::ImageRgba16)
            .expect("the decoder fills its picture");
    }
    let pixels = data.len() / 4;
    for i in 0..pixels {
        for c in 0..3 {
            data[i * 3 + c] = wide(data[i * 4 + c]);
        }
    }
    data.truncate(pixels * 3);
    ImageBuffer::from_raw(width, height, data)
        .map(DynamicImage::ImageRgb16)
        .expect("the decoder fills its picture")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{self, decode_scaled};
    use heifer::{
        EncodeCodec, EncodeFormat, EncodeOptions, Metadata, MetadataPatch, TransformAction,
    };
    use heifer_isobmff::boxes::Av1Config;
    use heifer_isobmff::writer::{Av1ImageSpec, HeifWriter};

    /// Two halves of `width` × `height` in `depth` bits, `left` beside `right`.
    fn halves(width: u32, height: u32, depth: u8, left: [u16; 3], right: [u16; 3]) -> Image {
        let row = (0..width).flat_map(|x| {
            let [r, g, b] = if x < width / 2 { left } else { right };
            [r, g, b, (1 << depth) - 1]
        });
        let data = row.collect::<Vec<_>>().repeat(height as usize);
        Image::new(width, height, depth, false, data)
    }

    fn avif() -> EncodeOptions {
        (EncodeOptions::new().with_codec(EncodeCodec::Av1)).with_format(EncodeFormat::Lossless)
    }

    /// EXIF of a camera by `make` that says to turn its photo a quarter clockwise, as phones write
    /// beside the `irot` that does it.
    fn exif(make: &str) -> Metadata {
        Metadata::new().with_exif(crate::testing::camera(make, "2026:12:27 10:00:00"))
    }

    /// Write `bytes` to a file of `name` in `dir`.
    fn write(dir: &tempfile::TempDir, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Add an AVIF's picture of `w` × `h` in a `grey` of 8 bits.
    fn add(writer: &mut HeifWriter, w: u32, h: u32, grey: u16) -> ItemId {
        let bytes = heifer::encode(&halves(w, h, 8, [grey; 3], [grey; 3]), &avif()).unwrap();
        let file = HeifFile::parse(&bytes).unwrap();
        let config = (file.properties.iter()).find_map(|property| match property {
            Property::Unknown(kind, config) if &kind.0 == b"av1C" => Some(config),
            _ => None,
        });
        let config = Av1Config::parse(config.unwrap()).unwrap();
        let data = file.item_data(file.primary_id).unwrap();
        writer.add_av1_image(&Av1ImageSpec::new(w, h, config, &data))
    }

    /// The pixel at `x` of the first row, linear.
    fn at(decoded: &decode::Decoded, x: usize) -> [f32; 3] {
        *decoded.pixels.data[x * 4..].first_chunk().unwrap()
    }

    #[test]
    fn a_photo_is_turned_once_and_keeps_its_depth_and_its_gamut() {
        let dir = tempfile::tempdir().unwrap();
        // Display P3's red in the left half and a grey 8 bits have no step for in the right one.
        let image = halves(64, 32, 10, [1023, 0, 0], [514; 3]);
        let options = avif().with_nclx(12, 13, 0);
        let file = heifer::encode_with_metadata(&image, &exif("Canon"), &options).unwrap();
        // The encoder says upright in the EXIF, where a phone leaves the camera's word.
        let file = crate::testing::replaced(&file, &[0x12, 1, 3, 0, 1, 0, 0, 0, 1], 8, 6);
        // A quarter clockwise, three of them the other way.
        let patch = MetadataPatch::new().with_rotation(TransformAction::Set(3));
        let path = write(
            &dir,
            "a.avif",
            &heifer::remux_metadata(&file, &patch).unwrap(),
        );

        let decoded = decode::decode(&path).unwrap();
        assert_eq!((decoded.pixels.width, decoded.pixels.height), (32, 64));
        let [red, ..] = at(&decoded, 0);
        // P3's red in Rec.2020, which sRGB's stays under.
        assert!((red - 0.7539).abs() < 2e-3, "{red}");
        assert!(at(&decoded, 0)[1] < 0.05);
        let grey = decoded.pixels.data[63 * 32 * 4];
        let want = ((514.0 / 1023.0 + 0.055) / 1.055f32).powf(2.4);
        assert!((grey - want).abs() < 1e-4, "{grey} for {want}");

        let said = crate::exif::read(&path).unwrap();
        assert_eq!((said.width, said.height, said.orientation), (32, 64, 1));
        assert_eq!(said.make, "Canon");
        let mut carried = decoded.exif.unwrap();
        let left = Orientation::remove_from_exif_chunk(&mut carried);
        assert_eq!(left, Some(Orientation::NoTransforms));
    }

    /// White lies where the standard has diffuse white, and what is brighter above it.
    #[test]
    fn hdr_has_its_diffuse_white_at_one() {
        let dir = tempfile::tempdir().unwrap();
        // The signals of 203 and of 1000 cd/m² as ITU-R BT.2408 gives them for each curve.
        for (transfer, white, peak) in [(16, 0.5807, 0.7518), (18, 0.75, 1.0)] {
            let code = |signal: f32| [(signal * 1023.0).round() as u16; 3];
            let image = halves(16, 16, 10, code(white), code(peak));
            let options = avif().with_nclx(9, transfer, 0);
            let path = write(&dir, "a.avif", &heifer::encode(&image, &options).unwrap());
            let decoded = decode::decode(&path).unwrap();
            for (x, want) in [(0, 1.0), (15, 1000.0 / 203.0)] {
                for v in at(&decoded, x) {
                    assert!((v / want - 1.0).abs() < 0.015, "{transfer}: {v} for {want}");
                }
            }
            // A save has no space of 8 bits for it, so it is written in sRGB.
            assert!(color::Space::of(decoded.icc.unwrap()).is_none());
        }
    }

    #[cfg(feature = "hevc")]
    #[test]
    fn a_sonys_samples_are_full_in_range_whatever_its_container_says() {
        let dir = tempfile::tempdir().unwrap();
        let image = halves(64, 32, 10, [200; 3], [800; 3]);
        let options = EncodeOptions::new().with_quality(100);
        let dark = |make: &str, limited: bool| {
            let file = heifer::encode_with_metadata(&image, &exif(make), &options).unwrap();
            // The last byte of its `nclx`, whose stream goes on saying full.
            let file = match limited {
                true => crate::testing::replaced(&file, b"colrnclx\0\x01\0\x0d\0\x06\x80", 14, 0),
                false => file,
            };
            at(&decode::decode(&write(&dir, "a.HIF", &file)).unwrap(), 4)[1]
        };
        let full = dark("SONY", false);
        assert!((dark("SONY", true) - full).abs() < 1e-6);
        assert!(dark("Canon", true) < full * 0.8, "as its container says");
    }

    #[test]
    fn the_largest_preview_of_the_photos_shape_stands_in_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = HeifWriter::new();
        let photo = add(&mut writer, 900, 600, 50);
        let previews = [
            (600, 400, 100),
            (690, 460, 150),
            (800, 600, 200),
            (300, 200, 250),
        ];
        for (w, h, grey) in previews {
            let preview = add(&mut writer, w, h, grey);
            writer.add_reference(*b"thmb", preview, &[photo]);
        }
        writer.set_primary(photo);
        let path = write(&dir, "a.avif", &writer.finish());
        let shown = crate::thumb::embedded(&path).unwrap();
        assert_eq!(
            (shown.dimensions(), shown.get_pixel(9, 9).0[0]),
            ((690, 460), 150)
        );
        // A thumbnail it fills is made of it too, and a larger one of the photo.
        for (edge, grey) in [(512, 150), (800, 50)] {
            let made = crate::thumb::pixels(&path, edge).unwrap().rgba;
            assert_eq!((made.width(), made.get_pixel(9, 9).0[0]), (edge, grey));
        }

        let alone = heifer::encode(&halves(64, 32, 8, [9; 3], [9; 3]), &avif()).unwrap();
        assert!(decode::preview(&write(&dir, "a.avif", &alone)).is_none());
    }

    /// Neither a panic nor memory a header alone asks for.
    #[test]
    fn a_damaged_file_does_not_decode() {
        let dir = tempfile::tempdir().unwrap();
        let image = halves(64, 32, 10, [200, 300, 400], [800; 3]);
        let mut coded = vec![("a.avif", avif())];
        if cfg!(feature = "hevc") {
            coded.push(("a.heic", EncodeOptions::new()));
        }
        for (name, options) in coded {
            let whole = heifer::encode_with_metadata(&image, &exif("SONY"), &options).unwrap();
            crate::testing::damaged(&whole, |bytes| {
                let path = write(&dir, name, bytes);
                let _ = (
                    decode_scaled(&path, 16),
                    decode::preview(&path),
                    crate::exif::read(&path),
                );
            });
            let cut = write(&dir, name, &whole[..whole.len() * 2 / 3]);
            assert!(matches!(decode_scaled(&cut, 16), Err(Error::Decode(_))));
        }
        // One tile a grid of 65536 × 65536 is made of over and over.
        let mut writer = HeifWriter::new();
        let tile = add(&mut writer, 512, 512, 9);
        let tiles = vec![tile; 128 * 128];
        let grid = writer.add_grid(128, 128, 65536, 65536, &tiles, None, None);
        writer.set_primary(grid);
        let huge = decode_scaled(&write(&dir, "a.avif", &writer.finish()), 16);
        assert!(matches!(huge, Err(Error::Decode(why)) if why.contains("limit")));
    }
}
