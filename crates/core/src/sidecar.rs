//! A photo's XMP sidecars: `<name>.<ext>.xmp`, as digiKam and darktable name it, and for a RAW
//! Lightroom's `<stem>.xmp` too, read where the first is missing and kept in step with it.
//!
//! Each field reads from the first property that holds it, in the order digiKam, darktable and
//! Lightroom write them (`docs/DESIGN.md`, Sidecars). A write changes only the fields that differ
//! from what the file reads as, updates every alias of them another tool would read first, and
//! keeps every other byte, through the safe saves of [`crate::fs`] or a [`Store`] of the
//! caller's, as a library over WebDAV writes through its server.

mod xmp;

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use roxmltree::Document;

use crate::fs::Etag;
use crate::photo::{Flag, Gps, Kind, Label, Meta};
use crate::{Error, Result};
use xmp::{Found, Item, Prop, Value, Xmp};

const XMP: &str = "http://ns.adobe.com/xap/1.0/";
const XMP_DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const DIGIKAM: &str = "http://www.digikam.org/ns/1.0/";
const MICROSOFT: &str = "http://ns.microsoft.com/photo/1.0/";

const RATING: Prop = Prop(XMP, "xmp", "Rating");
const MICROSOFT_RATING: Prop = Prop(MICROSOFT, "MicrosoftPhoto", "Rating");
const ACDSEE: &str = "http://ns.acdsee.com/iptc/1.0/";
const ACDSEE_RATING: Prop = Prop(ACDSEE, "acdsee", "rating");
const PICK: Prop = Prop(XMP_DM, "xmpDM", "pick");
const GOOD: Prop = Prop(XMP_DM, "xmpDM", "good");
const PICK_LABEL: Prop = Prop(DIGIKAM, "digiKam", "PickLabel");
const LABEL: Prop = Prop(XMP, "xmp", "Label");
const COLOR_LABEL: Prop = Prop(DIGIKAM, "digiKam", "ColorLabel");
const DARKTABLE: &str = "http://darktable.sf.net/";
const COLORLABELS: Prop = Prop(DARKTABLE, "darktable", "colorlabels");
/// The starts of the names of darktable's edit history in each form its sidecars have had, its
/// masks and its module order among them. `darktable:auto_presets_applied` stays, since darktable
/// reads a sidecar with its `xmp_version` but without that flag as a legacy edit, and one with the
/// flag but no history as a new photo, which gets darktable's defaults.
const DARKTABLE_HISTORY: [&str; 5] = ["history", "mask", "iop_order", "blendop", "multi_"];
const HIERARCHICAL: Prop = Prop(
    "http://ns.adobe.com/lightroom/1.0/",
    "lr",
    "hierarchicalSubject",
);
const TAGS_LIST: Prop = Prop(DIGIKAM, "digiKam", "TagsList");
const LAST_KEYWORD: Prop = Prop(MICROSOFT, "MicrosoftPhoto", "LastKeywordXMP");
const CATALOG_SETS: Prop = Prop(
    "http://ns.iview-multimedia.com/mediapro/1.0/",
    "mediapro",
    "CatalogSets",
);
/// ACDSee's tags, an XML text of its own whose categories lie in each other, as digiKam writes it
/// too.
const CATEGORIES: Prop = Prop(ACDSEE, "acdsee", "categories");
const SUBJECT: Prop = Prop(DC, "dc", "subject");
const TITLE: Prop = Prop(DC, "dc", "title");
const DESCRIPTION: Prop = Prop(DC, "dc", "description");
const RIGHTS: Prop = Prop(DC, "dc", "rights");
const EXIF: &str = "http://ns.adobe.com/exif/1.0/";
const GPS_LATITUDE: Prop = Prop(EXIF, "exif", "GPSLatitude");
const GPS_LONGITUDE: Prop = Prop(EXIF, "exif", "GPSLongitude");
const GPS_ALTITUDE: Prop = Prop(EXIF, "exif", "GPSAltitude");
const GPS_ALTITUDE_REF: Prop = Prop(EXIF, "exif", "GPSAltitudeRef");
const GPS_VERSION: Prop = Prop(EXIF, "exif", "GPSVersionID");
/// The datum a place is in, which a new place writes as `WGS-84`, the datum of GPX and of the map,
/// as digiKam writes it.
const GPS_DATUM: Prop = Prop(EXIF, "exif", "GPSMapDatum");
/// What a GPS fix says of itself beside its place, each the start of an `exif:` property's name:
/// the hemispheres some tools write apart from the coordinates, its time and date, its
/// satellites, status, measure mode and precision, how it was found and what its area is called,
/// its differential correction and how the camera moved. None of it holds of another place or of
/// none, while the direction the camera pointed and its subject's place (`GPSImgDirection`,
/// `GPSDest…`) do.
const GPS_FIX: [&str; 14] = [
    "GPSLatitudeRef",
    "GPSLongitudeRef",
    "GPSTimeStamp",
    "GPSDateStamp",
    "GPSSatellites",
    "GPSStatus",
    "GPSMeasureMode",
    "GPSDOP",
    "GPSHPositioningError",
    "GPSProcessingMethod",
    "GPSAreaInformation",
    "GPSDifferential",
    "GPSSpeed",
    "GPSTrack",
];
const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
/// The extension of the RAW a Lightroom sidecar belongs to, as `CR3`.
const SIDECAR_FOR: Prop = Prop(PHOTOSHOP, "photoshop", "SidecarForExtension");
/// The urgency of the news a photo is from, where digiKam also writes its `ColorLabel`'s number and
/// Photo Mechanic, if asked to, its colour class.
const URGENCY: Prop = Prop(PHOTOSHOP, "photoshop", "Urgency");
const IPTC_CORE: &str = "http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/";
const IPTC_EXT: &str = "http://iptc.org/std/Iptc4xmpExt/2008-02-29/";
const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
/// The notice under the name the EXIF's has in XMP, which digiKam writes beside `dc:rights` and
/// reads where that one is missing.
const TIFF_COPYRIGHT: Prop = Prop(TIFF, "tiff", "Copyright");
/// Camera Raw's settings, the edits Lightroom and Photoshop keep in a sidecar.
const CAMERA_RAW: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
/// What no longer holds of a photo rendered upright in sRGB at another size, each a namespace and
/// the name of a property: its orientation, size and colour space, the name of its colour profile,
/// its thumbnail and the pointer to the rest of a JPEG's packet, which a save leaves behind.
const STALE: [(&str, &str); 9] = [
    (TIFF, "Orientation"),
    (TIFF, "ImageWidth"),
    (TIFF, "ImageLength"),
    (EXIF, "PixelXDimension"),
    (EXIF, "PixelYDimension"),
    (EXIF, "ColorSpace"),
    (PHOTOSHOP, "ICCProfile"),
    (XMP, "Thumbnails"),
    ("http://ns.adobe.com/xmp/note/", "HasExtendedXMP"),
];
/// What promises a clip behind the still of a motion photo ([`crate::motion`]), which a save and a
/// copy without its place hold without it.
const MOTION: [(&str, &str); 3] = [
    ("http://ns.google.com/photos/1.0/camera/", "MotionPhoto"),
    ("http://ns.google.com/photos/1.0/camera/", "MicroVideo"),
    ("http://ns.google.com/photos/1.0/container/", "Directory"),
];
/// A place, its coordinates and its names as Photoshop and the IPTC's schemas write them, each a
/// namespace and the start of the names of its properties, `Location` taking the IPTC Extension's
/// `LocationCreated` and `LocationShown`.
const PLACE: [(&str, &str); 7] = [
    (EXIF, "GPS"),
    (PHOTOSHOP, "City"),
    (PHOTOSHOP, "State"),
    (PHOTOSHOP, "Country"),
    (IPTC_CORE, "Location"),
    (IPTC_CORE, "CountryCode"),
    (IPTC_EXT, "Location"),
];

/// Each label with its `xmp:Label` name, digiKam's `ColorLabel` and darktable's `colorlabels`.
const LABELS: [(Label, &str, i64, i64); 5] = [
    (Label::Red, "Red", 1, 0),
    (Label::Yellow, "Yellow", 3, 1),
    (Label::Green, "Green", 4, 2),
    (Label::Blue, "Blue", 5, 3),
    (Label::Purple, "Purple", 6, 4),
];
/// digiKam's `ColorLabel` for the colours violetear has no label for, orange, gray, black and
/// white.
const OTHER_LABELS: [i64; 4] = [2, 7, 8, 9];
/// `MicrosoftPhoto:Rating` for 0 to 5 stars, as digiKam writes it.
const MICROSOFT_STARS: [&str; 6] = ["0", "1", "25", "50", "75", "99"];
/// darktable's internal tags, which `lr:hierarchicalSubject` holds beside the user's, and which
/// digiKam takes for the user's from there into every list of its own.
const DARKTABLE_TAG: &str = "darktable|";

/// What a new sidecar starts from.
const TEMPLATE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""/>
 </rdf:RDF>
</x:xmpmeta>
"#;

/// The sidecar beside `photo`: `IMG_1.CR3` has `IMG_1.CR3.xmp`.
pub fn path_for(photo: &Path) -> PathBuf {
    let mut name = photo.as_os_str().to_owned();
    name.push(".xmp");
    PathBuf::from(name)
}

