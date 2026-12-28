use super::*;
use image::DynamicImage;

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
    assert_eq!(icc, Some(color::srgb_profile()));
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
fn a_saves_srgb_profile_is_one_libpng_accepts() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.png");
    let opts = ExportOptions {
        format: Format::Png,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &opts).unwrap();

    let icc = icc_and_size(&dest).0.unwrap();
    let be = |at: usize| u32::from_be_bytes(icc[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!((be(0), icc.len() % 4), (icc.len(), 0));
    // The PCS illuminant libpng compares with, D50 in s15Fixed16.
    let d50 = [0, 0, 0xF6, 0xD6, 0, 1, 0, 0, 0, 0, 0xD3, 0x2D];
    assert_eq!(icc[68..80], d50);
    for entry in (132..).step_by(12).take(be(128)) {
        assert_eq!(be(entry + 4) % 4, 0, "tag {:?}", &icc[entry..entry + 4]);
    }
    // What moxcms's own encoding reads as, moved and not changed.
    let read = moxcms::ColorProfile::new_from_slice(&icc).unwrap();
    let own = moxcms::ColorProfile::new_srgb().encode().unwrap();
    let own = moxcms::ColorProfile::new_from_slice(&own).unwrap();
    assert_eq!(read.red_trc, own.red_trc);
    assert_eq!(read.green_colorant, own.green_colorant);
    assert_eq!(
        format!("{:?}", read.description),
        format!("{:?}", own.description)
    );
}

#[test]
fn two_saves_of_one_edit_are_equal_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let params = Params {
        exposure: 0.5,
        ..Params::default()
    };
    for format in [Format::Jpeg { quality: 90 }, Format::Png, Format::Tiff] {
        let ext = format.extensions()[0];
        let saves = ["a", "b"].map(|name| {
            let dest = dir.path().join(format!("{name}.{ext}"));
            let opts = ExportOptions {
                format,
                ..ExportOptions::default()
            };
            export(&source, &params, &dest, &opts).unwrap();
            std::fs::read(dest).unwrap()
        });
        assert!(saves[0] == saves[1], "{ext}");
        // The profile's creation date, which moxcms would stamp with the time of the save.
        let icc = icc_and_size(&dir.path().join(format!("a.{ext}")))
            .0
            .unwrap();
        assert_eq!(
            icc[24..36],
            [0x07, 0xEA, 0, 12, 0, 19, 0, 0, 0, 0, 0, 0],
            "{ext}"
        );
    }
}

#[test]
fn a_tiffs_directory_and_exif_lie_before_its_strips() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.tif");
    let opts = ExportOptions {
        format: Format::Tiff,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &opts).unwrap();

    let bytes = std::fs::read(&dest).unwrap();
    let mut tiff = tiff::decoder::Decoder::new(Cursor::new(&bytes)).unwrap();
    let strips = tiff.get_tag_u32_vec(Tag::StripOffsets).unwrap();
    let first = *strips.iter().min().unwrap() as usize;
    let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert!(
        ifd < first,
        "the directory at {ifd}, the strips from {first}"
    );
    // What a library over WebDAV reads of a file larger than its head.
    let (exif, _) = crate::exif::read_head(&bytes[..first]);
    assert_eq!((exif.make.as_str(), exif.width), ("Canon", 400));
    assert_eq!(decode::decode(&dest).unwrap().pixels.width, 400);
}

/// A RAW saves from its development whole, in the colours its generated DNG recorded, with
/// its camera in the EXIF and Lightroom's sidecar copied where it has none of its own.
#[test]
fn a_raw_saves_from_its_development() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = std::fs::read(photo(dir.path())).unwrap();
    let source = dir.path().join("IMG_1.DNG");
    // Turned as the fixture's EXIF turns it.
    std::fs::write(
        &source,
        crate::testing::dng(&jpeg, 6, "2025:08:03 06:43:56"),
    )
    .unwrap();
    std::fs::write(dir.path().join("IMG_1.xmp"), XMP).unwrap();
    let dest = dir.path().join("out.png");
    let opts = ExportOptions {
        format: Format::Png,
        ..ExportOptions::default()
    };
    // Two EV down, one undoing the development's lift, puts the middle under the roll-off's
    // knee, at half the JPEG's light.
    let params = Params {
        exposure: -2.0,
        ..Params::default()
    };
    export(&source, &params, &dest, &opts).unwrap();
    let (saved, want) = (
        decode::decode(&dest).unwrap(),
        decode::decode(&photo(dir.path())).unwrap(),
    );
    assert_eq!(saved.size, want.size);
    let (w, h) = (want.pixels.width as usize, want.pixels.height as usize);
    let middle = 4 * (h / 2 * w + w / 2);
    for c in 0..3 {
        let (got, want) = (
            saved.pixels.data[middle + c],
            want.pixels.data[middle + c] / 2.0,
        );
        assert!((got - want).abs() < 0.02, "{c}: {got} for {want}");
    }
    assert_eq!(crate::exif::read(&dest).unwrap().camera(), "Canon EOS R6");
    assert_eq!(sidecar::read(&dest).unwrap().rating, Some(4));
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
    DynamicImage::ImageRgb16(image::ImageBuffer::from_raw(64, 64, grey.clone()).unwrap())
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

/// A TIFF carries the EXIF too, the camera, the exposure and the place, compressed without
/// loss, a TIFF saved again keeps it, and its alpha reads back as alpha.
#[test]
fn a_tiff_saves_compressed_with_the_exif() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.tif");
    let opts = ExportOptions {
        format: Format::Tiff,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &opts).unwrap();
    let (before, after) = (crate::exif::read(&source), crate::exif::read(&dest));
    let (before, after) = (before.unwrap(), after.unwrap());
    assert_eq!(
        (after.model, after.exposure_s, after.gps, after.orientation),
        (before.model.clone(), before.exposure_s, before.gps, 1)
    );
    let file = std::fs::File::open(&dest).unwrap();
    let raw = ::exif::Reader::new()
        .read_from_container(&mut std::io::BufReader::new(file))
        .unwrap();
    let compression = raw.get_field(::exif::Tag::Compression, ::exif::In::PRIMARY);
    assert_eq!(compression.and_then(|f| f.value.get_uint(0)), Some(8));
    // `image` hands out no TIFF's EXIF, so saving that TIFF again reads it from the file.
    let again = dir.path().join("again.jpg");
    export(&dest, &Params::default(), &again, &ExportOptions::default()).unwrap();
    let again = crate::exif::read(&again).unwrap();
    assert_eq!((again.model, again.gps), (before.model, before.gps));

    let clear = dir.path().join("clear.png");
    let ramp = image::RgbaImage::from_fn(64, 64, |x, y| image::Rgba([x as u8, 0, 0, y as u8]));
    ramp.save(&clear).unwrap();
    let dest = dir.path().join("clear.tif");
    export(&clear, &Params::default(), &dest, &opts).unwrap();
    let back = image::open(&dest).unwrap().into_rgba8();
    assert_eq!(back.get_pixel(63, 40)[3], 40);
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

