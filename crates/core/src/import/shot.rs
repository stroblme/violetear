//! Landing a tethered shot in the library, beside its partner that came before it or in the place of
//! its small copy.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::plan::{Folders, Seen, name_free};
use crate::photo::{Exif, Kind};
use crate::rename::{Fields, Listings, Template, ext, stem};
use crate::{Error, Result, exif};

/// Moves the file at a path to the Trash and answers whether it went, which the desktop's GIO does
/// and the core cannot.
pub type Trash = fn(&Path) -> bool;

/// Where a tethered shot's file is until it lands.
#[derive(Debug)]
pub enum Held {
    /// In memory, as read from the camera, which hands a shot over once.
    Bytes(Vec<u8>),
    /// In memory, as fetched from the camera's card, whose files may be in the library already.
    Fetched(Vec<u8>),
    /// In a file of its own, as an upload is, which a rename lands.
    File(PathBuf),
}

/// Land a tethered shot, its files as the camera named them with what holds them, in `folder`, named
/// by `template` under it as an import names photos under the library, so a RAW+JPEG pair keeps
/// one name, and answer where each landed, its rendered file first.
///
/// The capture time and the camera come from the first file whose EXIF has a capture time, the
/// JPEG before its RAW, else from now and `camera`. `{seq}` takes the first number from `next`
/// that frees every file's name, its sidecars' and its stem, as an import's suffix does, and
/// `next` moves past it, so a session counts its shots from the first free number in the folder.
/// A template without `{seq}` takes the import's first free suffix instead. Each file lands as an
/// import's copy does, a synced file renamed in that never replaces, and a name another file took
/// meanwhile has the shot try the next. A shot that fails to land leaves nothing in the folder, so
/// it can be tried again, and a folder that is gone is not made afresh, as [`run`](super::run)
/// makes none.
///
/// An upload or a file of the card whose content the folder it would land in holds already, as one a
/// camera sends again after its link dropped before the answer, is let go of, and its partner lands
/// beside the photo found where it can. `seen` keeps what was read for that, for the next shots.
/// A file that comes alone lands beside its [`partner`], which landed before it.
///
/// A JPEG whose camera's copy in another size lies in the folder already ([`other_size`]) takes
/// that one's place where it is the larger, keeping its name and its sidecar, and its small copy
/// goes to the Trash through `trash` ([`replace`]). The smaller is let go of where the larger is
/// there already, and its partner lands beside that one.
pub fn land_shot(
    folder: &Path,
    template: &str,
    files: &[(String, Held)],
    camera: &str,
    next: &mut usize,
    seen: &Mutex<Seen>,
    trash: Option<Trash>,
) -> Result<Vec<PathBuf>> {
    let template = Template::parse(template)?;
    if !folder.is_dir() {
        return Err(Error::NotFound(folder.display().to_string()));
    }
    let mut files: Vec<&(String, Held)> = files.iter().collect();
    files.sort_by_key(|(name, _)| (Kind::of(Path::new(name)) != Some(Kind::Image), name.clone()));
    let first = files
        .first()
        .ok_or_else(|| Error::NotFound("a shot's file".into()))?;
    let exif = files.iter().find_map(|(_, held)| {
        let exif = match held {
            Held::Bytes(bytes) | Held::Fetched(bytes) => exif::read_head(bytes).0,
            Held::File(path) => exif::read(path).ok()?,
        };
        Some((exif.taken?, exif.fraction, exif.model))
    });
    let told = exif.is_some();
    let (taken, fraction, model) =
        exif.unwrap_or_else(|| (chrono::Local::now().naive_local(), None, String::new()));
    let fields = Fields {
        name: stem(Path::new(&first.0)),
        taken,
        fraction,
        camera: if model.is_empty() {
            camera.into()
        } else {
            model
        },
        seq: (*next).max(1),
    };
    let mut folders = Folders::new(seen);
    let (mut again, mut found, mut small) = (Vec::new(), None, None);
    for (name, held) in &files {
        let dest = folder.join(template.render(&fields, &ext(Path::new(name)), 0)?);
        let copy = match held {
            Held::Bytes(_) => None,
            Held::Fetched(bytes) => {
                let same = |_: &_, there: &_| Ok(std::fs::read(there).is_ok_and(|b| b == *bytes));
                folders.copy_of(bytes.len() as u64, &dest, same)?
            }
            Held::File(path) => {
                let size = std::fs::metadata(path).map_err(|e| Error::io(path.display(), e))?;
                folders.copy_of(size.len(), &dest, |f, there| f.same(path, there))?
            }
        };
        let sized = match (&copy, told) {
            (None, true) => other_size(&mut folders, &dest, held, &fields)?,
            _ => None,
        };
        if copy.is_some() {
            again.push(name.as_str());
            found = copy;
        } else if let Some(Sized {
            there,
            larger,
            trashed,
        }) = sized
        {
            match larger {
                true => small = Some((name.as_str(), there.clone(), trashed)),
                false => again.push(name.as_str()),
            }
            found = Some(there);
        } else if told && files.len() == 1 {
            found = partner(&mut folders, &dest, &fields)?;
        }
    }
    let (again, files): (Vec<_>, Vec<_>) =
        (files.into_iter()).partition(|(name, _)| again.contains(&name.as_str()));
    let replaced = match &small {
        Some((name, small, trashed)) => {
            replace(&mut folders.listed, &files, name, small, *trashed, trash)?
        }
        None => None,
    };
    let landed = match replaced {
        Some(dests) => dests,
        // Where the Trash refuses the small copy, the larger lands beside it as any other shot.
        None if small.is_some() => land_by(folder, &template, &files, fields, next)?,
        None => match beside(&mut folders.listed, &files, found)? {
            Some(dests) => land(&files, &dests).map(|()| dests)?,
            None => land_by(folder, &template, &files, fields, next)?,
        },
    };
    // Once its partner landed, as a shot that fails is tried again whole.
    for (_, held) in again {
        if let Held::File(path) = held {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(landed)
}

/// The photo of the shot `fields` describes that landed before the one for `dest` came, as a RAW
/// the camera sent late has a JPEG: in `dest`'s folder, of the other kind, with no file of `dest`'s
/// extension beside it, and taken by the same camera at the same time.
///
/// A burst has several shots within the second EXIF tells, so the fraction of it has to agree too.
/// Where one of the two tells none, the camera's name for the shot does, if `dest` holds it.
fn partner(folders: &mut Folders, dest: &Path, fields: &Fields) -> Result<Option<PathBuf>> {
    let other = match Kind::of(dest) {
        Some(Kind::Image) => Kind::Raw,
        Some(Kind::Raw) => Kind::Image,
        _ => return Ok(None),
    };
    let (dir, ext) = (dest.parent().unwrap_or(dest), ext(dest));
    // The camera's names are all of one length, so none holds another.
    let named = stem(dest).contains(&fields.name);
    let listing = folders.listed.listing(dir)?;
    let mut alone: Vec<PathBuf> = (listing.keys())
        .map(Path::new)
        // A hidden one is an upload that has not landed.
        .filter(|there| Kind::of(there) == Some(other) && !stem(there).starts_with('.'))
        .filter(|there| !named || stem(there).contains(&fields.name))
        .filter(|there| !listing.contains_key(&format!("{}.{ext}", stem(there))))
        .map(|there| dir.join(there))
        .collect();
    alone.sort();
    Ok((alone.into_iter()).find(|there| {
        folders
            .exif(there)
            .is_ok_and(|its| same_shot(&its, fields, named))
    }))
}

/// Whether the photo whose EXIF is `its` is of the shot `fields` describes: by the same camera at
/// the same time, and in the same fraction of its second where both tell one, else only where both
/// bear the camera's name for it (`named`).
fn same_shot(its: &Exif, fields: &Fields, named: bool) -> bool {
    (its.taken == Some(fields.taken) && its.model == fields.camera)
        && match (&fields.fraction, &its.fraction) {
            (Some(ours), Some(its)) => ours == its,
            _ => named,
        }
}

/// The prefix of the copy a small copy leaves beside its name while its original takes its place,
/// which the shot's next landing finishes from where a crash cut it short, and which the walk
/// removes a day later ([`crate::fs::left_behind`]).
pub(crate) const SMALL: &str = ".violetear-small-";

/// How far a camera rounds the sides of a copy in another size, to JPEG's blocks of 16 pixels, as an
/// a7C II makes 1616 by 1080 of 7008 by 4672, where 1620 would keep the shape.
const BLOCK: u64 = 16;

/// The camera's copy in another size that [`other_size`] found.
struct Sized {
    there: PathBuf,
    /// Whether the newcomer is the larger, which takes the other's place.
    larger: bool,
    /// Whether the smaller went to the Trash already, as the copy beside its name tells.
    trashed: bool,
}

/// What tells a camera's copy of a photo in one size from one in another or one saved over.
struct Looks {
    width: u64,
    height: u64,
    /// Whether its EXIF holds a thumbnail, which a save of violetear's drops.
    thumbnail: bool,
    /// The colour profile it embeds, which a save of violetear's always adds.
    profile: Option<Vec<u8>>,
}

impl Looks {
    fn of(photo: &[u8]) -> Looks {
        let exif = exif::read_head(photo).0;
        Looks {
            width: exif.width.into(),
            height: exif.height.into(),
            thumbnail: exif::thumbnail(Cursor::new(photo)),
            profile: crate::export::profile(photo),
        }
    }

    fn pixels(&self) -> u64 {
        self.width * self.height
    }
}

/// The camera's copy in another size of the JPEG `held` holds, in `dest`'s folder, as an a7C II
/// with its Remote Shoot Setting at 2M sends a small copy at once and FTP Transfer the original
/// later: a JPEG of the shot `fields` describes ([`same_shot`]), smaller or larger in pixels but
/// of the same shape but for [`BLOCK`], with a thumbnail and a colour profile where the newcomer
/// has them. A small copy saved over in violetear differs in both, so it is no camera's copy. One
/// that went to the Trash counts where its copy lies beside its name ([`SMALL`]).
fn other_size(
    folders: &mut Folders,
    dest: &Path,
    held: &Held,
    fields: &Fields,
) -> Result<Option<Sized>> {
    let jpeg = |path: &Path| {
        ["jpg", "jpeg"]
            .iter()
            .any(|e| ext(path).eq_ignore_ascii_case(e))
    };
    if !jpeg(dest) {
        return Ok(None);
    }
    let dir = dest.parent().unwrap_or(dest);
    let named = stem(dest).contains(&fields.name);
    let listing = folders.listed.listing(dir)?;
    // Each JPEG by its name, with the file that holds it.
    let mut held_by: Vec<(PathBuf, PathBuf)> = (listing.keys())
        .filter_map(|name| match name.strip_prefix(SMALL) {
            Some(photo) => {
                (!listing.contains_key(photo)).then(|| (dir.join(photo), dir.join(name)))
            }
            // A hidden one is an upload that has not landed.
            None => (!name.starts_with('.')).then(|| (dir.join(name), dir.join(name))),
        })
        .filter(|(there, _)| jpeg(there) && (!named || stem(there).contains(&fields.name)))
        .collect();
    held_by.sort();
    let shots: Vec<_> = (held_by.into_iter())
        .filter(|(_, file)| {
            folders
                .exif(file)
                .is_ok_and(|its| same_shot(&its, fields, named))
        })
        .collect();
    if shots.is_empty() {
        return Ok(None);
    }
    let ours = match held {
        Held::Bytes(bytes) | Held::Fetched(bytes) => Looks::of(bytes),
        Held::File(path) => {
            Looks::of(&std::fs::read(path).map_err(|e| Error::io(path.display(), e))?)
        }
    };
    for (there, file) in shots {
        let theirs = Looks::of(&std::fs::read(&file).map_err(|e| Error::io(file.display(), e))?);
        let larger = ours.pixels() > theirs.pixels();
        let (big, small) = match larger {
            true => (&ours, &theirs),
            false => (&theirs, &ours),
        };
        let shape = (small.width * big.height).abs_diff(small.height * big.width);
        if small.pixels() > 0
            && small.pixels() < big.pixels()
            && shape <= BLOCK * big.width.min(big.height)
            && (ours.thumbnail, &ours.profile) == (theirs.thumbnail, &theirs.profile)
        {
            let trashed = file != there;
            return Ok(Some(Sized {
                there,
                larger,
                trashed,
            }));
        }
    }
    Ok(None)
}

/// Land `files` with the one named `name` in the place of its small copy at `small`, under its name
/// and beside its sidecar, and the others beside it, where their names are free. The small copy
/// goes to the Trash through `trash` first, unless it went already (`trashed`), and a copy of it
/// lies beside its name ([`SMALL`]) until the shot landed, so a landing that fails puts it back and
/// one a crash cut short is finished by the shot's next landing. Answers `None`, with all as it
/// was, where a name is taken or there is no Trash or it refuses the file.
fn replace(
    listed: &mut Listings,
    files: &[&(String, Held)],
    name: &str,
    small: &Path,
    trashed: bool,
    trash: Option<Trash>,
) -> Result<Option<Vec<PathBuf>>> {
    let Some(at) = files.iter().position(|(n, _)| n == name) else {
        return Ok(None);
    };
    if !trashed && trash.is_none() {
        return Ok(None);
    }
    let dests: Vec<PathBuf> = (files.iter())
        .map(|(n, _)| match n == name {
            true => small.to_path_buf(),
            false => small.with_extension(ext(Path::new(n))),
        })
        .collect();
    for dest in dests.iter().filter(|dest| *dest != small) {
        if !name_free(listed, dest, &dests, &HashSet::new())? {
            return Ok(None);
        }
    }
    let held = &files[at].1;
    let name = small.file_name().unwrap_or_default().to_string_lossy();
    let kept = small.with_file_name(format!("{SMALL}{name}"));
    // Written beside first where it is in memory, so the small copy's going and the larger's coming
    // lie close enough together for the watcher to tell of one change.
    let staged = match held {
        Held::Bytes(bytes) | Held::Fetched(bytes) => Some(crate::fs::stage_new(small, bytes)?),
        Held::File(_) => None,
    };
    if !trashed {
        let _ = std::fs::remove_file(&kept);
        crate::fs::copy_new(small, &kept, |_| true)?;
        if !trash.is_some_and(|trash| trash(small)) {
            let _ = std::fs::remove_file(&kept);
            return Ok(None);
        }
    }
    let placed = match staged {
        Some(staged) => staged.land().map(drop),
        None => place(held, small),
    };
    let (others, beside): (Vec<_>, Vec<_>) = (files.iter().zip(&dests))
        .filter(|(_, dest)| *dest != small)
        .map(|(file, dest)| (*file, dest.clone()))
        .unzip();
    let landed =
        placed.and_then(|()| land(&others, &beside).inspect_err(|_| take_back(held, small)));
    if let Err(e) = landed {
        let _ = crate::fs::rename_new(&kept, small);
        return Err(e);
    }
    // What is left of an upload that was copied.
    if let Held::File(from) = held {
        let _ = std::fs::remove_file(from);
    }
    let _ = std::fs::remove_file(&kept);
    Ok(Some(dests))
}

/// The names of `files` beside `found`, the photo in the library that one of their shot is a copy
/// of or the [`partner`] of, where they are free.
fn beside(
    listed: &mut Listings,
    files: &[&(String, Held)],
    found: Option<PathBuf>,
) -> Result<Option<Vec<PathBuf>>> {
    let Some(found) = found else {
        return Ok(None);
    };
    let mut dests: Vec<PathBuf> = (files.iter())
        .map(|(name, _)| found.with_extension(ext(Path::new(name))))
        .collect();
    dests.push(found);
    for dest in &dests[..files.len()] {
        if !name_free(listed, dest, &dests, &HashSet::new())? {
            return Ok(None);
        }
    }
    dests.pop();
    Ok(Some(dests))
}

/// Land `files` in `folder` by `template`, under the first number or suffix that frees every name.
fn land_by(
    folder: &Path,
    template: &Template,
    files: &[&(String, Held)],
    mut fields: Fields,
    next: &mut usize,
) -> Result<Vec<PathBuf>> {
    let mut suffix = 0;
    loop {
        let render = |(name, _): &&(String, Held)| {
            Ok(folder.join(template.render(&fields, &ext(Path::new(name)), suffix)?))
        };
        let dests = files.iter().map(render).collect::<Result<Vec<_>>>()?;
        // Listed afresh each time, as a name taken meanwhile sends the shot round again.
        let mut listed = Listings::default();
        let none = HashSet::new();
        let mut fits = true;
        for dest in &dests {
            fits = fits && name_free(&mut listed, dest, &dests, &none)?;
        }
        if fits {
            match land(files, &dests) {
                Ok(()) => {
                    *next = fields.seq + 1;
                    return Ok(dests);
                }
                Err(Error::Exists(_)) => {}
                Err(e) => return Err(e),
            }
        }
        match template.counts() {
            true => fields.seq += 1,
            false => suffix += 1,
        }
    }
}

/// Put each of `files` in its place in `dests`, taking back those landed where a later one fails,
/// so a pair lands whole under one name.
fn land(files: &[&(String, Held)], dests: &[PathBuf]) -> Result<()> {
    for (i, ((_, held), dest)) in files.iter().zip(dests).enumerate() {
        if let Err(e) = place(held, dest) {
            for ((_, held), landed) in files.iter().zip(dests).take(i) {
                take_back(held, landed);
            }
            return Err(e);
        }
    }
    // What is left of a file that was copied.
    for (_, held) in files {
        if let Held::File(from) = held {
            let _ = std::fs::remove_file(from);
        }
    }
    Ok(())
}

/// Take back what `held` held from `landed`, as a later file of its shot failed to land: an upload
/// back where it was, else the file removed.
fn take_back(held: &Held, landed: &Path) {
    let _ = match held {
        Held::File(from) if !from.exists() => crate::fs::rename_new(landed, from),
        _ => std::fs::remove_file(landed).map_err(|e| Error::io(landed.display(), e)),
    };
}

/// Put what `held` holds at `dest`, where nothing is, copying a file a rename cannot take there,
/// as onto another filesystem.
fn place(held: &Held, dest: &Path) -> Result<()> {
    match held {
        Held::Bytes(bytes) | Held::Fetched(bytes) => {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent.display(), e))?;
            }
            crate::fs::write_new(dest, bytes).map(drop)
        }
        Held::File(from) if crate::fs::move_new(from, dest)? => Ok(()),
        Held::File(from) => crate::fs::copy_new(from, dest, |_| true),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{put, refill};
    use super::*;

    #[test]
    fn a_tethered_shot_takes_the_first_free_number_and_keeps_its_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        // EXIF from a Canon EOS R6 that says 2025-08-03 06:43:56.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        let jpeg = std::fs::read(fixture).unwrap();
        // Its stem is held, so a partner landing beside it would stack with it.
        put(folder, "trip_001.jpg", "held", "2025-08-03 08:00:00");
        let pair = [
            ("DSC00001.ARW".to_string(), Held::Bytes(Vec::new())),
            ("DSC00001.JPG".to_string(), Held::Bytes(jpeg.clone())),
        ];
        let mut next = 1;
        let landed = land_shot(
            folder,
            "trip_{seq:3}",
            &pair,
            "ILCE-7CM2",
            &mut next,
            &Mutex::default(),
            None,
        )
        .unwrap();
        let (jpg, arw) = (folder.join("trip_002.JPG"), folder.join("trip_002.ARW"));
        assert_eq!(landed, [jpg.clone(), arw]);
        assert_eq!(std::fs::read(&jpg).unwrap(), jpeg);
        assert_eq!(next, 3);
        // The camera's own name under the template's folders, suffixed where one is held.
        std::fs::create_dir(folder.join("2025")).unwrap();
        put(
            &folder.join("2025"),
            "DSC00001.JPG",
            "held",
            "2025-08-03 08:00:00",
        );
        let one = [("DSC00001.JPG".to_string(), Held::Bytes(jpeg))];
        let landed = land_shot(
            folder,
            "{year}/{name}",
            &one,
            "ILCE-7CM2",
            &mut next,
            &Mutex::default(),
            None,
        )
        .unwrap();
        assert_eq!(landed, [folder.join("2025/DSC00001-1.JPG")]);
    }

    /// A photo of an a7C II taken in `second` and `fraction` of it, as its EXIF says.
    pub(in super::super) fn shot(name: &str, second: &str, fraction: &str) -> (String, Held) {
        shot_by("ILCE-7CM2", name, second, fraction)
    }

    /// [`shot`] of another `camera`.
    fn shot_by(camera: &str, name: &str, second: &str, fraction: &str) -> (String, Held) {
        use ::exif::{Field, In, Tag, Value, experimental::Writer};
        let fields = [
            (Tag::Model, camera),
            (Tag::DateTimeOriginal, &format!("2025:08:03 06:43:{second}")),
            (Tag::SubSecTimeOriginal, fraction),
        ]
        .map(|(tag, text)| Field {
            tag,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![text.into()]),
        });
        let mut writer = Writer::new();
        fields.iter().for_each(|field| writer.push_field(field));
        let mut tiff = std::io::Cursor::new(Vec::new());
        writer.write(&mut tiff, false).unwrap();
        let tiff = tiff.into_inner();
        let bytes = match Kind::of(Path::new(name)) {
            Some(Kind::Raw) => tiff,
            _ => {
                let length = (tiff.len() as u16 + 8).to_be_bytes();
                let head = [b"\xff\xd8\xff\xe1", &length[..], b"Exif\0\0"].concat();
                [&head, &tiff[..], b"\xff\xd9"].concat()
            }
        };
        (name.into(), Held::Bytes(bytes))
    }

    #[test]
    fn a_file_that_comes_after_its_partner_landed_joins_it_and_no_other_shot() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        for (template, name, second, fraction, expected) in [
            ("{name}", "DSC00001.JPG", "56", "250", "DSC00001.JPG"),
            ("{name}", "DSC00001.ARW", "56", "250", "DSC00001.ARW"),
            // The camera's counter came round, and the RAW is first.
            ("{name}", "DSC00001.ARW", "57", "", "DSC00001-1.ARW"),
            ("{name}", "DSC00001.JPG", "57", "", "DSC00001-1.JPG"),
            ("{name}", "DSC00001.JPG", "58", "", "DSC00001-2.JPG"),
            ("{name}", "DSC00001.ARW", "59", "", "DSC00001-3.ARW"),
            ("{name}", "DSC00002.JPG", "59", "", "DSC00002.JPG"),
            // A burst whose files do not hold the camera's names.
            ("a/{seq:3}", "DSC00005.JPG", "00", "100", "a/001.JPG"),
            ("a/{seq:3}", "DSC00006.ARW", "00", "200", "a/002.ARW"),
            ("a/{seq:3}", "DSC00006.JPG", "00", "200", "a/002.JPG"),
            ("a/{seq:3}", "DSC00005.ARW", "00", "100", "a/001.ARW"),
            // One of a camera that tells no fraction.
            ("b/{seq:3}", "DSC00005.JPG", "00", "00", "b/001.JPG"),
            ("b/{seq:3}", "DSC00006.ARW", "00", "00", "b/002.ARW"),
            (
                "b/{seq}_{name}",
                "DSC00007.JPG",
                "00",
                "00",
                "b/1_DSC00007.JPG",
            ),
            (
                "b/{seq}_{name}",
                "DSC00007.ARW",
                "00",
                "00",
                "b/1_DSC00007.ARW",
            ),
        ] {
            // Each by a session of its own, as after a restart.
            let file = [shot(name, second, fraction)];
            let landed = land_shot(folder, template, &file, "", &mut 1, &Mutex::default(), None);
            assert_eq!(landed.unwrap(), [folder.join(expected)]);
        }
    }

    /// A session reads a photo of the folder once until it changes, and a RAW of a burst joins its
    /// own JPEG alone all the same.
    #[test]
    fn a_session_reads_a_photo_again_only_once_it_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        let (mut next, seen) = (1, Mutex::default());
        let mut land = |name, fraction, expected: &str| {
            let file = [shot(name, "00", fraction)];
            let landed = land_shot(folder, "{seq:3}", &file, "", &mut next, &seen, None);
            assert_eq!(landed.unwrap(), [folder.join(expected)]);
        };
        land("DSC00001.JPG", "100", "001.JPG");
        land("DSC00002.JPG", "200", "002.JPG");
        land("DSC00003.JPG", "300", "003.JPG");
        // Only what was read of it before still tells its shot.
        refill(&folder.join("001.JPG"), 0);
        land("DSC00001.ARW", "100", "001.ARW");
        // Another photo in the place of the second, as from another program.
        let (_, Held::Bytes(other)) = shot("DSC00004.JPG", "00", "400") else {
            unreachable!()
        };
        std::fs::remove_file(folder.join("002.JPG")).unwrap();
        std::fs::write(folder.join("002.JPG"), other).unwrap();
        land("DSC00002.ARW", "200", "004.ARW");
        land("DSC00004.ARW", "400", "002.ARW");
        land("DSC00003.ARW", "300", "003.ARW");
    }

    /// A CR3, which rawler reads, joins its own JPEG of a burst, or has it join, under names that
    /// are not the camera's.
    #[test]
    fn a_cr3_and_its_jpeg_that_come_apart_land_together() {
        let tmp = tempfile::tempdir().unwrap();
        let jpeg = |name, fraction| shot_by("Canon EOS R6", name, "56", fraction);
        let bytes = crate::testing::cr3("2025:08:03 06:43:56");
        let cr3 = || ("IMG_0002.CR3".to_string(), Held::Bytes(bytes.clone()));
        for (folder, files) in [
            (
                "late",
                [
                    jpeg("IMG_0001.JPG", "10"),
                    jpeg("IMG_0002.JPG", "25"),
                    cr3(),
                ],
            ),
            (
                "first",
                [
                    jpeg("IMG_0001.JPG", "10"),
                    cr3(),
                    jpeg("IMG_0002.JPG", "25"),
                ],
            ),
        ] {
            let folder = tmp.path().join(folder);
            std::fs::create_dir(&folder).unwrap();
            for file in files {
                let seen = Mutex::default();
                land_shot(&folder, "{seq:3}", &[file], "", &mut 1, &seen, None).unwrap();
            }
            assert_eq!(names(&folder), ["001.JPG", "002.CR3", "002.JPG"]);
        }
    }

    #[test]
    fn a_tethered_shot_that_fails_part_way_leaves_nothing_and_keeps_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (folder, jpeg) = (tmp.path().join("shots"), tmp.path().join("upload"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&jpeg, "jpeg").unwrap();
        // The JPEG lands first, and the RAW, gone, then fails.
        let pair = [
            ("DSC00001.JPG".to_string(), Held::File(jpeg.clone())),
            (
                "DSC00001.ARW".to_string(),
                Held::File(tmp.path().join("gone")),
            ),
        ];
        let land = |folder: &Path, pair: &[_]| {
            land_shot(folder, "{name}", pair, "", &mut 1, &Mutex::default(), None)
        };
        assert!(matches!(land(&folder, &pair), Err(Error::NotFound(_))));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        assert_eq!(std::fs::read(&jpeg).unwrap(), b"jpeg");
        // A folder that is gone, as on a drive unplugged, is not made afresh.
        std::fs::remove_dir(&folder).unwrap();
        assert!(matches!(land(&folder, &pair[..1]), Err(Error::NotFound(_))));
        assert!(!folder.exists() && jpeg.exists());
    }

    /// The camera's copy of one shot `width` pixels wide and two thirds of that high, a gradient.
    fn sized(width: u32) -> Vec<u8> {
        let height = width * 2 / 3;
        let pixels = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, 128])
        });
        crate::testing::camera_jpeg(&pixels, "123")
    }

    /// The Trash of a folder of shots, `trashed` beside it.
    fn trash(path: &Path) -> bool {
        let trashed = path.parent().unwrap().with_file_name("trashed");
        std::fs::create_dir_all(&trashed).unwrap();
        std::fs::rename(path, trashed.join(path.file_name().unwrap())).is_ok()
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = (std::fs::read_dir(folder).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_original_takes_its_small_copys_place_and_sidecar_with_its_raw_beside() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("shots");
        std::fs::create_dir(&folder).unwrap();
        let (small, original) = (sized(48), sized(192));
        std::fs::write(folder.join("DSC09192.JPG"), &small).unwrap();
        std::fs::write(folder.join("DSC09192.JPG.xmp"), "rated").unwrap();
        let upload = folder.join(".violetear-ftp-1-DSC09192.JPG");
        std::fs::write(&upload, &original).unwrap();
        let pair = [
            ("DSC09192.JPG".to_string(), Held::File(upload.clone())),
            ("DSC09192.ARW".to_string(), Held::Bytes(b"raw".to_vec())),
        ];
        let land = |template, trash| {
            land_shot(
                &folder,
                template,
                &pair,
                "",
                &mut 1,
                &Mutex::default(),
                trash,
            )
        };
        let landed = land("{name}", Some(trash)).unwrap();
        let (jpg, arw) = (folder.join("DSC09192.JPG"), folder.join("DSC09192.ARW"));
        assert_eq!(landed, [jpg.clone(), arw]);
        let read = |path: &Path| std::fs::read(path).unwrap();
        assert_eq!(read(&jpg), original);
        assert_eq!(read(&tmp.path().join("trashed/DSC09192.JPG")), small);
        let kept = ["DSC09192.ARW", "DSC09192.JPG", "DSC09192.JPG.xmp"];
        assert_eq!(names(&folder), kept);
        assert_eq!(read(&folder.join("DSC09192.JPG.xmp")), b"rated");
    }

    #[test]
    fn a_small_copy_stays_where_the_trash_refuses_it_or_it_was_saved_over() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("shots");
        std::fs::create_dir(&folder).unwrap();
        let (small, original) = (sized(48), sized(192));
        let at = folder.join("DSC09192.JPG");
        std::fs::write(&at, &small).unwrap();
        let land = |template, held, trash| {
            let shot = [("DSC09192.JPG".to_string(), held)];
            land_shot(
                &folder,
                template,
                &shot,
                "",
                &mut 1,
                &Mutex::default(),
                trash,
            )
        };
        let refused = land(
            "{name}",
            Held::Bytes(original.clone()),
            Some(|_: &Path| false),
        );
        assert_eq!(refused.unwrap(), [folder.join("DSC09192-1.JPG")]);
        std::fs::remove_file(folder.join("DSC09192-1.JPG")).unwrap();
        // The larger there already lets the small one go, and a RAW of the shot lands beside it.
        std::fs::write(&at, &original).unwrap();
        let again = land("{name}", Held::Bytes(small.clone()), Some(trash));
        assert_eq!(again.unwrap(), Vec::<PathBuf>::new());
        assert_eq!(names(&folder), ["DSC09192.JPG"]);
        // Saved over in violetear, as without its thumbnail and with a profile, it is no camera's.
        std::fs::write(&at, &small).unwrap();
        let opts = crate::export::ExportOptions {
            overwrite: true,
            ..Default::default()
        };
        crate::export::export(&at, &Default::default(), &at, &opts).unwrap();
        let edited = std::fs::read(&at).unwrap();
        let beside = land("{name}", Held::Bytes(original.clone()), Some(trash));
        assert_eq!(beside.unwrap(), [folder.join("DSC09192-1.JPG")]);
        assert_eq!(std::fs::read(&at).unwrap(), edited);
        // A template that renames tells the shot by its fraction of a second.
        let renamed = folder.join("trip_001.JPG");
        std::fs::write(&renamed, &small).unwrap();
        let taken = land("trip_{seq:3}", Held::Bytes(original.clone()), Some(trash));
        assert_eq!(taken.unwrap(), [renamed.as_path()]);
        assert_eq!(std::fs::read(&renamed).unwrap(), original);
    }

    #[test]
    fn a_landing_cut_short_is_put_back_or_finished_by_the_next() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("shots");
        std::fs::create_dir(&folder).unwrap();
        let (small, original) = (sized(48), sized(192));
        let at = folder.join("DSC09192.JPG");
        std::fs::write(&at, &small).unwrap();
        let upload = folder.join(".violetear-ftp-1-DSC09192.JPG");
        std::fs::write(&upload, &original).unwrap();
        // Its RAW, gone, fails after the small copy went to the Trash, which puts that back.
        let pair = [
            ("DSC09192.JPG".to_string(), Held::File(upload.clone())),
            (
                "DSC09192.ARW".to_string(),
                Held::File(tmp.path().join("gone")),
            ),
        ];
        let failed = land_shot(
            &folder,
            "{name}",
            &pair,
            "",
            &mut 1,
            &Mutex::default(),
            Some(trash),
        );
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&at).unwrap(), small);
        assert_eq!(std::fs::read(&upload).unwrap(), original);
        // A crash after the Trash took it leaves its copy, which the next landing finishes from.
        std::fs::rename(&at, folder.join(format!("{SMALL}DSC09192.JPG"))).unwrap();
        let file = [("DSC09192.JPG".to_string(), Held::File(upload))];
        let landed = land_shot(
            &folder,
            "{name}",
            &file,
            "",
            &mut 1,
            &Mutex::default(),
            None,
        );
        assert_eq!(landed.unwrap(), [at.as_path()]);
        assert_eq!(std::fs::read(&at).unwrap(), original);
        assert_eq!(names(&folder), ["DSC09192.JPG"]);
    }
}