/// Where Lightroom's sidecar of `photo` may be, `<stem>.xmp` and then `<stem>.XMP`, as `IMG_1.CR3`
/// has `IMG_1.xmp`. A RAW alone has one, and either may be missing or another RAW's. A RAW whose
/// stem names a photo, as `a.jpg.CR3`, has none, since that would be the photo's own sidecar.
pub fn lightroom_paths(photo: &Path) -> Vec<PathBuf> {
    let stem_is_photo = Kind::of(&photo.with_extension("")).is_some();
    match Kind::of(photo) {
        Some(Kind::Raw) if !stem_is_photo => {
            ["xmp", "XMP"].map(|ext| photo.with_extension(ext)).into()
        }
        _ => Vec::new(),
    }
}

/// What `look` finds of `photo`'s sidecars, its own and the first of Lightroom's names it finds.
pub fn find<T>(photo: &Path, look: impl Fn(&Path) -> Option<T>) -> (Option<T>, Option<T>) {
    let lightroom = lightroom_paths(photo).iter().find_map(|p| look(p));
    (look(&path_for(photo)), lightroom)
}

/// Where a photo's sidecars are read and written: the file system for a library on this machine
/// ([`read`], [`write`]), or a server for a library over WebDAV, whose writes are gated on the
/// server's etags.
pub trait Store {
    /// What a load hands back and a save is gated on, as an etag.
    type Tag;
    /// The bytes of the file at `path` and the tag they were read at, `None` where nothing is.
    fn load(&self, path: &Path) -> Result<Option<(Vec<u8>, Self::Tag)>>;
    /// Write `bytes` to `path`, refused as [`Error::ChangedOnDisk`] where the file changed since
    /// it was loaded at `tag`. `None` is a file that was not there when it was loaded, and one
    /// made since refuses the save too.
    fn save(&self, path: &Path, bytes: &[u8], tag: Option<Self::Tag>) -> Result<()>;
    /// The names in the folder `dir`, `""` being where relative paths start.
    fn names(&self, dir: &Path) -> Result<Arc<[OsString]>>;
}

/// The file system, through the safe saves of [`crate::fs`]. A new sidecar lands only where
/// nothing is by then.
struct Disk;

impl Store for Disk {
    type Tag = Etag;