/// A dangling link, which the check before the render takes for nothing, stands for a file
/// made at the destination while the photo renders, and the save refuses to land on it.
#[test]
fn a_new_destination_refuses_a_file_made_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("taken.jpg");
    std::os::unix::fs::symlink("nowhere", &dest).unwrap();
    assert_eq!(
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default()
        ),
        Err(Error::Exists(dest.display().to_string()))
    );
    assert!(dest.symlink_metadata().unwrap().is_symlink());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);

    // A sidecar made at its name takes the new photo back with it.
    let dest = dir.path().join("new.jpg");
    let dest_sidecar = sidecar::path_for(&dest);
    std::os::unix::fs::symlink("nowhere", &dest_sidecar).unwrap();
    assert_eq!(
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default()
        ),
        Err(Error::Exists(dest_sidecar.display().to_string()))
    );
    assert!(!dest.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
}

/// A sidecar linked to the photo changes as the photo is written, which stands for another
/// tool's change during the render, and an overwrite refuses to write over it.
#[test]
fn an_overwrite_refuses_a_sidecar_changed_during_the_render() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.jpg");
    std::fs::copy(&source, &dest).unwrap();
    std::os::unix::fs::symlink("out.jpg", sidecar::path_for(&dest)).unwrap();
    let overwrite = ExportOptions {
        overwrite: true,
        ..ExportOptions::default()
    };
    let refused = export(&source, &Params::default(), &dest, &overwrite);
    assert!(
        matches!(refused, Err(Error::ChangedOnDisk { .. })),
        "{refused:?}"
    );
    assert!(decode::decode(&dest).is_ok(), "the photo is no sidecar");
}

/// A sidecar another tool changed during the render, an etag older than the file, stops the
/// save before the photo is written over, so both stay as they were and no temp file is left.
#[test]
fn a_sidecar_that_cannot_be_written_leaves_the_photo_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.jpg");
    std::fs::copy(&source, &dest).unwrap();
    let dest_sidecar = sidecar::path_for(&dest);
    std::fs::write(&dest_sidecar, XMP).unwrap();
    let seen = Etag::of(&dest_sidecar).unwrap();
    std::fs::write(&dest_sidecar, format!("{XMP} ")).unwrap();
    let before = std::fs::read(&dest).unwrap();
    let refused = write_both(
        &dest,
        b"new",
        Some(Etag::of(&dest).unwrap()),
        Some(XMP.into()),
        Some(seen),
        false,
    );
    assert!(
        matches!(refused, Err(Error::ChangedOnDisk { .. })),
        "{refused:?}"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), before);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
}

/// An overwrite that carries no sidecar takes away the one there, which described the file
/// it replaced.
#[test]
fn an_overwrite_carrying_nothing_removes_the_old_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let dest = dir.path().join("out.jpg");
    let overwrite = ExportOptions {
        overwrite: true,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &overwrite).unwrap();
    assert!(sidecar::path_for(&dest).exists());
    std::fs::remove_file(sidecar::path_for(&source)).unwrap();
    export(&source, &Params::default(), &dest, &overwrite).unwrap();
    assert!(!sidecar::path_for(&dest).exists());
}

/// A copy is rendered already, so darktable's history, which darktable would apply to it
/// again, stays behind, while the rating, the tags, darktable's colour label and its flag
/// that keeps the copy from reading as a legacy edit go along.
#[test]
fn a_carried_darktable_sidecar_leaves_its_history_behind() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable.xmp");
    let labelled = std::fs::read_to_string(fixture).unwrap().replace(
        "   <darktable:history>",
        "   <darktable:colorlabels><rdf:Seq><rdf:li>2</rdf:li></rdf:Seq></darktable:colorlabels>\n   <darktable:history>",
    );
    std::fs::write(sidecar::path_for(&source), labelled).unwrap();
    let dest = dir.path().join("out.jpg");
    export(
        &source,
        &Params::default(),
        &dest,
        &ExportOptions::default(),
    )
    .unwrap();

    let xmp = std::fs::read_to_string(sidecar::path_for(&dest)).unwrap();
    assert!(
        !xmp.contains("history") && !xmp.contains("iop_order") && xmp.contains("presets"),
        "{xmp}"
    );
    let meta = sidecar::read(&dest).unwrap();
    assert_eq!(
        (meta.rating, meta.label, meta.tags),
        (
            Some(1),
            Some(crate::Label::Green),
            vec!["Folk".into(), "toto".into()]
        )
    );
}

/// Writing over the source without the place, or with the copyright alone, takes the place
/// out of the source's own sidecar too, which keeps the rest.
#[test]
fn writing_over_the_source_without_the_place_strips_its_own_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable-gps.xmp");
    for metadata in [Metadata::NoGps, Metadata::CopyrightOnly] {
        std::fs::copy(&fixture, sidecar::path_for(&source)).unwrap();
        let opts = ExportOptions {
            overwrite: true,
            metadata,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &source, &opts).unwrap();
        let meta = sidecar::read(&source).unwrap();
        assert_eq!((meta.gps, meta.rating), (None, Some(1)), "{metadata:?}");
    }
}

/// Writing over the source takes `tiff:Orientation` out of its own sidecar whatever metadata
/// goes along, as the pixels are upright now, and leaves a sidecar without it alone.
#[test]
fn writing_over_the_source_takes_the_orientation_out_of_its_own_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let path = sidecar::path_for(&source);
    let turned = XMP.replace(
        "xmp:Rating",
        r#"xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6" tiff:ImageWidth="600" xmp:Rating"#,
    );
    for metadata in [Metadata::All, Metadata::NoGps, Metadata::CopyrightOnly] {
        let opts = ExportOptions {
            overwrite: true,
            metadata,
            ..ExportOptions::default()
        };
        std::fs::write(&path, &turned).unwrap();
        export(&source, &Params::default(), &source, &opts).unwrap();
        let xmp = std::fs::read_to_string(&path).unwrap();
        assert!(
            !xmp.contains("Orientation")
                && xmp.contains("ImageWidth")
                && xmp.contains(r#"xmp:Rating="4""#),
            "{metadata:?}: {xmp}"
        );
        let upright = Etag::of(&path).unwrap();
        export(&source, &Params::default(), &source, &opts).unwrap();
        assert_eq!(Etag::of(&path).unwrap(), upright, "{metadata:?}");
    }
}

/// Writing over the source leaves darktable's history and Camera Raw's settings out of its own
/// sidecar, which darktable or Lightroom would apply again to the photo now holding the edit,
/// and keeps every other field.
#[test]
fn writing_over_the_source_leaves_the_edits_of_other_tools_out_of_its_own_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable.xmp");
    let edited = std::fs::read_to_string(fixture).unwrap().replace(
        r#"xmp:Rating="1""#,
        r#"xmp:Rating="1" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+0.35" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" GCamera:MotionPhoto="1""#,
    );
    std::fs::write(sidecar::path_for(&source), edited).unwrap();
    let opts = ExportOptions {
        overwrite: true,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &source, &opts).unwrap();
    let xmp = std::fs::read_to_string(sidecar::path_for(&source)).unwrap();
    assert!(
        !xmp.contains("darktable:history")
            && !xmp.contains("iop_order")
            && !xmp.contains("Exposure2012")
            && !xmp.contains("MotionPhoto"),
        "{xmp}"
    );
    assert!(
        xmp.contains("auto_presets_applied") && xmp.contains("hlrecovery.arw"),
        "{xmp}"
    );
    assert_eq!(sidecar::read(&source).unwrap().rating, Some(1));
}

/// A batch of RAWs saves each from its development whole, its memory reckoned from its
/// photosites.
#[test]
fn a_batch_saves_raws_from_their_development() {
    let dir = tempfile::tempdir().unwrap();
    let jpeg = std::fs::read(photo(dir.path())).unwrap();
    let sources = ["a.DNG", "b.DNG"].map(|name| {
        let path = dir.path().join(name);
        std::fs::write(&path, crate::testing::dng(&jpeg, 6, "2025:08:03 06:43:56")).unwrap();
        path
    });
    assert_eq!(crate::raw::size(&sources[0]).unwrap(), (600, 400));
    let go = AtomicBool::new(false);
    let out = dir.path().join("out");
    let opts = ExportOptions::default();
    for saved in export_batch(&sources, |_| Params::default(), &out, &opts, &go, |_| {}) {
        assert_eq!(decode::decode(&saved.unwrap()).unwrap().size, (400, 600));
    }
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
        template: "{name}-edit".into(),
        ..ExportOptions::default()
    };
    let calls = AtomicUsize::new(0);
    let gone = dir.path().join("gone.jpg");
    let sources = [first, second, gone.clone()];
    let go = AtomicBool::new(false);
    let results = export_batch(
        &sources,
        |_| Params::default(),
        &out,
        &opts,
        &go,
        |_| {
            calls.fetch_add(1, Ordering::Relaxed);
        },
    );
    let named = out.join("IMG_0104-edit.jpg");
    assert_eq!(results[0], Ok(named.clone()));
    assert_eq!(results[1], Err(Error::Exists(named.display().to_string())));
    assert_eq!(results[2], Err(Error::NotFound(gone.display().to_string())));
    assert_eq!(calls.into_inner(), 3);
}

/// Photos of a library elsewhere are named by what its index says of them, a pair alike, and each
/// is fetched for its own save, but for one whose name another has. One that does not come fails
/// alone.
#[test]
fn a_batch_from_elsewhere_names_by_the_index_and_fetches_each_photo_once() {
    let dir = tempfile::tempdir().unwrap();
    let copy = photo(dir.path());
    let there = |rel: &str| Path::new("ssh://host/photos").join(rel);
    let row = |rel: &str, taken: Option<&str>| {
        let photo = Photo {
            rel: rel.into(),
            kind: Kind::Image,
            size: 1,
            // Noon in UTC, the same day in the zones a build runs in.
            mtime_ns: 1_577_880_000_000_000_000,
            exif: crate::Exif {
                taken: taken.map(|t| t.parse().unwrap()),
                ..Default::default()
            },
            meta: Default::default(),
        };
        (there(rel), photo)
    };
    let rows = HashMap::from([
        row("a/one.jpg", Some("2024-05-06T07:08:09")),
        row("a/one.png", None),
        row("b/two.jpg", None),
        row("b/lost.jpg", None),
    ]);
    let sources = ["a/one.jpg", "a/one.png", "b/two.jpg", "b/lost.jpg"].map(there);
    let opts = ExportOptions {
        template: "{year}/{name}".into(),
        ..ExportOptions::default()
    };
    let out = dir.path().join("out");
    let dests = destinations(&sources, &NameFields::of(&rows), &out, &opts);
    let fetched = Mutex::new(Vec::new());
    let lost = Error::Io("the link broke off".into());
    let results = export_each(
        &dests,
        |i| {
            fetched.lock().unwrap().push(i);
            match i {
                3 => Err(lost.clone()),
                _ => Ok(copy.clone()),
            }
        },
        |_, source, dest| export(source, &Params::default(), dest, &opts),
        &AtomicBool::new(false),
        |_| {},
    );
    let one = out.join("2024/one.jpg");
    assert_eq!(results[0], Ok(one.clone()));
    assert_eq!(results[1], Err(Error::Exists(one.display().to_string())));
    assert_eq!(results[2], Ok(out.join("2020/two.jpg")));
    assert_eq!(results[3], Err(lost));
    assert_eq!(fetched.into_inner().unwrap(), [0, 2, 3]);
}