    fn load(&self, path: &Path) -> Result<Option<(Vec<u8>, Etag)>> {
        match crate::fs::read(path) {
            Ok(read) => Ok(Some(read)),
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn save(&self, path: &Path, bytes: &[u8], tag: Option<Etag>) -> Result<()> {
        let saved = match tag {
            Some(_) => crate::fs::write(path, bytes, tag),
            // A sidecar made since none was loaded is a change on disk, as a WebDAV server says.
            None => crate::fs::write_new(path, bytes).map_err(|e| match e {
                Error::Exists(_) => {
                    Etag::of(path).map_or(e, |current| Error::ChangedOnDisk { current })
                }
                e => e,
            }),
        };
        saved.map(|_| ())
    }

    fn names(&self, dir: &Path) -> Result<Arc<[OsString]>> {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let entries = std::fs::read_dir(dir).map_err(|e| Error::io(dir.display(), e))?;
        Ok(entries.flatten().map(|e| e.file_name()).collect())
    }
}

/// The file system as a walk reads sidecars from it, each folder listed once however many of its
/// RAWs have a `<stem>.xmp` that names no extension.
#[derive(Default)]
pub(crate) struct Listed(Mutex<HashMap<PathBuf, Arc<[OsString]>>>);

impl Store for Listed {
    type Tag = Etag;

    fn load(&self, path: &Path) -> Result<Option<(Vec<u8>, Etag)>> {
        Disk.load(path)
    }

    fn save(&self, path: &Path, bytes: &[u8], tag: Option<Etag>) -> Result<()> {
        Disk.save(path, bytes, tag)
    }

    fn names(&self, dir: &Path) -> Result<Arc<[OsString]>> {
        let mut listed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(names) = listed.get(dir) {
            return Ok(names.clone());
        }
        let names = Disk.names(dir)?;
        listed.insert(dir.to_path_buf(), names.clone());
        Ok(names)
    }
}

/// Lightroom's sidecar of `photo` where it is there and belongs to it.
pub(crate) fn lightroom_for(photo: &Path) -> Result<Option<PathBuf>> {
    Ok(lightroom(photo, &Disk)?.and_then(|(path, found)| found.map(|_| path)))
}

/// [`lightroom_for`] through `store`, as a delete over WebDAV finds the sidecar a RAW takes along.
pub fn lightroom_in<S: Store>(photo: &Path, store: &S) -> Result<Option<PathBuf>> {
    Ok(lightroom(photo, store)?.and_then(|(path, found)| found.map(|_| path)))
}

/// The metadata `photo`'s sidecar holds, Lightroom's where a RAW has none of its own, and the
/// default where it has neither.
pub fn read(photo: &Path) -> Result<Meta> {
    read_from(photo, &Disk)
}

/// [`read`] through `store`.
pub fn read_from<S: Store>(photo: &Path, store: &S) -> Result<Meta> {
    let ours = path_for(photo);
    let (path, bytes) = match store.load(&ours)? {
        Some((bytes, _)) => (ours, bytes),
        None => match lightroom(photo, store)? {
            Some((path, Some((bytes, _)))) => (path, bytes),
            _ => return Ok(Meta::default()),
        },
    };
    let doc = parse(&path, &bytes)?;
    let xmp = Xmp::new(&doc).ok_or_else(|| damaged(&path, "it holds no rdf:RDF"))?;
    Ok(fields(&xmp))
}

/// Write `meta` into `photo`'s sidecar, making one where there is none and `meta` says anything,
/// and for a RAW into Lightroom's sidecar after it.
///
/// A RAW's first sidecar of its own starts as a copy of Lightroom's, so darktable and digiKam see
/// everything Lightroom wrote, and a new Lightroom sidecar names the RAW's extension. Each file is
/// left alone where it already reads as `meta`, and refused as [`Error::ChangedOnDisk`] where
/// another tool wrote it since it was read here. Both edits are made before either file is
/// written, and Lightroom's failing after violetear's own landed leaves that one written and says
/// which file failed.
pub fn write(photo: &Path, meta: &Meta) -> Result<()> {
    write_to(photo, meta, &Disk)
}

/// [`write`] through `store`.
pub fn write_to<S: Store>(photo: &Path, meta: &Meta, store: &S) -> Result<()> {
    write_with(photo, store, |_| meta.clone()).map(|_| ())
}

/// Write what an edit changed, the fields that differ between `before` and `after`, into
/// `photo`'s sidecars over what they read as now, as [`write`] writes, so another tool's change to
/// any other field since `before` was read stays, and one to the same field gives way to this
/// later write. Answers what the sidecars then hold.
pub fn change(photo: &Path, before: &Meta, after: &Meta) -> Result<Meta> {
    change_in(photo, before, after, &Disk)
}

/// [`change`] through `store`.
pub fn change_in<S: Store>(photo: &Path, before: &Meta, after: &Meta, store: &S) -> Result<Meta> {
    write_with(photo, store, |now| merged(now, before, after))
}

/// `now` with the fields that differ between `before` and `after` taken from `after`, the stars and
/// the flag through their setters, since a sidecar keeps the stars and a reject in one property.
pub fn merged(now: &Meta, before: &Meta, after: &Meta) -> Meta {
    let mut meta = now.clone();
    if before.rating != after.rating {
        meta.set_rating(after.rating.unwrap_or(0));
    }
    if before.flag != after.flag {
        meta.set_flag(after.flag);
    }
    if before.label != after.label {
        meta.label = after.label;
    }
    if before.tags != after.tags {
        meta.tags.clone_from(&after.tags);
    }
    if before.title != after.title {
        meta.title.clone_from(&after.title);
    }
    if before.caption != after.caption {
        meta.caption.clone_from(&after.caption);
    }
    if before.copyright != after.copyright {
        meta.copyright.clone_from(&after.copyright);
    }
    if before.gps != after.gps {
        meta.gps = after.gps;
    }
    meta
}

/// [`write_to`] of what `meta` makes of the fields the sidecar reads as, read and written under
/// one etag gate, answering what it wrote.
fn write_with<S: Store>(photo: &Path, store: &S, meta: impl FnOnce(&Meta) -> Meta) -> Result<Meta> {
    let path = path_for(photo);
    let lightroom = lightroom(photo, store)?;
    let (bytes, etag) = match store.load(&path)? {
        Some((bytes, etag)) => (bytes, Some(etag)),
        None => match &lightroom {
            Some((_, Some((bytes, _)))) => (bytes.clone(), None),
            _ => (TEMPLATE.as_bytes().to_vec(), None),
        },
    };
    let doc = parse(&path, &bytes)?;
    let now = Xmp::new(&doc).ok_or_else(|| damaged(&path, "it holds no rdf:RDF"))?;
    let meta = meta(&fields(&now));
    let ours = edit(&path, &bytes, &meta)?;
    let theirs = match lightroom {
        Some((at, found)) => {
            let (bytes, etag) =
                found.map_or_else(|| (new_lightroom(photo), None), |(b, e)| (b, Some(e)));
            edit(&at, &bytes, &meta)?.map(|text| (at, text, etag))
        }
        None => None,
    };
    if let Some(text) = ours {
        store.save(&path, text.as_bytes(), etag)?;
    }
    if let Some((at, text, etag)) = theirs {
        store
            .save(&at, text.as_bytes(), etag)
            .map_err(|e| match e {
                // The one failure that does not name its file.
                Error::ChangedOnDisk { .. } => damaged(&at, e),
                e => e,
            })?;
    }
    Ok(meta)
}

/// Lightroom's sidecar of `photo`: where it is with its bytes and etag, or where a new one goes
/// while neither name is there, and `None` for a photo that is no RAW or a file that is not its.
///
/// A file is the RAW's where its `photoshop:SidecarForExtension` names the RAW's extension in any
/// case, or names none while no other RAW beside it shares the stem, as a CR3 and its DNG do. A
/// file that does not read as XMP is no photo's, so it is neither read nor written over.
fn lightroom<S: Store>(photo: &Path, store: &S) -> Result<Option<(PathBuf, Option<Loaded<S>>)>> {
    let paths = lightroom_paths(photo);
    let ext = photo.extension().unwrap_or_default().to_string_lossy();
    for path in &paths {
        let Some((bytes, etag)) = store.load(path)? else {
            continue;
        };
        let named = parse(path, &bytes).and_then(|doc| {
            let xmp = Xmp::new(&doc).ok_or_else(|| damaged(path, "it holds no rdf:RDF"))?;
            Ok(xmp.find(SIDECAR_FOR).map(first))
        });
        let ours = match named {
            Ok(Some(named)) => named.trim().eq_ignore_ascii_case(&ext),
            Ok(None) => !raw_partner(photo, store)?,
            Err(e) => {
                tracing::warn!("{e}, so it is no photo's sidecar");
                false
            }
        };
        return Ok(ours.then(|| (path.clone(), Some((bytes, etag)))));
    }
    Ok(paths.into_iter().next().map(|path| (path, None)))
}

/// What a new Lightroom sidecar of `photo` starts from, the template naming the RAW's extension in
/// upper case as Lightroom writes it.
fn new_lightroom(photo: &Path) -> Vec<u8> {
    let ext = photo.extension().unwrap_or_default().to_string_lossy();
    holding(SIDECAR_FOR, Value::Text(ext.to_ascii_uppercase())).into_bytes()
}

/// A new sidecar, the template holding `prop` alone as `value`.
fn holding(prop: Prop, value: Value) -> String {
    let template = Document::parse(TEMPLATE).expect("the template parses");
    let mut xmp = Xmp::new(&template).expect("the template holds rdf:RDF");
    xmp.set(prop, Some(value), true);
    xmp.finish().expect("the property is new")
}

/// Whether another RAW beside `photo` shares its stem.
fn raw_partner(photo: &Path, store: &impl Store) -> Result<bool> {
    let names = store.names(photo.parent().unwrap_or(Path::new("")))?;
    Ok(names.iter().map(Path::new).any(|other| {
        other.file_stem() == photo.file_stem()
            && other.file_name() != photo.file_name()
            && Kind::of(other) == Some(Kind::Raw)
    }))
}

/// A file's bytes and the tag they were read at.
type Loaded<S> = (Vec<u8>, <S as Store>::Tag);

/// The sidecar `bytes` at `path` with `meta` written into it, or `None` where they already read
/// as `meta`.
fn edit(path: &Path, bytes: &[u8], meta: &Meta) -> Result<Option<String>> {
    let doc = parse(path, bytes)?;
    let mut xmp = Xmp::new(&doc).ok_or_else(|| damaged(path, "it holds no rdf:RDF"))?;
    let (old, new) = (normalized(&fields(&xmp)), normalized(meta));
    if old == new {
        return Ok(None);
    }
    if !xmp.has_description() {
        let described = xmp::described(&doc).ok_or_else(|| damaged(path, "it holds no rdf:RDF"))?;
        return edit(path, described.as_bytes(), meta);
    }
    let text = |s: &str| Some(Value::Text(s.to_string()));
    let stars = usize::from(new.rating.unwrap_or(0));
    let reject = new.flag == Flag::Reject;
    // A pick leaves the stars alone, while a reject replaces them and lifting it restores them.
    if old.rating != new.rating || (old.flag == Flag::Reject) != reject {
        let rating = if reject { "-1" } else { &stars.to_string() };
        xmp.set(RATING, text(rating), true);
    }
    if old.rating != new.rating && !reject {
        xmp.set(MICROSOFT_RATING, text(MICROSOFT_STARS[stars]), false);
        xmp.set(ACDSEE_RATING, text(&stars.to_string()), false);
    }
    if old.flag != new.flag {
        let [pick, label, good] = match new.flag {
            Flag::Pick => [Some("1"), Some("3"), Some("True")],
            Flag::Reject => [Some("-1"), Some("1"), Some("False")],
            Flag::None => [None; 3],
        };
        xmp.set(PICK, pick.and_then(text), true);
        xmp.set(PICK_LABEL, label.and_then(text), false);
        xmp.set(GOOD, good.and_then(text), false);
    }
    if old.label != new.label {
        let named = new
            .label
            .and_then(|l| LABELS.iter().find(|(label, ..)| *label == l));
        xmp.set(LABEL, named.and_then(|l| text(l.1)), true);
        let digikam = named.map(|l| Value::Text(l.2.to_string()));
        // digiKam's own where both say one number, and else an editor's or another tool's.
        let urgency = xmp.find(URGENCY).map(first);
        if urgency.is_some() && urgency == xmp.find(COLOR_LABEL).map(first) {
            xmp.set(URGENCY, digikam.clone(), false);
        }
        xmp.set(COLOR_LABEL, digikam, false);
        let darktable = named.map(|l| Value::Array("Seq", vec![(None, l.3.to_string())]));
        xmp.set(COLORLABELS, darktable, false);
    }
    if old.tags != new.tags {
        let tags = unique(meta.tags.iter().map(String::as_str));
        let bars: Vec<String> = tags.iter().map(|t| t.replace('/', "|")).collect();
        let leaves = unique(tags.iter().filter_map(|t| t.rsplit('/').next()));
        let darktables = values(xmp.find(HIERARCHICAL)).filter(|t| t.starts_with(DARKTABLE_TAG));
        xmp.set(
            HIERARCHICAL,
            array("Bag", bars.clone().into_iter().chain(darktables)),
            true,
        );
        xmp.set(SUBJECT, array("Bag", leaves), true);
        xmp.set(TAGS_LIST, array("Seq", tags.clone()), false);
        xmp.set(LAST_KEYWORD, array("Bag", tags), false);
        xmp.set(CATALOG_SETS, array("Bag", bars), false);
        // What else ACDSee's say stays, as nothing else of violetear reads them.
        if let Some(mut categories) = xmp.find(CATEGORIES).and_then(|f| categories(&first(f))) {
            categories.retain(|tag| new.tags.contains(tag) || !old.tags.contains(tag));
            categories.extend(new.tags.iter().cloned());
            let categories = (!categories.is_empty()).then(|| {
                Value::Text(format!(
                    "<Categories>{}</Categories>",
                    category(&categories)
                ))
            });
            xmp.set(CATEGORIES, categories, false);
        }
    }
    if old.title != new.title {
        xmp.set(TITLE, alt(xmp.find(TITLE), &new.title), true);
    }
    if old.caption != new.caption {
        xmp.set(DESCRIPTION, alt(xmp.find(DESCRIPTION), &new.caption), true);
    }
    if old.copyright != new.copyright {
        let rights = alt(notice(&xmp), &new.copyright);
        xmp.set(TIFF_COPYRIGHT, rights.clone(), false);
        xmp.set(RIGHTS, rights, true);
    }
    if old.gps != new.gps {
        let gps = new.gps;
        let place = |g: Option<String>| g.map(Value::Text);
        let lat = gps.map(|g| coordinate_text(g.lat, 'N', 'S'));
        xmp.set(GPS_LATITUDE, place(lat), true);
        let lon = gps.map(|g| coordinate_text(g.lon, 'E', 'W'));
        xmp.set(GPS_LONGITUDE, place(lon), true);
        // darktable reads an altitude only beside its reference, and digiKam only as a fraction.
        let ele = gps.and_then(|g| g.ele);
        let decimetres = ele.map(|e| format!("{}/10", (e.abs() * 10.0).round() as i64));
        xmp.set(GPS_ALTITUDE, place(decimetres), true);
        let below = ele.map(|e| if e < 0.0 { "1" } else { "0" });
        xmp.set(GPS_ALTITUDE_REF, below.and_then(text), true);
        // Another tool's version stays, and goes only with the place, as darktable removes it.
        if gps.is_none() || xmp.find(GPS_VERSION).is_none() {
            xmp.set(GPS_VERSION, gps.and_then(|_| text("2.2.0.0")), true);
        }
        for name in GPS_FIX {
            xmp.remove_all(EXIF, name);
        }
        xmp.set(GPS_DATUM, gps.and_then(|_| text("WGS-84")), true);
    }
    let Some(out) = xmp.finish() else {
        return Ok(None);
    };
    let doc = parse(path, out.as_bytes())?;
    if Xmp::new(&doc).map(|x| normalized(&fields(&x))) != Some(new) {
        return Err(damaged(path, "the edit does not read back as written"));
    }
    Ok(Some(out))
}

/// violetear's fields as `xmp` holds them, each from the first property that sets it.
fn fields(xmp: &Xmp) -> Meta {
    let text = |p| xmp.find(p).map(first);
    let int = |p| -> Option<i64> {
        let n = text(p)?.trim().parse::<f64>().ok()?;
        n.is_finite().then(|| n.round() as i64)
    };
    let rating = int(RATING);
    let flag = if rating.is_some_and(|r| r < 0) {
        Flag::Reject
    } else if let Some(pick) = int(PICK) {
        match pick {
            1 => Flag::Pick,
            -1 => Flag::Reject,
            _ => Flag::None,
        }
    } else if let Some(label) = int(PICK_LABEL) {
        match label {
            1 => Flag::Reject,
            3 => Flag::Pick,
            _ => Flag::None,
        }
    } else {
        match text(GOOD).map(|g| g.trim().to_ascii_lowercase()).as_deref() {
            Some("true") => Flag::Pick,
            Some("false") => Flag::Reject,
            _ => Flag::None,
        }
    };
    // A label violetear has no name for, digiKam's `Orange` or a localised Lightroom one, reads as
    // none, and never as the one an alias still holds from before it.
    let digikam = int(COLOR_LABEL);
    let label = match text(LABEL) {
        _ if digikam.is_some_and(|n| OTHER_LABELS.contains(&n)) => None,
        Some(name) => label_named(&name),
        None => (digikam.and_then(|n| LABELS.iter().find(|l| l.2 == n)))
            .or_else(|| int(COLORLABELS).and_then(|n| LABELS.iter().find(|l| l.3 == n))),
    }
    .map(|l| l.0);
    let tags = if let Some(found) = xmp.find(HIERARCHICAL) {
        values(Some(found))
            .filter(|t| !t.starts_with(DARKTABLE_TAG))
            .map(|t| t.replace('|', "/"))
            .collect()
    } else {
        values(xmp.find(TAGS_LIST).or_else(|| xmp.find(SUBJECT)))
            .filter(|t| !t.replace('/', "|").starts_with(DARKTABLE_TAG))
            .collect()
    };
    let alt_text = |p| xmp.find(p).map(alt_default).unwrap_or_default();
    let lat = text(GPS_LATITUDE).and_then(|t| coordinate(&t, 'N', 'S'));
    let lon = text(GPS_LONGITUDE).and_then(|t| coordinate(&t, 'E', 'W'));
    let gps = (lat.filter(|l| l.abs() <= 90.0))
        .zip(lon.filter(|l| l.abs() <= 180.0))
        .map(|(lat, lon)| Gps {
            lat,
            lon,
            ele: text(GPS_ALTITUDE).and_then(|a| altitude(&a, text(GPS_ALTITUDE_REF))),
        });
    Meta {
        rating: rating.filter(|r| *r > 0).map(|r| r.min(5) as u8),
        flag,
        label,
        tags,
        title: alt_text(TITLE),
        caption: alt_text(DESCRIPTION),
        copyright: notice(xmp).map(alt_default).unwrap_or_default(),
        gps: gps.map(quantized),
    }
}

/// The copyright notice, from the first property that holds it in digiKam's order.
fn notice<'a, 'input>(xmp: &Xmp<'a, 'input>) -> Option<Found<'a, 'input>> {
    xmp.find(RIGHTS).or_else(|| xmp.find(TIFF_COPYRIGHT))
}

/// `meta` as a sidecar can hold it: stars past 5 clamped, stars hidden under a reject, since
/// `xmp:Rating="-1"` replaces them, the tags as a sorted set and the place as precise as it is
/// written.
fn normalized(meta: &Meta) -> Meta {
    let rejected = meta.flag == Flag::Reject;
    let mut tags = unique(meta.tags.iter().map(String::as_str));
    tags.sort();
    Meta {
        rating: meta
            .rating
            .filter(|r| *r > 0 && !rejected)
            .map(|r| r.min(5)),
        tags,
        gps: meta.gps.map(quantized),
        ..meta.clone()
    }
}

/// A coordinate in XMP's `DDD,MM.mmk` or `DDD,MM,SSk`, or in decimal degrees as darktable also
/// reads it, `positive` and `negative` being the letters for its two directions.
fn coordinate(text: &str, positive: char, negative: char) -> Option<f64> {
    let text = text.trim();
    let (number, sign) = match text.chars().last()?.to_ascii_uppercase() {
        c if c == positive => (&text[..text.len() - 1], 1.0),
        c if c == negative => (&text[..text.len() - 1], -1.0),
        _ => (text, 1.0),
    };
    let parts: Vec<f64> = (number.split(','))
        .map(|p| p.trim().parse().ok())
        .collect::<Option<_>>()?;
    let degrees: f64 = (parts.iter().zip([1.0, 60.0, 3600.0]))
        .map(|(v, per)| v / per)
        .sum();
    (parts.len() <= 3 && degrees.is_finite()).then_some(sign * degrees)
}

/// `degrees` in XMP's `DDD,MM.mmmmmmk`, to a millionth of a minute as darktable writes it.
fn coordinate_text(degrees: f64, positive: char, negative: char) -> String {
    let micro = (degrees.abs() * 60e6).round() as u64;
    let letter = if degrees < 0.0 { negative } else { positive };
    let (whole, minutes, millionths) = (
        micro / 60_000_000,
        micro / 1_000_000 % 60,
        micro % 1_000_000,
    );
    format!("{whole},{minutes}.{millionths:06}{letter}")
}

/// An altitude in metres from XMP's fraction or a decimal, below sea level where `reference`
/// is `1`.
fn altitude(text: &str, reference: Option<String>) -> Option<f64> {
    let (number, per) = text.split_once('/').unwrap_or((text, "1"));
    let metres = number.trim().parse::<f64>().ok()? / per.trim().parse::<f64>().ok()?;
    let below = reference.is_some_and(|r| r.trim() == "1");
    metres
        .is_finite()
        .then_some(if below { -metres } else { metres })
}

/// `gps` to a ten-millionth of a degree, about a centimetre, and to a tenth of a metre, which its
/// written form holds, so a place reads back as it was written.
fn quantized(gps: Gps) -> Gps {
    let round = |v: f64, per: f64| (v * per).round() / per;
    Gps {
        lat: round(gps.lat, 1e7),
        lon: round(gps.lon, 1e7),
        ele: gps.ele.map(|e| round(e, 10.0)),
    }
}

/// The sidecar `bytes` at `path` without the place, every `exif:GPS…` property and the names of
/// [`PLACE`] gone, for a copy that leaves it out, and without [`MOTION`], since such a copy leaves
/// out the clip too.
pub(crate) fn without_gps(path: &Path, bytes: &[u8]) -> Result<Vec<u8>> {
    let props: Vec<_> = PLACE.into_iter().chain(MOTION).collect();
    without(path, bytes, &props)
}

/// The XMP `bytes` at `path`, a sidecar or a photo's own packet, as a copy of the photo rendered
/// carries them: without darktable's edit history and Camera Raw's settings, which either would
/// apply to it again, and without [`STALE`] and [`MOTION`], which describe the photo as it was.
/// Bytes that do not read as XMP stay as they are, since no tool reads either from them.
pub(crate) fn for_copy(path: &Path, bytes: &[u8]) -> Vec<u8> {
    let props: Vec<_> = other_edits().chain(STALE).chain(MOTION).collect();
    without(path, bytes, &props).unwrap_or_else(|_| bytes.to_vec())
}

/// The sidecar `bytes` at `path` for the photo written over with its edit: without its
/// `tiff:Orientation`, as the pixels are upright now, without [`MOTION`], and without darktable's
/// edit history and Camera Raw's settings, which either would apply to the edit again, every other
/// field staying.
/// Bytes that do not read as XMP stay as they are, as [`for_copy`] keeps them.
pub(crate) fn for_overwrite(path: &Path, bytes: &[u8]) -> Vec<u8> {
    let orientation = [(TIFF, "Orientation")];
    let props: Vec<_> = (other_edits().chain(orientation).chain(MOTION)).collect();
    without(path, bytes, &props).unwrap_or_else(|_| bytes.to_vec())
}

/// The edits other tools keep in a sidecar, darktable's history and Camera Raw's settings, as
/// [`without`] takes them.
fn other_edits() -> impl Iterator<Item = (&'static str, &'static str)> {
    let history = DARKTABLE_HISTORY.map(|start| (DARKTABLE, start));
    history.into_iter().chain([(CAMERA_RAW, "")])
}

/// The sidecar `bytes` at `path` without every property of each namespace in `props` whose name
/// starts with the text beside it.
fn without(path: &Path, bytes: &[u8], props: &[(&str, &str)]) -> Result<Vec<u8>> {
    let doc = parse(path, bytes)?;
    let mut xmp = Xmp::new(&doc).ok_or_else(|| damaged(path, "it holds no rdf:RDF"))?;
    for (ns, start) in props {
        xmp.remove_all(ns, start);
    }
    Ok(xmp
        .finish()
        .map_or_else(|| bytes.to_vec(), String::into_bytes))
}

/// A new sidecar holding only the copyright notice (`dc:rights`) of the sidecar `bytes` at
/// `path`, `None` where they hold none.
pub(crate) fn rights_only(path: &Path, bytes: &[u8]) -> Result<Option<String>> {
    let doc = parse(path, bytes)?;
    let xmp = Xmp::new(&doc).ok_or_else(|| damaged(path, "it holds no rdf:RDF"))?;
    let Some(rights) = xmp.find(RIGHTS) else {
        return Ok(None);
    };
    Ok(Some(holding(
        RIGHTS,
        Value::Array("Alt", xmp::items(rights)),
    )))
}

/// The label `name` stands for, any case.
fn label_named(name: &str) -> Option<&'static (Label, &'static str, i64, i64)> {
    LABELS
        .iter()
        .find(|l| l.1.eq_ignore_ascii_case(name.trim()))
}

/// The tags `text`, ACDSee's categories, assigns, with `/` between their levels, `None` where it
/// does not read as such.
fn categories(text: &str) -> Option<Vec<String>> {
    let doc = Document::parse(text).ok()?;
    let assigned = (doc.root_element().descendants())
        .filter(|node| node.attribute("Assigned") == Some("1"))
        .map(|node| {
            let levels = node.ancestors().filter(|n| n.has_tag_name("Category"));
            let mut names: Vec<&str> = levels.filter_map(|n| n.text()).map(str::trim).collect();
            names.reverse();
            names.join("/")
        });
    Some(assigned.collect())
}

/// `tags` as ACDSee's categories, each level inside the one above it, assigned where a tag ends.
fn category(tags: &[String]) -> String {
    // Sorted, so a tag follows the one it lies below and the levels they share are open still.
    let tags: BTreeSet<Vec<&str>> = tags.iter().map(|tag| tag.split('/').collect()).collect();
    let (mut text, mut open) = (String::new(), Vec::new());
    for tag in &tags {
        let shared = (open.iter().zip(tag)).take_while(|(a, b)| a == b).count();
        text += &"</Category>".repeat(open.len() - shared);
        open.truncate(shared);
        for level in &tag[shared..] {
            open.push(*level);
            let assigned = u8::from(open == *tag);
            text += &format!("<Category Assigned=\"{assigned}\">{}", xmp::escape(level));
        }
    }
    text + &"</Category>".repeat(open.len())
}

/// The first value `found` holds.
fn first(found: Found) -> String {
    xmp::items(found).into_iter().next().unwrap_or_default().1
}

/// The `x-default` item of a language alternative, else its first.
fn alt_default(found: Found) -> String {
    let items = xmp::items(found);
    let default = items
        .iter()
        .position(|(lang, _)| lang.as_deref() == Some("x-default"));
    items
        .into_iter()
        .nth(default.unwrap_or(0))
        .unwrap_or_default()
        .1
}

/// The non-empty values `found` holds, if anything.
fn values(found: Option<Found>) -> impl Iterator<Item = String> {
    found
        .map(xmp::items)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, text)| text)
        .filter(|text| !text.is_empty())
}