/// A batch that would write a photo over itself plans an error for it and writes nothing
/// there, even where writing over files is allowed.
#[test]
fn a_batch_never_writes_a_photo_over_itself() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("lower.jpg");
    std::fs::copy(photo(dir.path()), &source).unwrap();
    let opts = ExportOptions {
        overwrite: true,
        ..ExportOptions::default()
    };
    let before = Etag::of(&source).unwrap();
    let refused = Err(Error::Itself(source.display().to_string()));
    let sources = [source.clone()];
    let read = NameFields::default();
    assert_eq!(destinations(&sources, &read, dir.path(), &opts)[0], refused);
    let go = AtomicBool::new(false);
    let results = export_batch(
        &sources,
        |_| Params::default(),
        dir.path(),
        &opts,
        &go,
        |_| {},
    );
    assert_eq!(results, [refused]);
    assert_eq!(Etag::of(&source).unwrap(), before);
}

/// A batch cancelled before it starts saves nothing and says so of each file.
#[test]
fn a_cancelled_batch_starts_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let sources = [photo(dir.path())];
    let out = dir.path().join("out");
    let stop = AtomicBool::new(true);
    let opts = ExportOptions::default();
    let results = export_batch(&sources, |_| Params::default(), &out, &opts, &stop, |_| {});
    assert_eq!(results, [Err(Error::Cancelled)]);
    assert!(!out.exists());
}

/// The files a batch saves at once never reserve more than its room, but for one larger than all
/// of it, which runs alone, and none is left out.
#[test]
fn a_batch_starts_a_file_once_the_room_left_holds_its_peak() {
    let peaks = [3, 3, 8, 1, 20, 2, 5, 5, 4, 9, 1, 1];
    let turns = Turns::new(10);
    let started = Mutex::new((Vec::new(), 0, 0));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(turn) =
                    turns.next(peaks.len(), &AtomicBool::new(false), |i| peaks[i])
                {
                    let mut now = started.lock().unwrap();
                    now.0.push(turn.file);
                    now.1 += 1;
                    now.2 += turn.peak;
                    assert!(now.2 <= 10 || now.1 == 1, "{} files hold {}", now.1, now.2);
                    drop(now);
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    let mut now = started.lock().unwrap();
                    now.1 -= 1;
                    now.2 -= turn.peak;
                }
            });
        }
    });
    let mut files = started.into_inner().unwrap().0;
    files.sort();
    assert_eq!(files, Vec::from_iter(0..peaks.len()));
}

/// A batch cancelled while a file waits for its room lets go of it once the ones before it end.
#[test]
fn a_file_waiting_for_its_room_is_dropped_by_a_cancel() {
    let (turns, cancel) = (Turns::new(10), AtomicBool::new(false));
    let first = turns.next(2, &cancel, |_| 8).unwrap();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| turns.next(2, &cancel, |_| 8).is_none());
        std::thread::sleep(std::time::Duration::from_millis(20));
        cancel.store(true, Ordering::Relaxed);
        drop(first);
        assert!(waiting.join().unwrap());
    });
}

#[test]
fn a_cgroup_leaves_what_its_limit_and_its_file_cache_give() {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write("memory.max", "max\n");
    write("memory.current", "700\n");
    write(
        "memory.stat",
        "anon 400\nfile 300\ninactive_file 150\nactive_file 50\n",
    );
    assert_eq!(left_in_cgroup(dir.path()), None);
    write("memory.max", "1000\n");
    assert_eq!(left_in_cgroup(dir.path()), Some(500));
}

#[test]
fn a_save_the_memory_does_not_hold_is_refused() {
    assert_eq!(fits(1_300_000_000, 33_000_000), Ok(()));
    let refused = fits(900_000_000, 33_000_000).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "a photo of 33 megapixels takes 1.2 GB of memory to save, and 0.9 GB are free"
    );
}

/// A save is taken where its file or only its sidecar is there, as `export` refuses both.
#[test]
fn a_save_is_taken_by_its_file_or_its_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a.jpg");
    assert!(!taken(&dest));
    std::fs::write(sidecar::path_for(&dest), XMP).unwrap();
    assert!(taken(&dest));
    std::fs::remove_file(sidecar::path_for(&dest)).unwrap();
    std::fs::write(&dest, b"x").unwrap();
    assert!(taken(&dest));
}

/// The carried EXIF says what the save holds, its size and sRGB, and its IFD1 thumbnail, which
/// shows the photo uncropped and unedited, is gone with its bytes.
#[test]
fn the_carried_exif_says_what_the_save_holds() {
    use ::exif::{Field, In, Tag, Value};
    let dir = tempfile::tempdir().unwrap();
    let field = |tag, value| Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    };
    let fields = [
        field(Tag::Make, Value::Ascii(vec![b"Canon".to_vec()])),
        field(Tag::ImageWidth, Value::Short(vec![60])),
        field(Tag::PixelXDimension, Value::Short(vec![60])),
        field(Tag::PixelYDimension, Value::Short(vec![40])),
        field(Tag::ColorSpace, Value::Short(vec![0xFFFF])),
        Field {
            ifd_num: In::THUMBNAIL,
            ..field(Tag::Compression, Value::Short(vec![6]))
        },
    ];
    let thumbnail = b"\xFF\xD8an uncropped thumbnail\xFF\xD9";
    let mut writer = ::exif::experimental::Writer::new();
    fields.iter().for_each(|f| writer.push_field(f));
    writer.set_jpeg(thumbnail, In::THUMBNAIL);
    let mut exif = Cursor::new(Vec::new());
    writer.write(&mut exif, false).unwrap();
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    encoder.add_exif_metadata(&exif.into_inner()).unwrap();
    (encoder.encode(&[128; 60 * 40 * 3], 60, 40, jpeg_encoder::ColorType::Rgb)).unwrap();
    let source = dir.path().join("thumbed.jpg");
    std::fs::write(&source, jpeg).unwrap();

    let opts = ExportOptions {
        size: Some(Size::LongEdge { pixels: 30 }),
        ..ExportOptions::default()
    };
    let dest = dir.path().join("out.jpg");
    export(&source, &Params::default(), &dest, &opts).unwrap();
    let raw = decode::read(&dest).unwrap().exif.unwrap();
    let exif = ::exif::Reader::new().read_raw(raw).unwrap();
    let uint = |tag| exif.get_field(tag, In::PRIMARY)?.value.get_uint(0);
    let size = [Tag::ImageWidth, Tag::PixelXDimension, Tag::PixelYDimension].map(uint);
    assert_eq!(size, [Some(30), Some(30), Some(20)]);
    assert_eq!(uint(Tag::ColorSpace), Some(1));
    let wide = crate::exif::fitted(decode::read(&source).unwrap().exif.unwrap(), 30, 20, 0xFFFF);
    let wide = ::exif::Reader::new().read_raw(wide.unwrap()).unwrap();
    let space = wide.get_field(Tag::ColorSpace, In::PRIMARY).unwrap();
    assert_eq!(space.value.get_uint(0), Some(0xFFFF));
    assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
    assert!(exif.fields().all(|f| f.ifd_num == In::PRIMARY));
    let bytes = std::fs::read(&dest).unwrap();
    assert!(!bytes.windows(9).any(|w| w == b"uncropped"));
}

/// The source's own XMP and IPTC go along into each format that holds them, without what no
/// longer holds of the photo or the edits of darktable and Camera Raw, and keep what the
/// metadata says.
#[test]
fn the_embedded_xmp_and_iptc_go_along_as_the_metadata_says() {
    let dir = tempfile::tempdir().unwrap();
    let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" xmlns:tiff="http://ns.adobe.com/tiff/1.0/" xmlns:darktable="http://darktable.sf.net/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" xmlns:Container="http://ns.google.com/photos/1.0/container/" photoshop:City="Grindelwald" tiff:Orientation="6" darktable:history_end="1" crs:Exposure2012="+0.35" GCamera:MotionPhoto="1" GCamera:MicroVideoOffset="9"><Container:Directory><rdf:Seq/></Container:Directory><dc:subject><rdf:Bag><rdf:li>Alps</rdf:li></rdf:Bag></dc:subject><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">Jane Doe</rdf:li></rdf:Alt></dc:rights></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    // As a camera or Photoshop embeds it, wrapped and padded for an edit in place.
    let padding = " ".repeat(200);
    let xmp = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>{packet}{padding}<?xpacket end=\"w\"?>"
    );
    let dataset = |record: u8, number: u8, text: &[u8]| {
        let len = (text.len() as u16).to_be_bytes();
        [&[0x1C, record, number, len[0], len[1]], text].concat()
    };
    let iim = [
        dataset(1, 90, b"\x1b%G"),
        dataset(2, 0, &[0, 4]),
        dataset(2, 25, b"Alps"),
        dataset(2, 90, b"Grindelwald"),
        dataset(2, 116, b"Jane Doe"),
    ]
    .concat();
    let len = (iim.len() as u32).to_be_bytes();
    let irb = [&b"Photoshop 3.0\08BIM\x04\x04\0\0"[..], &len, &iim].concat();
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    let packet = [&b"http://ns.adobe.com/xap/1.0/\0"[..], xmp.as_bytes()].concat();
    encoder.add_app_segment(1, packet).unwrap();
    encoder.add_app_segment(13, irb).unwrap();
    // Large enough for `image` to read the TIFF's XMP back, as its limit on a tag grows with
    // the image.
    let rgb = vec![128; 256 * 256 * 3];
    (encoder.encode(&rgb, 256, 256, jpeg_encoder::ColorType::Rgb)).unwrap();
    let source = dir.path().join("tagged.jpg");
    std::fs::write(&source, jpeg).unwrap();

    let carried = |name: &str, metadata| {
        let dest = dir.path().join(name);
        let format = match name.rsplit('.').next() {
            Some("png") => Format::Png,
            Some("tif") => Format::Tiff,
            _ => Format::Jpeg { quality: 90 },
        };
        let opts = ExportOptions {
            format,
            metadata,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();
        let read = decode::read(&dest).unwrap();
        let text =
            |b: Option<Vec<u8>>| String::from_utf8_lossy(&b.unwrap_or_default()).into_owned();
        (
            text(read.xmp),
            text(read.iptc),
            std::fs::read(&dest).unwrap(),
        )
    };
    let (xmp, iptc, _) = carried("all.jpg", Metadata::All);
    assert!(xmp.contains("Alps") && xmp.contains("Grindelwald"), "{xmp}");
    assert!(
        !xmp.contains("Orientation") && !xmp.contains("history") && !xmp.contains("crs:"),
        "{xmp}"
    );
    // The save holds the still of a motion photo alone.
    assert!(
        !xmp.contains("GCamera:M") && !xmp.contains("Container:D"),
        "{xmp}"
    );
    assert!(
        iptc.contains("Alps") && iptc.contains("Grindelwald"),
        "{iptc:?}"
    );
    let (xmp, iptc, _) = carried("nogps.jpg", Metadata::NoGps);
    assert!(
        xmp.contains("Alps") && !xmp.contains("Grindelwald"),
        "{xmp}"
    );
    assert!(
        iptc.contains("Alps") && !iptc.contains("Grindelwald"),
        "{iptc:?}"
    );
    let (xmp, iptc, _) = carried("rights.jpg", Metadata::CopyrightOnly);
    assert!(xmp.contains("Jane Doe") && !xmp.contains("Alps"), "{xmp}");
    assert!(
        iptc.contains("Jane Doe") && !iptc.contains("Alps"),
        "{iptc:?}"
    );
    let (xmp, _, _) = carried("all.png", Metadata::All);
    assert!(
        xmp.contains("Alps") && !xmp.contains("Orientation"),
        "{xmp}"
    );
    let (xmp, _, bytes) = carried("all.tif", Metadata::All);
    assert!(
        xmp.contains("Alps") && !xmp.contains("Orientation"),
        "{xmp}"
    );
    let city = dataset(2, 90, b"Grindelwald");
    assert!(
        bytes.windows(city.len()).any(|w| w == city),
        "the TIFF's IPTC"
    );
    // A TIFF's own IPTC goes along too, as the one just saved holds it.
    let again = dir.path().join("again.jpg");
    let tiff = dir.path().join("all.tif");
    export(&tiff, &Params::default(), &again, &ExportOptions::default()).unwrap();
    let iptc = decode::read(&again).unwrap().iptc.unwrap_or_default();
    let iptc = String::from_utf8_lossy(&iptc);
    assert!(
        iptc.contains("Alps") && iptc.contains("Grindelwald"),
        "{iptc:?}"
    );
}