/// An array of `kind` holding `texts`, or `None` to remove it when there are none.
fn array(kind: &'static str, texts: impl IntoIterator<Item = String>) -> Option<Value> {
    let items: Vec<Item> = texts.into_iter().map(|t| (None, t)).collect();
    (!items.is_empty()).then_some(Value::Array(kind, items))
}

/// The language alternative with `text` as its `x-default` item before the other languages
/// `found` holds, or `None` for an empty `text`, which clears every language.
fn alt(found: Option<Found>, text: &str) -> Option<Value> {
    if text.is_empty() {
        return None;
    }
    let others = found.map(xmp::items).unwrap_or_default().into_iter();
    let others = others.filter(|(lang, _)| lang.as_deref().is_some_and(|l| l != "x-default"));
    let default = (Some("x-default".to_string()), text.to_string());
    Some(Value::Array(
        "Alt",
        std::iter::once(default).chain(others).collect(),
    ))
}

/// The non-empty `texts` in order, each once.
fn unique<'s>(texts: impl IntoIterator<Item = &'s str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for text in texts {
        if !text.is_empty() && !out.iter().any(|o| o == text) {
            out.push(text.to_string());
        }
    }
    out
}

/// The sidecar `bytes` at `path` as an XML tree.
fn parse<'b>(path: &Path, bytes: &'b [u8]) -> Result<Document<'b>> {
    let text = std::str::from_utf8(bytes).map_err(|e| damaged(path, e))?;
    Document::parse(text).map_err(|e| damaged(path, e))
}