/// A JPEG holds no alpha, so a transparent black source comes out white, as on a white page.
#[test]
fn a_jpeg_of_a_transparent_source_lies_over_white() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("clear.png");
    image::RgbaImage::new(16, 16).save(&source).unwrap();
    let dest = dir.path().join("clear.jpg");
    export(
        &source,
        &Params::default(),
        &dest,
        &ExportOptions::default(),
    )
    .unwrap();
    let out = image::open(&dest).unwrap().into_rgb8();
    assert!(
        out.pixels().all(|p| p.0.iter().all(|&c| c >= 250)),
        "{:?}",
        out.get_pixel(0, 0)
    );
}

/// A size a preset misspells, or names without its pixels, is refused as a misspelt format
/// is, and only a preset naming none keeps what its crop leaves.
#[test]
fn a_preset_refuses_a_size_it_cannot_read() {
    let preset = |size: &str| {
        toml::from_str::<ExportPreset>(&format!("name = \"Web\"\nformat = \"png\"\n{size}"))
    };
    assert_eq!(preset("").unwrap().size, None);
    assert_eq!(
        preset("size = \"long_edge\"\npixels = 2048").unwrap().size,
        Some(Size::LongEdge { pixels: 2048 })
    );
    for wrong in [
        "size = \"long_egde\"\npixels = 2048",
        "size = \"long_edge\"\npixel = 2048",
        "sise = \"long_edge\"\npixels = 2048",
    ] {
        assert!(preset(wrong).is_err(), "{wrong}");
    }
}

/// The fixture is 400 × 600 upright, and a save is never grown.
#[test]
fn a_size_shrinks_by_its_edge_and_never_grows() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    for (size, expected) in [
        (Size::LongEdge { pixels: 300 }, (200, 300)),
        (Size::ShortEdge { pixels: 100 }, (100, 150)),
        (
            Size::Fit {
                width: 100,
                height: 100,
            },
            (67, 100),
        ),
        (Size::LongEdge { pixels: 1000 }, (400, 600)),
    ] {
        let dest = dir.path().join("sized.jpg");
        let opts = ExportOptions {
            size: Some(size),
            overwrite: true,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();
        assert_eq!(icc_and_size(&dest).1, expected, "{size:?}");
    }
}

/// White text in the bottom-right corner of a grey photo brightens that corner alone, inside
/// its margin.
#[test]
fn a_watermark_shows_in_its_corner_inside_its_margin() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("grey.png");
    let (w, h) = (400u32, 300u32);
    image::RgbImage::from_pixel(w, h, image::Rgb([100, 100, 100]))
        .save(&source)
        .unwrap();
    let dest = dir.path().join("marked.png");
    let opts = ExportOptions {
        format: Format::Png,
        watermark: Some(Watermark {
            text: "violetear".into(),
            size: 0.1,
            opacity: 1.0,
            corner: Corner::BottomRight,
            margin: 0.05,
            ..Watermark::default()
        }),
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &opts).unwrap();
    let out = image::open(&dest).unwrap().into_rgb8();
    let margin = 15;
    let lit: Vec<(u32, u32)> = (out.enumerate_pixels())
        .filter(|(_, _, p)| p[0] > 110)
        .map(|(x, y, _)| (x, y))
        .collect();
    assert!(
        lit.iter().any(|p| out.get_pixel(p.0, p.1)[0] > 250),
        "white text"
    );
    assert!(
        lit.iter()
            .all(|&(x, y)| x > w / 2 && y > h * 3 / 4 && x < w - margin && y < h - margin),
        "{:?}",
        lit.iter().find(|&&(x, y)| x <= w / 2 || y <= h * 3 / 4)
    );
}

/// The place goes from the EXIF's bytes and from the sidecar, and copyright alone keeps
/// nothing of a photo and sidecar that name no copyright.
#[test]
fn a_watermark_takes_its_colour_over_a_shadow_and_leaves_out_what_its_font_lacks() {
    let marked = |text: &str, color: [u8; 3], under: f32| {
        let (width, height) = (400, 300);
        let mut pixels = Rgba32F {
            width,
            height,
            data: [under, under, under, 1.0].repeat((width * height) as usize),
        };
        let mark = Watermark {
            text: text.into(),
            size: 0.1,
            opacity: 1.0,
            color,
            ..Watermark::default()
        };
        watermark(&mut pixels, &mark);
        pixels.data
    };
    let red = marked("violetear", [255, 0, 0], 0.2);
    assert!(red.chunks(4).any(|p| p[0] > 0.5 && p[1] < 0.1), "red text");
    // White on white reads by its dark shadow, and black on black by its light one.
    let white = marked("violetear", [255; 3], 1.0);
    assert!(white.chunks(4).any(|p| p[1] < 0.6), "a dark shadow");
    let black = marked("violetear", [0; 3], 0.0);
    assert!(black.chunks(4).any(|p| p[1] > 0.4), "a light shadow");
    // No box stands in for a glyph DejaVu has none of.
    assert!(marked("vio山letear", [255; 3], 0.2) == marked("violetear", [255; 3], 0.2));
}

#[test]
fn stripping_takes_the_place_from_the_exif_and_the_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/darktable-gps.xmp");
    std::fs::copy(fixture, sidecar::path_for(&source)).unwrap();
    let dest = dir.path().join("out.jpg");
    let opts = ExportOptions {
        metadata: Metadata::NoGps,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &dest, &opts).unwrap();

    let exif = crate::exif::read(&dest).unwrap();
    assert_eq!((exif.gps, exif.make.as_str()), (None, "Canon"));
    let raw = |path: &Path| decode::read(path).unwrap().exif.unwrap();
    let (before, after) = (raw(&source), raw(&dest));
    let parsed = ::exif::Reader::new().read_raw(before.clone()).unwrap();
    let field = parsed.get_field(::exif::Tag::GPSLatitude, ::exif::In::PRIMARY);
    let Some(::exif::Value::Rational(lat)) = field.map(|f| &f.value) else {
        panic!("the fixture has a latitude");
    };
    let big = before.starts_with(b"MM");
    let bytes: Vec<u8> = (lat.iter().flat_map(|r| [r.num, r.denom]))
        .flat_map(|v| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        })
        .collect();
    let holds = |exif: &[u8]| exif.windows(bytes.len()).any(|w| w == bytes);
    assert!(holds(&before) && !holds(&after));
    let xmp = std::fs::read_to_string(sidecar::path_for(&dest)).unwrap();
    assert!(
        !xmp.contains("GPS") && xmp.contains(r#"xmp:Rating="1""#),
        "{xmp}"
    );
    let meta = sidecar::read(&dest).unwrap();
    assert_eq!((meta.gps, meta.rating), (None, Some(1)));

    let bare = dir.path().join("bare.jpg");
    let opts = ExportOptions {
        metadata: Metadata::CopyrightOnly,
        ..ExportOptions::default()
    };
    export(&source, &Params::default(), &bare, &opts).unwrap();
    assert_eq!(crate::exif::read(&bare).unwrap().make, "");
    assert!(!sidecar::path_for(&bare).exists());
}

/// Leaving the place out takes a JPEG's or a PNG's maker note too, a place it may keep among
/// what violetear does not read, while all the metadata keeps it.
#[test]
fn leaving_the_place_out_takes_the_maker_note_too() {
    use ::exif::{Field, In, Tag, Value};
    let dir = tempfile::tempdir().unwrap();
    let field = |tag, value| Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    };
    let note = b"Panasonic\0\0\0Grindelwald".to_vec();
    let fields = [
        field(Tag::Make, Value::Ascii(vec![b"Panasonic".to_vec()])),
        field(Tag::MakerNote, Value::Undefined(note, 0)),
    ];
    let mut writer = ::exif::experimental::Writer::new();
    fields.iter().for_each(|f| writer.push_field(f));
    let mut exif = Cursor::new(Vec::new());
    writer.write(&mut exif, false).unwrap();
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    encoder.add_exif_metadata(&exif.into_inner()).unwrap();
    (encoder.encode(&[128; 60 * 40 * 3], 60, 40, jpeg_encoder::ColorType::Rgb)).unwrap();
    let source = dir.path().join("noted.jpg");
    std::fs::write(&source, jpeg).unwrap();

    for format in [Format::Jpeg { quality: 90 }, Format::Png] {
        for metadata in [Metadata::All, Metadata::NoGps] {
            let ext = format.extensions()[0];
            let dest = dir.path().join(format!("{metadata:?}.{ext}"));
            let opts = ExportOptions {
                format,
                metadata,
                ..ExportOptions::default()
            };
            export(&source, &Params::default(), &dest, &opts).unwrap();
            let raw = decode::read(&dest).unwrap().exif.unwrap();
            let exif = ::exif::Reader::new().read_raw(raw).unwrap();
            assert!(exif.get_field(Tag::Make, In::PRIMARY).is_some());
            let noted = exif.get_field(Tag::MakerNote, In::PRIMARY).is_some();
            let bytes = std::fs::read(&dest).unwrap();
            let named = bytes.windows(11).any(|w| w == b"Grindelwald");
            let all = metadata == Metadata::All;
            assert_eq!((noted, named), (all, all), "{metadata:?} .{ext}");
        }
    }
}

#[test]
fn a_batch_template_makes_folders_and_counts_in_capture_order() {
    let dir = tempfile::tempdir().unwrap();
    let first = photo(dir.path());
    let second = dir.path().join("scan.png");
    image::RgbImage::new(8, 8).save(&second).unwrap();
    let out = dir.path().join("out");
    let opts = ExportOptions {
        template: "{year}/trip_{seq:2}".into(),
        ..ExportOptions::default()
    };
    let go = AtomicBool::new(false);
    let sources = [second, first];
    let results = export_batch(&sources, |_| Params::default(), &out, &opts, &go, |_| {});
    // The scan's capture time is its mtime, today, after the photo's 2025.
    let year = chrono::Local::now().format("%Y").to_string();
    assert_eq!(results[1], Ok(out.join("2025/trip_01.jpg")));
    assert_eq!(results[0], Ok(out.join(year).join("trip_02.jpg")));
}

/// A template tried after another names the photos by what the first one read of them.
#[test]
fn a_batch_reads_its_photos_once_for_every_template() {
    let dir = tempfile::tempdir().unwrap();
    let source = photo(dir.path());
    let read = NameFields::default();
    let named = |template: &str| {
        let opts = ExportOptions {
            template: template.into(),
            ..ExportOptions::default()
        };
        destinations(
            std::slice::from_ref(&source),
            &read,
            Path::new("/out"),
            &opts,
        )
        .remove(0)
    };
    assert_eq!(named("{year}"), Ok("/out/2025.jpg".into()));
    // Its EXIF gone, a second read would name it by its mtime and no camera.
    std::fs::write(&source, b"no longer a photo").unwrap();
    assert_eq!(
        named("{year}-{camera}"),
        Ok("/out/2025-Canon EOS R6.jpg".into())
    );
}

/// A picture with colours past sRGB in `profile`'s space, as a JPEG of quality 90 tagged with it.
fn wide_jpeg(path: &Path, profile: &moxcms::ColorProfile) -> Vec<u8> {
    let icc = profile.encode().unwrap();
    let rgb: Vec<u8> = (0..96 * 64)
        .flat_map(|i| [(i % 96) as u8 * 2, 255 - (i / 96) as u8 * 3, 10])
        .collect();
    std::fs::write(path, as_jpeg(&rgb, (96, 64), &icc)).unwrap();
    icc
}

/// `rgb` as a save encodes a JPEG of quality 90, tagged with `icc`.
fn as_jpeg(rgb: &[u8], (w, h): (u16, u16), icc: &[u8]) -> Vec<u8> {
    let mut jpeg = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut jpeg, 90);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
    encoder.add_icc_profile(icc).unwrap();
    (encoder.encode(rgb, w, h, jpeg_encoder::ColorType::Rgb)).unwrap();
    jpeg
}