fn damaged(path: &Path, why: impl Display) -> Error {
    Error::Sidecar(format!("{}: {why}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo whose sidecar is a copy of the fixture `name`, in a folder of its own.
    fn photo_with(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        std::fs::copy(fixtures.join(name), path_for(&photo)).unwrap();
        (dir, photo)
    }

    fn sidecar_text(photo: &Path) -> String {
        std::fs::read_to_string(path_for(photo)).unwrap()
    }

    fn tags(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|t| t.to_string()).collect()
    }

    /// The fixtures, written by each tool or after its code, as their README says of each.
    #[test]
    fn each_tools_sidecar_reads_as_it_was_written() {
        for (name, expected) in [
            (
                "darktable.xmp",
                Meta {
                    rating: Some(1),
                    tags: tags(&["Folk", "toto"]),
                    title: "t".into(),
                    caption: "binary comment".into(),
                    ..Meta::default()
                },
            ),
            (
                "digikam.xmp",
                Meta {
                    tags: tags(&["test3", "test", "test2"]),
                    caption: "2014-Drachenfest-Waterfront-Bremen".into(),
                    ..Meta::default()
                },
            ),
            (
                "lightroom.xmp",
                Meta {
                    tags: tags(&["Label A", "Label B", "Label C"]),
                    copyright: "Copyright Name".into(),
                    ..Meta::default()
                },
            ),
            (
                "photoshop.xmp",
                Meta {
                    rating: Some(1),
                    tags: tags(&["test1", "&-&amp;-&"]),
                    copyright: "© Copyright Phil Harvey".into(),
                    ..Meta::default()
                },
            ),
            (
                "exiftool.xmp",
                Meta {
                    rating: Some(4),
                    label: Some(Label::Blue),
                    tags: tags(&["beach", "sea"]),
                    title: "Beach".into(),
                    ..Meta::default()
                },
            ),
            (
                "digikam-labels.xmp",
                Meta {
                    rating: Some(3),
                    flag: Flag::Pick,
                    label: Some(Label::Red),
                    tags: tags(&["places/portugal/lisbon"]),
                    ..Meta::default()
                },
            ),
        ] {
            let (_dir, photo) = photo_with(name);
            assert_eq!(read(&photo).unwrap(), expected, "{name}");
        }
    }

    /// darktable's and digiKam's forms are written after their code, `_set_xmp_exif_geotag` and
    /// `MetaEngine::setGPSInfo`, since no sidecar collected from either holds a place.
    #[test]
    fn a_place_reads_from_each_form_and_writes_as_darktable_and_digikam_read_it() {
        let gps = |lat, lon, ele| Some(Gps { lat, lon, ele });
        for (name, expected) in [
            (
                "darktable-gps.xmp",
                gps(46.5742472, 8.0131917, Some(2134.5)),
            ),
            ("digikam-gps.xmp", gps(31.559, 35.4732, Some(-430.0))),
        ] {
            let (_dir, photo) = photo_with(name);
            assert_eq!(read(&photo).unwrap().gps, expected, "{name}");
        }
        // Seconds as XMP allows them, and decimal degrees as some tools write them, in elements.
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        for (lat, lon) in [("22,57,6.84S", "43,12,37.8W"), ("-22.9519", "-43.2105")] {
            let props = format!(
                "<exif:GPSLatitude>{lat}</exif:GPSLatitude><exif:GPSLongitude>{lon}</exif:GPSLongitude>"
            );
            let xmp = TEMPLATE.replace(
                r#"<rdf:Description rdf:about=""/>"#,
                &format!(
                    r#"<rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/">{props}</rdf:Description>"#
                ),
            );
            std::fs::write(path_for(&photo), xmp).unwrap();
            assert_eq!(
                read(&photo).unwrap().gps,
                gps(-22.9519, -43.2105, None),
                "{lat}"
            );
        }

        let (_dir, photo) = photo_with("digikam-gps.xmp");
        let mut meta = read(&photo).unwrap();
        meta.gps = gps(46.5742472, -8.0131917, Some(-2.5));
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        for written in [
            r#"exif:GPSLatitude="46,34.454832N""#,
            r#"exif:GPSLongitude="8,0.791502W""#,
            r#"exif:GPSAltitude="25/10""#,
            r#"exif:GPSAltitudeRef="1""#,
            r#"exif:GPSVersionID="2.0.0.0""#,
            r#"exif:GPSMapDatum="WGS-84""#,
        ] {
            assert!(text.contains(written), "{written} in {text}");
        }
        assert_eq!(read(&photo).unwrap(), meta);
        meta.gps = None;
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        assert!(
            !text.contains("GPSLatitude")
                && !text.contains("GPSVersionID")
                && !text.contains("GPSMapDatum"),
            "{text}"
        );

        let bare = photo.with_file_name("bare.jpg");
        meta.gps = gps(-22.9519, -43.2105, None);
        write(&bare, &meta).unwrap();
        let text = sidecar_text(&bare);
        assert!(text.contains(r#"exif:GPSVersionID="2.2.0.0""#), "{text}");
        assert!(text.contains(r#"exif:GPSMapDatum="WGS-84""#), "{text}");
        assert_eq!(read(&bare).unwrap(), meta);
    }

    /// digiKam writes the notice as `tiff:Copyright` too, which would come back once the first is
    /// emptied, and Photoshop's holds it in French beside the default.
    #[test]
    fn a_copyright_keeps_its_languages_and_takes_digikams_alias_along() {
        let (_dir, photo) = photo_with("photoshop.xmp");
        let set = |copyright: &str| {
            let meta = Meta {
                copyright: copyright.into(),
                ..read(&photo).unwrap()
            };
            write(&photo, &meta).unwrap();
            assert_eq!(read(&photo).unwrap(), meta);
            sidecar_text(&photo)
        };
        let text = set("© Jane Doe");
        assert!(text.contains("Droit"), "{text}");
        assert!(!text.contains("Copyright Phil Harvey"), "{text}");

        let digikam = TEMPLATE.replace(
            r#"<rdf:Description rdf:about=""/>"#,
            r#"<rdf:Description xmlns:tiff="http://ns.adobe.com/tiff/1.0/"><tiff:Copyright><rdf:Alt><rdf:li xml:lang="x-default">Old</rdf:li><rdf:li xml:lang="de">Alt</rdf:li></rdf:Alt></tiff:Copyright></rdf:Description>"#,
        );
        std::fs::write(path_for(&photo), digikam).unwrap();
        assert_eq!(read(&photo).unwrap().copyright, "Old");
        let text = set("© Jane Doe");
        assert_eq!(text.matches("© Jane Doe").count(), 2, "{text}");
        assert_eq!(text.matches(">Alt<").count(), 2, "{text}");
        let text = set("");
        assert!(
            !text.contains("rights") && !text.contains("Copyright"),
            "{text}"
        );
    }

    #[test]
    fn rights_only_keeps_the_copyright_alone() {
        let path = Path::new("photo.jpg.xmp");
        let xmp = TEMPLATE.replace(
            r#"<rdf:Description rdf:about=""/>"#,
            r#"<rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">© Jane Doe</rdf:li></rdf:Alt></dc:rights></rdf:Description>"#,
        );
        let kept = rights_only(path, xmp.as_bytes()).unwrap().unwrap();
        assert!(
            kept.contains("© Jane Doe") && !kept.contains("Rating"),
            "{kept}"
        );
        assert_eq!(rights_only(path, TEMPLATE.as_bytes()), Ok(None));
    }

    /// Leaving the place out takes its names too, Photoshop's and the IPTC's, and keeps the rest.
    #[test]
    fn without_gps_takes_the_names_of_the_place_too() {
        let path = Path::new("photo.jpg.xmp");
        let xmp = TEMPLATE.replace(
            r#"<rdf:Description rdf:about=""/>"#,
            r#"<rdf:Description xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/" xmlns:Iptc4xmpCore="http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/" xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4" exif:GPSLatitude="46,34.45N" photoshop:City="Grindelwald" photoshop:State="Bern" photoshop:Country="Switzerland" photoshop:SidecarForExtension="CR3" Iptc4xmpCore:Location="Eiger" Iptc4xmpCore:CountryCode="CH"><Iptc4xmpExt:LocationCreated><rdf:Bag><rdf:li rdf:parseType="Resource"><Iptc4xmpExt:City>Grindelwald</Iptc4xmpExt:City></rdf:li></rdf:Bag></Iptc4xmpExt:LocationCreated><Iptc4xmpExt:LocationShown><rdf:Bag><rdf:li rdf:parseType="Resource"><Iptc4xmpExt:Sublocation>Eiger</Iptc4xmpExt:Sublocation></rdf:li></rdf:Bag></Iptc4xmpExt:LocationShown></rdf:Description>"#,
        );
        let kept = String::from_utf8(without_gps(path, xmp.as_bytes()).unwrap()).unwrap();
        for gone in [
            "GPS",
            "Grindelwald",
            "Bern",
            "Switzerland",
            "Eiger",
            "CountryCode",
        ] {
            assert!(!kept.contains(gone), "{gone}: {kept}");
        }
        assert!(
            kept.contains(r#"xmp:Rating="4""#) && kept.contains("SidecarForExtension"),
            "{kept}"
        );
    }

    /// `text` without each attribute or element named in `qnames`, and the whitespace before it.
    fn strip(text: &str, qnames: &[&str]) -> String {
        let mut text = text.to_string();
        for q in qnames {
            let (open, close, attr) = (format!("<{q}>"), format!("</{q}>"), format!("{q}=\""));
            loop {
                let span = match text.find(&open) {
                    Some(s) => (s, s + text[s..].find(&close).unwrap() + close.len()),
                    None => match text
                        .match_indices(&attr)
                        .find(|(s, _)| text[..*s].ends_with(char::is_whitespace))
                    {
                        Some((s, _)) => {
                            let value = s + attr.len();
                            (s, value + text[value..].find('"').unwrap() + 1)
                        }
                        None => break,
                    },
                };
                let start = text[..span.0].trim_end().len();
                text.replace_range(start..span.1, "");
            }
        }
        text
    }

    #[test]
    fn a_rewrite_keeps_every_byte_outside_the_fields_it_changed() {
        let new = Meta {
            rating: Some(2),
            flag: Flag::Pick,
            label: Some(Label::Green),
            tags: tags(&["places/beach", "trips"]),
            title: "Dune".into(),
            caption: "At low tide".into(),
            copyright: "© Jane Doe".into(),
            gps: None,
        };
        let owned = [
            "xmp:Rating",
            "xap:Rating",
            "xmlns:xmpDM",
            "xmpDM:pick",
            "xmp:Label",
            "xap:Label",
            "xmlns:lr",
            "lr:hierarchicalSubject",
            "digiKam:TagsList",
            "MicrosoftPhoto:LastKeywordXMP",
            "mediapro:CatalogSets",
            "acdsee:categories",
            "dc:subject",
            "dc:title",
            "dc:description",
            "dc:rights",
        ];
        for name in [
            "darktable.xmp",
            "digikam.xmp",
            "lightroom.xmp",
            "photoshop.xmp",
            "exiftool.xmp",
        ] {
            let (_dir, photo) = photo_with(name);
            let before = sidecar_text(&photo);
            write(&photo, &new).unwrap();
            let after = sidecar_text(&photo);
            assert_eq!(read(&photo).unwrap(), new, "{name}");
            assert_eq!(strip(&after, &owned), strip(&before, &owned), "{name}");
            assert_eq!(after.contains("\r\n"), before.contains("\r\n"), "{name}");
        }

        // A pick alone gives an unrated photo no `xmp:Rating`.
        let (_dir, photo) = photo_with("digikam.xmp");
        let mut meta = read(&photo).unwrap();
        meta.flag = Flag::Pick;
        write(&photo, &meta).unwrap();
        assert!(!sidecar_text(&photo).contains("xmp:Rating"));
        assert_eq!(read(&photo).unwrap(), meta);
    }

    #[test]
    fn a_write_of_what_the_file_says_leaves_it_alone() {
        let (_dir, photo) = photo_with("darktable.xmp");
        let before = Etag::of(&path_for(&photo)).unwrap();
        write(&photo, &read(&photo).unwrap()).unwrap();
        assert_eq!(Etag::of(&path_for(&photo)).unwrap(), before);

        let bare = photo.with_file_name("bare.jpg");
        write(&bare, &Meta::default()).unwrap();
        assert!(!path_for(&bare).exists());
    }

    #[test]
    fn a_label_change_updates_digikams_alias_and_keeps_a_name_violetear_does_not_know() {
        let (_dir, photo) = photo_with("digikam-labels.xmp");
        let mut meta = read(&photo).unwrap();
        meta.label = Some(Label::Blue);
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        assert!(text.contains(r#"xmp:Label="Blue""#), "{text}");
        assert!(text.contains(r#"digiKam:ColorLabel="5""#), "{text}");
        assert!(text.contains(r#"photoshop:Urgency="5""#), "{text}");

        // digiKam's orange reads as no label, and clearing that keeps it.
        let orange = text
            .replace(r#"xmp:Label="Blue""#, r#"xmp:Label="Orange""#)
            .replace(r#"digiKam:ColorLabel="5""#, r#"digiKam:ColorLabel="2""#)
            .replace(r#"photoshop:Urgency="5""#, r#"photoshop:Urgency="2""#);
        std::fs::write(path_for(&photo), &orange).unwrap();
        meta = read(&photo).unwrap();
        assert_eq!(meta.label, None);
        meta.rating = Some(4);
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        assert!(text.contains(r#"xmp:Label="Orange""#) && text.contains(r#"ColorLabel="2""#));

        meta.label = Some(Label::Red);
        write(&photo, &meta).unwrap();
        meta.label = None;
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        for gone in ["xmp:Label", "ColorLabel", "Urgency"] {
            assert!(!text.contains(gone), "{gone}: {text}");
        }
    }

    /// An urgency that is not the number of digiKam's label beside it stands for something else, so
    /// a label's change leaves it.
    #[test]
    fn a_label_change_keeps_an_urgency_that_is_not_digikams() {
        for (label, urgency) in [("1", "8"), ("", "1")] {
            let (_dir, photo) = photo_with("digikam-labels.xmp");
            let said = format!(r#"photoshop:Urgency="{urgency}""#);
            let digikams = match label {
                "" => String::new(),
                label => format!(r#"digiKam:ColorLabel="{label}""#),
            };
            let text = (sidecar_text(&photo))
                .replace(r#"photoshop:Urgency="1""#, &said)
                .replace(r#"digiKam:ColorLabel="1""#, &digikams);
            std::fs::write(path_for(&photo), text).unwrap();
            let mut meta = read(&photo).unwrap();
            for label in [Some(Label::Blue), None] {
                meta.label = label;
                write(&photo, &meta).unwrap();
                let text = sidecar_text(&photo);
                assert!(text.contains(&said), "{label:?}: {text}");
            }
        }
    }

    /// A label violetear has no name for is shown as none, whatever an alias holds from before it,
    /// as an older digiKam leaves `xmp:Label` and darktable's list knows none of digiKam's.
    #[test]
    fn a_label_of_no_name_here_never_reads_as_another_and_stays() {
        for (named, number) in [("Red", "2"), ("Orange", "1"), ("Rot", "5")] {
            let (_dir, photo) = photo_with("digikam-labels.xmp");
            let text = (sidecar_text(&photo))
                .replace(r#"xmp:Label="Red""#, &format!(r#"xmp:Label="{named}""#))
                .replace(
                    r#"ColorLabel="1""#,
                    &format!(
                        r#"ColorLabel="{number}" xmlns:darktable="http://darktable.sf.net/" darktable:colorlabels="0""#
                    ),
                );
            std::fs::write(path_for(&photo), text).unwrap();
            let mut meta = read(&photo).unwrap();
            assert_eq!(meta.label, None, "{named} {number}");
            meta.rating = Some(4);
            write(&photo, &meta).unwrap();
            let text = sidecar_text(&photo);
            assert!(text.contains(&format!(r#"xmp:Label="{named}""#)), "{text}");
            assert!(
                text.contains(&format!(r#"ColorLabel="{number}""#)),
                "{text}"
            );
            meta.label = Some(Label::Green);
            write(&photo, &meta).unwrap();
            assert_eq!(read(&photo).unwrap(), meta);
        }
    }

    /// digiKam takes darktable's own tags over from a sidecar into its list, where they are no tags
    /// of the user's, and a write of the tags leaves them out of it.
    #[test]
    fn darktables_own_tags_stay_out_of_digikams_list() {
        let (_dir, photo) = photo_with("digikam-labels.xmp");
        let text = strip(&sidecar_text(&photo), &["lr:hierarchicalSubject"]).replacen(
            "<rdf:li>places",
            "<rdf:li>darktable/format/jpg</rdf:li><rdf:li>places",
            1,
        );
        std::fs::write(path_for(&photo), &text).unwrap();
        let mut meta = read(&photo).unwrap();
        assert_eq!(meta.tags, ["places/portugal/lisbon"]);
        meta.tags.push("trips".into());
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        assert!(
            text.contains("trips") && !text.contains("darktable"),
            "{text}"
        );
    }

    /// ACDSee's categories follow a change of the tags in the form digiKam writes them in, and keep
    /// one of ACDSee's that no other list names.
    #[test]
    fn acdsees_categories_follow_a_tag_change_and_keep_what_else_they_say() {
        let (_dir, photo) = photo_with("digikam-labels.xmp");
        let held = |categories: &str| {
            let categories = xmp::escape(&format!("<Categories>{categories}</Categories>"));
            format!(r#"acdsee:categories="{categories}""#)
        };
        let lisbon = r#"<Category Assigned="0">places<Category Assigned="0">portugal<Category Assigned="1">lisbon</Category></Category></Category>"#;
        let own = r#"<Category Assigned="1">R&amp;D</Category>"#;
        let text = sidecar_text(&photo).replace(
            r#"acdsee:rating="3""#,
            &format!(r#"acdsee:rating="3" {}"#, held(&format!("{lisbon}{own}"))),
        );
        std::fs::write(path_for(&photo), &text).unwrap();
        let mut meta = read(&photo).unwrap();
        meta.tags = tags(&["places/spain", "places"]);
        write(&photo, &meta).unwrap();
        let spain =
            r#"<Category Assigned="1">places<Category Assigned="1">spain</Category></Category>"#;
        let text = sidecar_text(&photo);
        assert!(text.contains(&held(&format!("{own}{spain}"))), "{text}");
    }

    #[test]
    fn a_reject_writes_minus_one_and_lifting_it_restores_the_stars() {
        let (_dir, photo) = photo_with("digikam-labels.xmp");
        let mut meta = read(&photo).unwrap();
        meta.flag = Flag::Reject;
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        for written in [
            r#"xmp:Rating="-1""#,
            r#"xmpDM:pick="-1""#,
            r#"digiKam:PickLabel="1""#,
            r#"xmpDM:good="False""#,
            r#"MicrosoftPhoto:Rating="50""#,
        ] {
            assert!(text.contains(written), "{written} in {text}");
        }
        let rejected = Meta {
            rating: None,
            ..meta.clone()
        };
        assert_eq!(read(&photo).unwrap(), rejected);

        meta.flag = Flag::None;
        write(&photo, &meta).unwrap();
        let text = sidecar_text(&photo);
        assert!(text.contains(r#"xmp:Rating="3""#), "{text}");
        assert!(!text.contains("pick") && !text.contains("PickLabel") && !text.contains("good"));
        assert_eq!(read(&photo).unwrap(), meta);
    }

    #[test]
    fn a_new_sidecar_starts_from_the_template_and_a_damaged_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("IMG_1.CR3");
        assert_eq!(read(&photo).unwrap(), Meta::default());
        let meta = Meta {
            rating: Some(5),
            label: Some(Label::Purple),
            tags: tags(&["nature/sea"]),
            title: "Swell".into(),
            ..Meta::default()
        };
        write(&photo, &meta).unwrap();
        assert!(sidecar_text(&photo).starts_with("<?xml"));
        assert_eq!(read(&photo).unwrap(), meta);
        let lightroom = std::fs::read_to_string(photo.with_extension("xmp")).unwrap();
        assert!(
            lightroom.contains(r#"photoshop:SidecarForExtension="CR3""#)
                && lightroom.contains(r#"xmp:Rating="5""#),
            "{lightroom}"
        );

        std::fs::write(path_for(&photo), "<x:xmpmeta").unwrap();
        assert!(matches!(read(&photo), Err(Error::Sidecar(m)) if m.contains("IMG_1.CR3.xmp")));
        assert!(matches!(write(&photo, &meta), Err(Error::Sidecar(_))));
        assert_eq!(sidecar_text(&photo), "<x:xmpmeta");
    }

    /// A CR3 in a folder of its own beside Lightroom's sidecar, which is written after Lightroom
    /// Classic's with a Camera Raw setting no other tool reads.
    fn raw_with_lightroom() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_0001.CR3");
        std::fs::write(&raw, "raw").unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lightroom-cr3.xmp");
        std::fs::copy(fixture, raw.with_extension("xmp")).unwrap();
        (dir, raw)
    }

    #[test]
    fn a_raw_reads_lightrooms_sidecar_where_it_has_none_of_its_own() {
        let (_dir, raw) = raw_with_lightroom();
        let expected = Meta {
            rating: Some(3),
            label: Some(Label::Green),
            tags: tags(&["Places/Alps", "hiking"]),
            ..Meta::default()
        };
        assert_eq!(read(&raw).unwrap(), expected);
    }

    #[test]
    fn a_change_on_a_raw_writes_both_sidecars_each_keeping_what_it_held() {
        let (_dir, raw) = raw_with_lightroom();
        let lightroom = raw.with_extension("xmp");
        let mut meta = read(&raw).unwrap();
        meta.rating = Some(5);
        write(&raw, &meta).unwrap();
        let text = |path: &Path| std::fs::read_to_string(path).unwrap();
        for path in [path_for(&raw), lightroom.clone()] {
            let text = text(&path);
            assert!(text.contains(r#"crs:Exposure2012="+0.35""#), "{text}");
        }

        // What darktable adds to its own stays out of Lightroom's.
        let darktable = text(&path_for(&raw)).replace(
            r#"crs:Exposure2012="+0.35""#,
            r#"crs:Exposure2012="+0.35" xmlns:darktable="http://darktable.sf.net/" darktable:xmp_version="5""#,
        );
        std::fs::write(path_for(&raw), darktable).unwrap();
        meta.label = None;
        write(&raw, &meta).unwrap();
        assert!(text(&path_for(&raw)).contains("darktable:xmp_version"));
        assert!(!text(&lightroom).contains("darktable") && text(&lightroom).contains("crs:"));
        assert_eq!(read(&raw).unwrap(), meta);
        std::fs::remove_file(path_for(&raw)).unwrap();
        assert_eq!(read(&raw).unwrap(), meta, "Lightroom's reads the same");
    }

    /// A new sidecar never lands on one another tool made after violetear found none.
    #[test]
    fn a_new_sidecar_refuses_one_made_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_for(&dir.path().join("a.jpg"));
        assert!(Disk.load(&path).unwrap().is_none());
        std::fs::write(&path, "theirs").unwrap();
        assert!(matches!(
            Disk.save(&path, b"ours", None),
            Err(Error::ChangedOnDisk { .. })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Sidecars held in memory as a server holds them, each at a version a save is gated on, and
    /// one path whose next load is followed by another tool's write, as a WebDAV server's ETag
    /// moves under a write in flight.
    #[derive(Default)]
    struct Memory {
        files: std::cell::RefCell<std::collections::BTreeMap<PathBuf, (Vec<u8>, u32)>>,
        meddled: std::cell::RefCell<Option<PathBuf>>,
    }

    impl Store for Memory {
        type Tag = u32;

        fn load(&self, path: &Path) -> Result<Option<(Vec<u8>, u32)>> {
            let mut files = self.files.borrow_mut();
            let loaded = files.get(path).cloned();
            if self.meddled.borrow().as_deref() == Some(path)
                && let Some((_, version)) = files.get_mut(path)
            {
                *version += 1;
            }
            Ok(loaded)
        }

        fn save(&self, path: &Path, bytes: &[u8], tag: Option<u32>) -> Result<()> {
            let mut files = self.files.borrow_mut();
            let now = files.get(path).map(|(_, version)| *version);
            if now != tag {
                let current = Etag {
                    mtime_ns: 0,
                    size: 0,
                    ino: now.unwrap_or(0).into(),
                };
                return Err(Error::ChangedOnDisk { current });
            }
            files.insert(
                path.to_path_buf(),
                (bytes.to_vec(), now.map_or(1, |v| v + 1)),
            );
            Ok(())
        }

        fn names(&self, dir: &Path) -> Result<Arc<[OsString]>> {
            let files = self.files.borrow();
            let here = files.keys().filter(|path| path.parent() == Some(dir));
            Ok(here
                .filter_map(|path| path.file_name())
                .map(Into::into)
                .collect())
        }
    }

    /// A RAW written through a store of the caller's gets both sidecars, each new one saved with
    /// no tag, and a change made between a load and its save is refused before either is written.
    #[test]
    fn a_store_takes_both_sidecars_of_a_raw_gated_on_its_tags() {
        let store = Memory::default();
        let raw = Path::new("Trip/IMG_1.CR3");
        let rated = |stars| Meta {
            rating: Some(stars),
            ..Meta::default()
        };
        write_to(raw, &rated(4), &store).unwrap();
        let versions = |store: &Memory| -> Vec<(PathBuf, u32)> {
            let files = store.files.borrow();
            files.iter().map(|(p, (_, v))| (p.clone(), *v)).collect()
        };
        let (ours, lightroom) = (path_for(raw), raw.with_extension("xmp"));
        assert_eq!(
            versions(&store),
            [(ours.clone(), 1), (lightroom.clone(), 1)]
        );
        assert_eq!(read_from(raw, &store).unwrap(), rated(4));
        let named = String::from_utf8(store.files.borrow()[&lightroom].0.clone()).unwrap();
        assert!(named.contains(r#"photoshop:SidecarForExtension="CR3""#));

        *store.meddled.borrow_mut() = Some(ours.clone());
        assert!(matches!(
            write_to(raw, &rated(2), &store),
            Err(Error::ChangedOnDisk { .. })
        ));
        assert_eq!(versions(&store), [(ours, 2), (lightroom, 1)]);
    }

    /// A JPEG partner never takes Lightroom's sidecar, nor a RAW it does not name, while one that
    /// names no extension goes to a RAW alone, as `.XMP` too, and to neither of two RAWs.
    #[test]
    fn lightrooms_sidecar_belongs_to_the_raw_it_names_alone() {
        let (dir, cr3) = raw_with_lightroom();
        let lightroom = cr3.with_extension("xmp");
        let jpeg = dir.path().join("IMG_0001.JPG");
        std::fs::write(&jpeg, "jpeg").unwrap();
        let before = std::fs::read(&lightroom).unwrap();
        let rated = Meta {
            rating: Some(1),
            ..Meta::default()
        };
        for other in [jpeg, dir.path().join("IMG_0001.NEF")] {
            assert_eq!(read(&other).unwrap(), Meta::default(), "{other:?}");
            write(&other, &rated).unwrap();
            assert_eq!(read(&other).unwrap(), rated, "{other:?}");
        }
        assert_eq!(std::fs::read(&lightroom).unwrap(), before);

        let unnamed = String::from_utf8(before)
            .unwrap()
            .replace(r#"photoshop:SidecarForExtension="CR3""#, "");
        std::fs::remove_file(&lightroom).unwrap();
        let upper = cr3.with_extension("XMP");
        std::fs::write(&upper, &unnamed).unwrap();
        assert_eq!(read(&cr3).unwrap().rating, Some(3));
        let dng = dir.path().join("IMG_0001.DNG");
        std::fs::write(&dng, "dng").unwrap();
        for raw in [&cr3, &dng] {
            assert_eq!(read(raw).unwrap(), Meta::default(), "{raw:?}");
            write(raw, &rated).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&upper).unwrap(), unnamed);

        // `a.jpg.xmp` is the JPEG's own, never Lightroom's for `a.jpg.CR3`.
        let jpegs = path_for(&dir.path().join("a.jpg"));
        std::fs::write(&jpegs, &unnamed).unwrap();
        let raw = dir.path().join("a.jpg.CR3");
        assert_eq!(read(&raw).unwrap(), Meta::default());
        write(&raw, &rated).unwrap();
        assert_eq!(std::fs::read_to_string(&jpegs).unwrap(), unnamed);
    }

    /// A walk lists a folder once for all its RAWs whose `<stem>.xmp` names no extension, so a
    /// partner that lands after it has looked is not seen until the next one.
    #[test]
    fn a_walk_lists_a_folder_once_for_its_raws() {
        let (dir, first) = raw_with_lightroom();
        let named = std::fs::read_to_string(first.with_extension("xmp")).unwrap();
        let unnamed = named.replace(r#"photoshop:SidecarForExtension="CR3""#, "");
        let second = dir.path().join("IMG_0002.CR3");
        std::fs::write(&second, "raw").unwrap();
        for raw in [&first, &second] {
            std::fs::write(raw.with_extension("xmp"), &unnamed).unwrap();
        }
        let walk = Listed::default();
        assert_eq!(read_from(&first, &walk).unwrap().rating, Some(3));
        std::fs::write(second.with_extension("DNG"), "dng").unwrap();
        assert_eq!(read_from(&second, &walk).unwrap().rating, Some(3));
        assert_eq!(read(&second).unwrap(), Meta::default());
    }

    /// A change made from a stale read writes only its own fields, so another tool's label stays,
    /// while its rating, the field both changed, is the later write's, a reject lifted with it.
    #[test]
    fn a_change_writes_only_its_own_fields_over_what_the_sidecar_says_now() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        let seen = Meta {
            rating: Some(2),
            ..Meta::default()
        };
        write(&photo, &seen).unwrap();
        let theirs = Meta {
            rating: None,
            flag: Flag::Reject,
            label: Some(Label::Red),
            ..seen.clone()
        };
        write(&photo, &theirs).unwrap();
        let mut ours = seen.clone();
        ours.set_rating(3);
        let written = change(&photo, &seen, &ours).unwrap();
        let expected = Meta {
            rating: Some(3),
            label: Some(Label::Red),
            ..Meta::default()
        };
        assert_eq!(
            (written, read(&photo).unwrap()),
            (expected.clone(), expected)
        );
    }

    /// A packet whose `rdf:RDF` holds no description gets one to take a write, every other byte
    /// kept.
    #[test]
    fn a_packet_without_a_description_gets_one_to_write_into() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        let rated = Meta {
            rating: Some(4),
            ..Meta::default()
        };
        let rdf = r#"xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#""#;
        for packet in [
            format!("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF {rdf}/>\n</x:xmpmeta>\n"),
            format!(
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF {rdf}><!-- kept --></rdf:RDF></x:xmpmeta>"
            ),
        ] {
            std::fs::write(path_for(&photo), &packet).unwrap();
            write(&photo, &rated).unwrap();
            assert_eq!(read(&photo).unwrap(), rated, "{packet}");
            let text = sidecar_text(&photo);
            assert!(
                text.starts_with("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">"),
                "{text}"
            );
            assert!(text.contains("<rdf:Description rdf:about=\"\""), "{text}");
            assert!(
                !packet.contains("kept") || text.contains("<!-- kept -->"),
                "{text}"
            );
        }
    }

    /// A camera's own fix, its time, speed and datum in attributes and its date in an element,
    /// beside the direction it pointed and its subject's place, which no place of the camera says.
    #[test]
    fn a_new_place_or_its_removal_clears_the_old_fixs_fields_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let photo = dir.path().join("photo.jpg");
        let fix = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" exif:GPSLatitude="46,34.45N" exif:GPSLongitude="8,0.79E" exif:GPSLatitudeRef="N" exif:GPSTimeStamp="2025-08-03T06:01:00Z" exif:GPSSpeed="12/1" exif:GPSSpeedRef="K" exif:GPSMapDatum="TOKYO" exif:GPSImgDirection="270/1" exif:GPSImgDirectionRef="T"><exif:GPSDateStamp>2025:08:03</exif:GPSDateStamp><exif:GPSDestLatitude>46,35.0N</exif:GPSDestLatitude></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let stale = [
            "GPSLatitudeRef",
            "GPSTimeStamp",
            "GPSSpeed",
            "GPSSpeedRef",
            "GPSMapDatum",
            "GPSDateStamp",
        ];
        let kept = ["GPSImgDirection", "GPSImgDirectionRef", "GPSDestLatitude"];
        let gps = |lat, lon| {
            Some(Gps {
                lat,
                lon,
                ele: None,
            })
        };
        for place in [gps(-17.0, 179.9), None] {
            std::fs::write(path_for(&photo), fix).unwrap();
            let before = read(&photo).unwrap();
            let rated = Meta {
                rating: Some(3),
                ..before.clone()
            };
            change(&photo, &before, &rated).unwrap();
            assert!(
                sidecar_text(&photo).contains("GPSTimeStamp"),
                "a rating keeps them"
            );
            let moved = Meta {
                gps: place,
                ..rated.clone()
            };
            change(&photo, &rated, &moved).unwrap();
            assert_eq!(read(&photo).unwrap(), moved);
            let text = sidecar_text(&photo);
            // A new place is in digiKam's datum, which a removed place takes with it.
            let datum = r#"exif:GPSMapDatum="WGS-84""#;
            assert_eq!(text.contains(datum), place.is_some(), "{text}");
            let gone = stale
                .iter()
                .filter(|n| place.is_none() || **n != "GPSMapDatum");
            for name in gone {
                assert!(!text.contains(&format!("exif:{name}=")), "{name}: {text}");
                assert!(!text.contains(&format!("<exif:{name}>")), "{name}: {text}");
            }
            assert!(!text.contains("TOKYO"), "{text}");
            for name in kept {
                assert!(text.contains(&format!("exif:{name}")), "{name}: {text}");
            }
        }
    }
}