/// A save of a photo in a space of its own keeps it, tagged with the very profile, so an unedited
/// one loses what a second JPEG loses and no colour, while an export preset's is in sRGB.
#[test]
fn a_save_keeps_the_space_of_its_original() {
    let dir = tempfile::tempdir().unwrap();
    let [source, dest] = ["wide.jpg", "out.jpg"].map(|name| dir.path().join(name));
    let pixels = |path: &Path| image::open(path).unwrap().into_rgb8().into_raw();
    for profile in [
        moxcms::ColorProfile::new_display_p3(),
        moxcms::ColorProfile::new_adobe_rgb(),
    ] {
        let icc = wide_jpeg(&source, &profile);
        let mut opts = ExportOptions {
            overwrite: true,
            ..ExportOptions::default()
        };
        export(&source, &Params::default(), &dest, &opts).unwrap();
        assert_eq!(icc_and_size(&dest).0, Some(icc.clone()));
        let again = dir.path().join("again.jpg");
        std::fs::write(&again, as_jpeg(&pixels(&source), (96, 64), &icc)).unwrap();
        assert!(
            pixels(&dest) == pixels(&again),
            "a second JPEG's loss alone"
        );

        opts.srgb = true;
        export(&source, &Params::default(), &dest, &opts).unwrap();
        assert_eq!(icc_and_size(&dest).0, Some(color::srgb_profile()));
    }
}

/// What is read and not written is saved as another format and keeps all a JPEG would.
#[test]
fn a_heif_an_avif_and_a_jpeg_xl_save_with_all_they_carry() {
    let dir = tempfile::tempdir().unwrap();
    let exif = crate::testing::camera("Canon", "2026:12:27 10:00:00");
    let samples = [200u16, 40, 40, 255].repeat(64 * 32);
    let image = heifer::Image::new(64, 32, 8, false, samples.clone());
    let said = (heifer::Metadata::new().with_exif(exif.clone())).with_xmp(XMP.into());
    let coded = |codec| {
        let options = (heifer::EncodeOptions::new().with_codec(codec)).with_nclx(12, 13, 6);
        heifer::encode_with_metadata(&image, &said, &options).unwrap()
    };
    let rgb: Vec<u8> = (samples.chunks(4).flatten().enumerate())
        .filter_map(|(i, &v)| (i % 4 != 3).then_some(v as u8))
        .collect();
    let config = (jixel::EncodeConfig::default())
        .with_color_encoding(jixel::ColorEncoding::display_p3())
        .with_exif(exif)
        .with_xmp(XMP.into());
    for (name, bytes) in [
        #[cfg(feature = "hevc")]
        ("a.heic", coded(heifer::EncodeCodec::Hevc)),
        ("a.avif", coded(heifer::EncodeCodec::Av1)),
        ("a.jxl", jixel::encode_image(&rgb, 64, 32, &config).unwrap()),
    ] {
        let source = dir.path().join(name);
        std::fs::write(&source, bytes).unwrap();
        std::fs::write(sidecar::path_for(&source), XMP).unwrap();
        assert_eq!(Format::over(&source), None, "{name}");
        let dest = dir.path().join(format!("{name}.jpg"));
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default(),
        )
        .unwrap();

        let (icc, size) = icc_and_size(&dest);
        assert_eq!(size, (64, 32), "{name}");
        assert_eq!(icc, decode::decode(&source).unwrap().icc, "{name}");
        let red = image::open(&dest).unwrap().into_rgb8().get_pixel(9, 9).0[0];
        assert!(red.abs_diff(200) < 4, "{name}: {red}");
        let saved = decode::decode(&dest).unwrap();
        let xmp = String::from_utf8(saved.xmp.unwrap()).unwrap();
        assert!(xmp.contains("Rating=\"4\""), "{name}: {xmp}");
        let exif = crate::exif::read(&dest).unwrap();
        assert_eq!((exif.make.as_str(), exif.orientation), ("Canon", 1));
        assert!(exif.taken.is_some(), "{name}");
        assert!(sidecar::path_for(&dest).exists(), "{name}");
    }
}

/// An edited photo shows the same on an sRGB screen once saved in its own space.
#[test]
fn a_save_in_its_own_space_shows_as_the_edit_did() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("wide.jpg");
    let params = Params {
        exposure: -0.4,
        ..Params::default()
    };
    let opts = ExportOptions {
        format: Format::Png,
        overwrite: true,
        ..ExportOptions::default()
    };
    for profile in [
        moxcms::ColorProfile::new_display_p3(),
        moxcms::ColorProfile::new_adobe_rgb(),
        moxcms::ColorProfile::new_pro_photo_rgb(),
    ] {
        wide_jpeg(&source, &profile);
        let dest = dir.path().join("out.png");
        export(&source, &params, &dest, &opts).unwrap();
        let before = color::to_srgb8(&develop::render(&source, &params).unwrap().pixels);
        let after = color::to_srgb8(&decode::decode(&dest).unwrap().pixels);
        let most = (before.iter().zip(&after))
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(most <= Some(1), "{most:?} levels apart");
    }
}

/// A 24 MP JPEG export on the P-cores of a release build:
/// `nice -n 10 taskset -c 0-7 cargo test --release -p violetear-core -- --ignored --nocapture`.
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

#[test]
fn own_space_says_whether_a_save_without_a_preset_keeps_the_photos_space() {
    let dir = tempfile::tempdir().unwrap();
    let pixels = image::RgbImage::from_pixel(32, 24, image::Rgb([200, 80, 40]));
    let p3 = crate::testing::display_p3();
    let srgb = color::srgb_profile();
    for (name, icc, own) in [
        ("p3.jpg", Some(&p3), true),
        ("srgb.jpg", Some(&srgb), false),
        ("plain.jpg", None, false),
    ] {
        let source = dir.path().join(name);
        let jpeg = crate::testing::jpeg_in(&pixels, icc.map(Vec::as_slice));
        std::fs::write(&source, jpeg).unwrap();
        let dest = dir.path().join(format!("saved-{name}"));
        export(
            &source,
            &Params::default(),
            &dest,
            &ExportOptions::default(),
        )
        .unwrap();
        let kept = icc_and_size(&dest).0 != Some(color::srgb_profile());
        assert_eq!((own_space(&source), kept), (own, own), "{name}");
    }
}
