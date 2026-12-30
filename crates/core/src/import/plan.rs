//! An import's plan: what the source holds, read once ([`Scan`]), and where a template takes each
//! photo of it, by what the folders it goes into hold ([`Folders`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::fs::Etag;
use crate::photo::{Exif, Kind, Photo};
use crate::rename::{Fields, Group, Listings, Template, ext, groups, stem};
use crate::{Error, Library, Query, Result, exif, sidecar};

/// How much of a file [`Folders::same`] compares before reading it whole.
const HEAD: u64 = 64 * 1024;

/// What was read of files, each with the etag it was read at, so none is read again until it
/// changes.
#[derive(Debug, Default)]
pub struct Seen {
    /// The hash of each file compared, of its head or of it whole.
    hashes: HashMap<(PathBuf, bool), (Etag, blake3::Hash)>,
    /// The EXIF of each photo a tethered shot may belong to.
    exif: HashMap<PathBuf, (Etag, Exif)>,
}

/// What an import does with each photo of its source, which [`run`](super::run) carries out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// The library's root, which every destination is in.
    pub library: PathBuf,
    /// Every photo of the source in capture order, partners side by side.
    pub files: Vec<Item>,
    /// How many photos are copied under the template's name.
    pub copies: usize,
    /// How many are copied with a suffix.
    pub suffixed: usize,
    /// How many the library holds already, or the plan copies from elsewhere in the source.
    pub duplicates: usize,
    /// What the copies take, their sidecars left out.
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub source: PathBuf,
    /// Where the copy goes, or for a duplicate the file in the library, or the copy the plan
    /// makes of its twin, that has its content.
    pub dest: PathBuf,
    pub action: Action,
    /// The source's sidecar, copied beside the destination under its name.
    pub sidecar: Option<PathBuf>,
    /// A RAW source's Lightroom sidecar, copied beside the destination under its stem.
    pub lightroom: Option<PathBuf>,
    /// The source's size, its sidecars left out.
    pub size: u64,
}

impl Item {
    /// Each sidecar the photo carries with where it goes.
    pub fn sidecars(&self) -> Vec<(&Path, PathBuf)> {
        let ours = (self.sidecar.iter()).map(|xmp| (xmp.as_path(), sidecar::path_for(&self.dest)));
        let lightroom = (self.lightroom.iter()).map(|xmp| {
            let ext = xmp.extension().unwrap_or_default();
            (xmp.as_path(), self.dest.with_extension(ext))
        });
        ours.chain(lightroom).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Copied under the name the template makes.
    Copy,
    /// Copied with `-1`, `-2` … before the extension, since another file holds the name.
    Suffixed,
    /// Skipped, since a file in its destination folder has the same content, or the plan copies
    /// its twin.
    Duplicate,
}

/// Plan importing every photo under `source` into the library at `library`, named by `template`,
/// as [`Scan::plan`] does.
pub fn plan(source: &Path, library: &Path, template: &str) -> Result<Plan> {
    Scan::read(source)?.plan(library, template)
}

/// A file in a folder of a library elsewhere, as [`Scan::plan_elsewhere`] looks at it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct There {
    /// Its path from the library's root.
    pub rel: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// A photo's capture time, camera and fraction of the second, where they are known of the file
    /// as it is.
    shot: Option<Shot>,
}

/// A photo's capture time, camera and fraction of the second.
type Shot = (NaiveDateTime, String, Option<String>);

fn shot(exif: &Exif) -> Option<Shot> {
    Some((exif.taken?, exif.model.clone(), exif.fraction.clone()))
}

impl There {
    /// The file at `rel` as a listing has it, `row` being the index's of the photo there and `read`
    /// reading the EXIF of one the index does not know as it is.
    pub fn new<E>(
        rel: String,
        size: u64,
        mtime_ns: i64,
        row: Option<&Photo>,
        read: impl FnOnce(&str) -> std::result::Result<Option<Exif>, E>,
    ) -> std::result::Result<There, E> {
        let shot = match row.filter(|row| (row.size, row.mtime_ns) == (size, mtime_ns)) {
            Some(row) => shot(&row.exif),
            None => read(&rel)?.as_ref().and_then(shot),
        };
        Ok(There {
            rel,
            size,
            mtime_ns,
            shot,
        })
    }
}

/// The files in the folder `folder` of `library`, as the plan of an import from another machine
/// looks at them, none for one not made yet. A photo the index does not know as it is, as one that
/// landed a moment ago, has its EXIF read.
pub fn listed(library: &Library, folder: &str) -> Result<Vec<There>> {
    let rows = library.photos(folder, &Query::default())?;
    let rows: HashMap<&str, &Photo> = rows.iter().map(|row| (row.rel.as_str(), row)).collect();
    let dir = library.root().join(folder);
    let failed = |e| Error::io(dir.display(), e);
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(failed)?,
    };
    let mut there = Vec::new();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        // One gone since the listing is not there to collide with.
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = match folder {
            "" => name,
            folder => format!("{folder}/{name}"),
        };
        let (etag, row) = (Etag::from_meta(&meta), rows.get(rel.as_str()).copied());
        let read = |_: &str| {
            let photo = Some(entry.path()).filter(|path| Kind::of(path).is_some());
            Ok::<_, Error>(photo.and_then(|path| exif::read(&path).ok()))
        };
        there.push(There::new(rel, etag.size, etag.mtime_ns, row, read)?);
    }
    Ok(there)
}

/// The photos of a source, grouped with their partners in capture order with what a template
/// names for each, read once so that a plan for another template walks and reads nothing again.
#[derive(Debug, Default)]
pub struct Scan {
    groups: Vec<Group>,
    sizes: HashMap<PathBuf, u64>,
    /// Each photo's sidecar and Lightroom's, where they are there and belong to it.
    sidecars: HashMap<PathBuf, (Option<PathBuf>, Option<PathBuf>)>,
    /// What a plan read of the files it compared, so a plan for another template reads again only a
    /// file that changed since.
    seen: Mutex<Seen>,
}

impl Scan {
    /// Every photo under `source` with its size, its sidecars, and the EXIF its template fields
    /// come from.
    pub fn read(source: &Path) -> Result<Scan> {
        let mut sizes = HashMap::new();
        walk(source, &mut sizes)?;
        let sidecars = (sizes.keys())
            .map(|file| {
                let xmp = sidecar::path_for(file);
                let found = (xmp.is_file().then_some(xmp), sidecar::lightroom_for(file)?);
                Ok((file.clone(), found))
            })
            .collect::<Result<_>>()?;
        let groups = groups(sizes.keys().cloned().collect())?;
        Ok(Scan {
            groups,
            sizes,
            sidecars,
            seen: Mutex::default(),
        })
    }

    /// Plan importing the photos into the library at `library`, named by `template`.
    ///
    /// Partners, the files of one folder that share a stem, get one name and one suffix, and
    /// sidecars go with their photo, Lightroom's under the RAW's new stem. A photo is skipped as a
    /// duplicate where a file in its destination folder has the same size and content, or where
    /// the plan copies one of the same size, capture time and content already, but only along
    /// with every partner and where they lie together already, so a pair always lands as one. A
    /// destination held by another file, by its name or its sidecars', or whose stem another photo
    /// holds or the plan gives another, takes the first suffix that frees every partner's.
    pub fn plan(&self, library: &Path, template: &str) -> Result<Plan> {
        let folders = Folders::new(&self.seen);
        self.plan_in(library, &Template::parse(template)?, folders)
    }

    /// Whether a photo of the source is `size` bytes long, as one that arrived is where it lies.
    pub fn has_size(&self, size: u64) -> bool {
        self.sizes.values().any(|&s| s == size)
    }

    /// The folders `template` files the photos in, for the library elsewhere that
    /// [`plan_elsewhere`](Self::plan_elsewhere) plans into to list.
    pub fn folders(&self, template: &str) -> Result<Vec<String>> {
        let template = Template::parse(template)?;
        let mut folders = BTreeSet::new();
        for group in &self.groups {
            for file in &group.files {
                let rel = template.render(&group.fields, &ext(file), 0)?;
                folders.insert(rel.rsplit_once('/').map_or("", |(dir, _)| dir).to_string());
            }
        }
        Ok(folders.into_iter().collect())
    }

    /// [`plan`](Self::plan) into a library elsewhere, whose [`folders`](Self::folders) for
    /// `template` hold `there`, each destination a path from its root.
    ///
    /// No photo there is read whole, so one is a duplicate only where the file under its own name
    /// has its size and its capture time and camera, or its mtime, which an import keeps, and the same
    /// fraction of its second. Any other is copied, since a double is better than a lost photo.
    pub fn plan_elsewhere(&self, template: &str, there: Vec<There>) -> Result<Plan> {
        let mut listed: HashMap<PathBuf, HashMap<String, u64>> = (self.folders(template)?)
            .into_iter()
            .map(|dir| (dir.into(), HashMap::new()))
            .collect();
        let mut held = HashMap::new();
        for file in there {
            let path = PathBuf::from(&file.rel);
            if let (Some(dir), Some(name)) = (path.parent(), path.file_name()) {
                let names = listed.entry(dir.to_path_buf()).or_default();
                names.insert(name.to_string_lossy().into_owned(), file.size);
            }
            held.insert(path, file);
        }
        let folders = Folders {
            listed: Listings::of(listed),
            there: Some(held),
            ..Folders::new(&self.seen)
        };
        self.plan_in(Path::new(""), &Template::parse(template)?, folders)
    }

    fn plan_in(&self, library: &Path, template: &Template, mut folders: Folders) -> Result<Plan> {
        let sizes = &self.sizes;
        let mut plan = Plan {
            library: library.to_path_buf(),
            ..Plan::default()
        };
        // Each copy planned so far by its size and capture time, with where it goes.
        let mut copies: HashMap<_, Vec<(&Path, PathBuf)>> = HashMap::new();
        for group in &self.groups {
            let key = |i: usize| (sizes[&group.files[i]], group.fields.taken);
            let mut suffix = 0;
            let dests = loop {
                let dests = (group.files.iter())
                    .map(|f| Ok(library.join(template.render(&group.fields, &ext(f), suffix)?)))
                    .collect::<Result<Vec<_>>>()?;
                if folders.fit(group, &dests, sizes)? {
                    break dests;
                }
                suffix += 1;
            };
            // Where the library holds each photo already, or the plan copies its twin from
            // elsewhere in the source, as from two of a card's folders.
            let mut held = Vec::new();
            for (i, (file, dest)) in group.files.iter().zip(&dests).enumerate() {
                let same = |folders: &Folders, there: &Path| {
                    folders.holds(file, there, dest, &group.fields)
                };
                let found = match folders.copy_of(sizes[file], dest, same)? {
                    Some(found) => Some(found),
                    None => (copies.get(&key(i)).into_iter().flatten())
                        .find(|(twin, _)| folders.same(file, twin).unwrap_or(false))
                        .map(|(_, dest)| dest.clone()),
                };
                held.push(found);
            }
            let mut places = held.iter().flatten().map(|h| h.with_extension(""));
            let first = places.next();
            let together = held.iter().all(Option::is_some) && places.all(|p| Some(p) == first);
            for ((i, (file, dest)), held) in group.files.iter().zip(dests).enumerate().zip(held) {
                let size = sizes[file];
                // A photo held elsewhere is copied beside its partners all the same.
                let held = held.filter(|held| together || *held == dest);
                let (action, dest) = match held {
                    Some(held) => {
                        plan.duplicates += 1;
                        (folders.stands.entry(held.clone())).or_insert_with(|| file.clone());
                        (Action::Duplicate, held)
                    }
                    None if suffix > 0 => {
                        plan.suffixed += 1;
                        (Action::Suffixed, dest)
                    }
                    None => {
                        plan.copies += 1;
                        (Action::Copy, dest)
                    }
                };
                let (sidecar, lightroom) = self.sidecars[file].clone();
                let item = Item {
                    source: file.clone(),
                    dest,
                    action,
                    sidecar,
                    lightroom,
                    size,
                };
                if action != Action::Duplicate {
                    plan.bytes += size;
                    (copies.entry(key(i)).or_default()).push((file, item.dest.clone()));
                    folders.claimed.insert(item.dest.clone());
                    folders.stems.insert(item.dest.with_extension(""));
                    // Two RAWs of one stem from two folders would share Lightroom's.
                    folders
                        .claimed
                        .extend(item.sidecars().into_iter().map(|(_, to)| to));
                }
                plan.files.push(item);
            }
        }
        Ok(plan)
    }
}

/// Every photo under `dir` with its size, leaving out links and hidden entries, among them the
/// `._IMG_0001.JPG` a Mac leaves on a card.
fn walk(dir: &Path, photos: &mut HashMap<PathBuf, u64>) -> Result<()> {
    let failed = |e| Error::io(dir.display(), e);
    for entry in std::fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        // Not followed through a link.
        let meta = entry.metadata().map_err(failed)?;
        let path = entry.path();
        if meta.is_dir() {
            walk(&path, photos)?;
        } else if meta.is_file() && Kind::of(&path).is_some() {
            photos.insert(path, meta.len());
        }
    }
    Ok(())
}

/// Whether a new file can take `dest`, its partners going to `dests`: nothing holds its name or its
/// sidecars', a RAW's Lightroom one included, `claimed` holds none of them, and no photo of its
/// folder but those at `dests` shares its stem, which would stack the two.
pub(super) fn name_free(
    listed: &mut Listings,
    dest: &Path,
    dests: &[PathBuf],
    claimed: &HashSet<PathBuf>,
) -> Result<bool> {
    let mut names = sidecar::lightroom_paths(dest);
    names.extend([dest.to_path_buf(), sidecar::path_for(dest)]);
    for name in &names {
        if claimed.contains(name) || listed.size_at(name)?.is_some() {
            return Ok(false);
        }
    }
    let dir = dest.parent().unwrap_or(dest);
    let photos = listed.listing(dir)?.keys().map(|name| dir.join(name));
    let mut alike = photos.filter(|p| Kind::of(p).is_some() && stem(p) == stem(dest));
    Ok(!alike.any(|p| !dests.contains(&p)))
}

/// The destination folders a plan looks into, each listed once, and the files it compared.
pub(super) struct Folders<'a> {
    pub(super) listed: Listings<'static>,
    /// The destinations the plan's copies and their sidecars take.
    claimed: HashSet<PathBuf>,
    /// The stems the plan's copies take, each a path without its extension.
    stems: HashSet<PathBuf>,
    /// What was read before, which outlives the plan.
    seen: &'a Mutex<Seen>,
    /// The files of a library elsewhere by their paths, `None` for one here, whose files are read.
    there: Option<HashMap<PathBuf, There>>,
    /// The photo of the source each of the plan's duplicates stands for, by where it lies.
    stands: HashMap<PathBuf, PathBuf>,
}

impl<'a> Folders<'a> {
    pub(super) fn new(seen: &'a Mutex<Seen>) -> Folders<'a> {
        Folders {
            listed: Listings::default(),
            claimed: HashSet::new(),
            stems: HashSet::new(),
            seen,
            there: None,
            stands: HashMap::new(),
        }
    }

    /// Whether each file of `group` can go to its destination in `dests`, which it can where nothing
    /// holds the name or its sidecars', a RAW's Lightroom one included, and no photo but those at
    /// `dests` or of another copy holds its stem, or where the name holds a file of the same
    /// content.
    fn fit(
        &mut self,
        group: &Group,
        dests: &[PathBuf],
        sizes: &HashMap<PathBuf, u64>,
    ) -> Result<bool> {
        for (file, dest) in group.files.iter().zip(dests) {
            let fits = match self.listed.size_at(dest)? {
                Some(size) => size == sizes[file] && self.holds(file, dest, dest, &group.fields)?,
                None => {
                    !self.stems.contains(&dest.with_extension(""))
                        && name_free(&mut self.listed, dest, dests, &self.claimed)?
                }
            };
            if !fits {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The file in `dest`'s folder of `size` bytes that `same` says is the same photo, `dest` itself
    /// looked at first.
    pub(super) fn copy_of(
        &mut self,
        size: u64,
        dest: &Path,
        same: impl Fn(&Self, &Path) -> Result<bool>,
    ) -> Result<Option<PathBuf>> {
        let dir = dest.parent().unwrap_or(dest);
        let mut same_size: Vec<PathBuf> = (self.listed.listing(dir)?.iter())
            // A hidden file is no photo of the library's, as an upload that has not landed yet.
            .filter(|&(name, &s)| s == size && !name.starts_with('.'))
            .map(|(name, _)| dir.join(name))
            .collect();
        same_size.sort_by_key(|path| path != dest);
        for held in same_size {
            if same(self, &held)? {
                return Ok(Some(held));
            }
        }
        Ok(None)
    }

    /// Whether `held`, a file of the size of `file` in the folder of its destination `dest`, is the
    /// same photo: by its content here, and elsewhere by what is known of the one at `dest`, which
    /// stands for one photo of the source and its twins, never for the next shot of a burst. The
    /// fraction of its second tells a shot from another one that arrived and has left the source
    /// since, though the camera gave them one mtime.
    fn holds(&self, file: &Path, held: &Path, dest: &Path, fields: &Fields) -> Result<bool> {
        let Some(there) = &self.there else {
            return self.same(file, held);
        };
        let Some(there) = there.get(held).filter(|_| held == dest) else {
            return Ok(false);
        };
        if let Some(twin) = self.stands.get(held) {
            return self.same(file, twin);
        }
        if let Some((taken, _, fraction)) = &there.shot
            && (taken, fraction) != (&fields.taken, &fields.fraction)
        {
            // A pair goes by its JPEG's fields, while its RAW may tell its shot otherwise.
            let own = self.exif(file)?;
            if own.fraction != *fraction || (fraction.is_some() && own.taken != Some(*taken)) {
                return Ok(false);
            }
        }
        // A server may keep whole seconds alone.
        let second = |mtime_ns: i64| mtime_ns.div_euclid(1_000_000_000);
        let shot = |(taken, camera, _): &Shot| (taken, camera) == (&fields.taken, &fields.camera);
        Ok(there.shot.as_ref().is_some_and(shot)
            || second(there.mtime_ns) == second(Etag::of(file)?.mtime_ns))
    }

    /// Whether `held` has the content of `file`, which a folder or a file that does not read has
    /// not. Their heads are compared first, so the shots of a burst of uncompressed RAWs, of one
    /// size and second, are told apart without being read whole.
    pub(super) fn same(&self, file: &Path, held: &Path) -> Result<bool> {
        for whole in [false, true] {
            let hash = self.hash(file, whole)?;
            if self.hash(held, whole).ok() != Some(hash) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The blake3 hash of the file at `path`, or of its first [`HEAD`] bytes unless `whole`, read
    /// again only once its etag changes.
    fn hash(&self, path: &Path, whole: bool) -> Result<blake3::Hash> {
        let etag = Etag::of(path)?;
        // One plan runs at a time, so the lock is held while a file is read.
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (path.to_path_buf(), whole);
        if let Some(&(at, hash)) = seen.hashes.get(&key)
            && at == etag
        {
            return Ok(hash);
        }
        let hash = match whole {
            true => crate::similar::content(path)?,
            false => {
                let mut head = Vec::new();
                let file = std::fs::File::open(path).map_err(|e| Error::io(path.display(), e))?;
                (file.take(HEAD).read_to_end(&mut head))
                    .map_err(|e| Error::io(path.display(), e))?;
                blake3::hash(&head)
            }
        };
        seen.hashes.insert(key, (etag, hash));
        Ok(hash)
    }

    /// The EXIF of the photo at `path`, read again only once its etag changes.
    pub(super) fn exif(&self, path: &Path) -> Result<Exif> {
        let etag = Etag::of(path)?;
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, exif)) = seen.exif.get(path)
            && *at == etag
        {
            return Ok(exif.clone());
        }
        let exif = exif::read(path)?;
        (seen.exif).insert(path.to_path_buf(), (etag, exif.clone()));
        Ok(exif)
    }
}

#[cfg(test)]
mod tests {
    use super::super::shot::tests::shot;
    use super::super::tests::{TEMPLATE, at, card, empty, put, refill};
    use super::super::{Held, run_by};
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::SystemTime;

    /// The files under `library`'s day folder as a server lists them, with `row`'s rows.
    fn listed(library: &Path, row: impl Fn(&Path) -> Option<Photo>) -> Vec<There> {
        let day = library.join("2025/2025-08-03");
        (std::fs::read_dir(day).unwrap())
            .map(|entry| {
                let path = entry.unwrap().path();
                let etag = Etag::of(&path).unwrap();
                let rel = path.strip_prefix(library).unwrap().display().to_string();
                let unread = |_: &str| Ok::<_, Error>(None);
                There::new(rel, etag.size, etag.mtime_ns, row(&path).as_ref(), unread).unwrap()
            })
            .collect()
    }

    /// Elsewhere a photo is a duplicate where one lies under its name in its size and mtime, or in
    /// its capture time once the index read it, and one held under another name is copied.
    #[test]
    fn a_plan_elsewhere_goes_by_the_listing_and_a_second_skips_what_arrived() {
        let (_tmp, dcim, library, day) = card();
        let scan = Scan::read(&dcim).unwrap();
        assert_eq!(scan.folders(TEMPLATE).unwrap(), ["2025/2025-08-03"]);
        let plan = |row: &dyn Fn(&Path) -> Option<Photo>| {
            scan.plan_elsewhere(TEMPLATE, listed(&library, row))
                .unwrap()
        };
        let first = plan(&|_| None);
        let gone: Vec<_> = (first.files.iter())
            .map(|item| {
                let name = item.dest.strip_prefix("2025/2025-08-03").unwrap();
                (name.to_str().unwrap(), item.action)
            })
            .collect();
        assert_eq!(
            gone,
            [
                ("IMG_0001.JPG", Action::Copy),
                ("IMG_0001.CR3", Action::Copy),
                ("IMG_0001-1.JPG", Action::Suffixed),
                ("IMG_0002.JPG", Action::Duplicate),
                ("IMG_0003-1.JPG", Action::Suffixed),
                // The library holds it as `kept.jpg`, which only its bytes would tell.
                ("IMG_0004.JPG", Action::Copy),
            ]
        );

        // One that fails says why, and the others arrive.
        let send = |item: &Item, copied: &mut dyn FnMut(u64) -> bool| {
            if item.dest.ends_with("IMG_0004.JPG") {
                return Err(Error::Io("the link broke off".into()));
            }
            crate::fs::copy_new(&item.source, &library.join(&item.dest), copied)
        };
        let report = run_by(&first, send, |_, _| {}, &AtomicBool::new(false));
        assert_eq!((report.copied, report.failed.len()), (4, 1));
        let second = plan(&|_| None);
        assert_eq!(
            (second.copies, second.suffixed, second.duplicates),
            (1, 0, 5)
        );

        // A server that keeps no mtime leaves the capture time to tell, once the index read it.
        let jpeg = day.join("IMG_0001-1.JPG");
        std::fs::copy(dcim.join("100CANON/IMG_0001.JPG"), &jpeg).unwrap();
        for file in std::fs::read_dir(&day).unwrap() {
            let file = std::fs::File::open(file.unwrap().path()).unwrap();
            file.set_modified(SystemTime::now()).unwrap();
        }
        let _ = std::fs::remove_file(dcim.join("100CANON/IMG_0001.CR3"));
        let scan = Scan::read(&dcim.join("100CANON")).unwrap();
        let read = |path: &Path| {
            let etag = Etag::of(path).ok()?;
            Some(Photo {
                rel: String::new(),
                kind: Kind::Image,
                size: etag.size,
                mtime_ns: etag.mtime_ns,
                exif: exif::read(path).ok()?,
                meta: Default::default(),
            })
        };
        let plan = scan
            .plan_elsewhere(TEMPLATE, listed(&library, read))
            .unwrap();
        assert_eq!(plan.files[0].action, Action::Duplicate);
        assert_eq!(
            plan.files[0].dest,
            Path::new("2025/2025-08-03/IMG_0001.JPG")
        );
        assert_eq!(plan.duplicates, 1);
    }

    /// Of two shots of one second and size under a template without the name, one that arrived
    /// stands for itself and its twin on the card, never for the other.
    #[test]
    fn a_shot_of_a_burst_that_never_arrived_elsewhere_is_no_duplicate_of_the_one_that_did() {
        let tmp = tempfile::tempdir().unwrap();
        for (name, bytes) in [("1.NEF", "one"), ("2.NEF", "two"), ("3.NEF", "one")] {
            put(tmp.path(), name, bytes, "2025-08-03 08:00:00");
        }
        let scan = Scan::read(tmp.path()).unwrap();
        let mtime_ns = Etag::of(&tmp.path().join("1.NEF")).unwrap().mtime_ns;
        let there = |rel: &str| {
            There::new(rel.into(), 3, mtime_ns, None, |_| Ok::<_, Error>(None)).unwrap()
        };
        let plan = |there| {
            let plan = scan.plan_elsewhere("{year}-{month}", there).unwrap();
            let files = plan.files.into_iter();
            files
                .map(|i| (i.dest.display().to_string(), i.action))
                .collect::<Vec<_>>()
        };
        let one = ("2025-08.NEF".to_string(), Action::Duplicate);
        let two = |action| ("2025-08-1.NEF".to_string(), action);
        assert_eq!(
            plan(vec![there("2025-08.NEF")]),
            [one.clone(), two(Action::Suffixed), one.clone()]
        );
        assert_eq!(
            plan(vec![there("2025-08.NEF"), there("2025-08-1.NEF")]),
            [one.clone(), two(Action::Duplicate), one]
        );
    }

    /// The shot `name` of that fraction of a second in `dir`, with one mtime for all, and its size.
    fn file(dir: &Path, name: &str, fraction: &str) -> usize {
        let (_, Held::Bytes(bytes)) = shot(name, "56", fraction) else {
            unreachable!()
        };
        std::fs::write(dir.join(name), &bytes).unwrap();
        let file = std::fs::File::options().write(true).open(dir.join(name));
        (file.unwrap().set_modified(at("2025-08-03 06:43:58"))).unwrap();
        bytes.len()
    }

    /// Three RAWs of a burst, alike in second, size and mtime, under a template without the name. A
    /// shot that arrived is skipped, whether the index there has read it or the file landed since,
    /// and each of the others is sent though the one that arrived has left the card.
    #[test]
    fn a_shot_of_a_burst_is_no_duplicate_of_one_that_arrived_and_left_the_card() {
        let (tmp, card, root) = empty();
        let day = root.join("2025-08");
        std::fs::create_dir(&day).unwrap();
        let template = "{year}-{month}/{hour}{minute}{second}";
        // One taken right on its second tells no fraction, and the others of its burst tell theirs.
        for (indexed, first) in [(true, "100"), (false, "100"), (true, "000")] {
            let burst = [("1.ARW", first), ("2.ARW", "200"), ("3.ARW", "300")];
            let cache = tmp.path().join(format!("cache-{indexed}-{first}"));
            let _ = std::fs::remove_file(day.join("064356.ARW"));
            let unread = Library::open_once_at(&root, &cache).unwrap();
            let size = file(&day, "1.ARW", first);
            std::fs::rename(day.join("1.ARW"), day.join("064356.ARW")).unwrap();
            let library = match indexed {
                true => Library::open_once_at(&root, &cache).unwrap(),
                false => unread,
            };
            assert_eq!(
                library.photos("2025-08", &Query::default()).unwrap().len(),
                usize::from(indexed)
            );
            for (name, fraction) in burst {
                assert_eq!(file(&card, name, fraction), size);
                let scan = Scan::read(&card).unwrap();
                let there = super::listed(&library, "2025-08").unwrap();
                let plan = scan.plan_elsewhere(template, there).unwrap();
                let gone = (plan.files[0].action, plan.files[0].dest.to_str().unwrap());
                let expected = match name {
                    "1.ARW" => (Action::Duplicate, "2025-08/064356.ARW"),
                    _ => (Action::Suffixed, "2025-08/064356-1.ARW"),
                };
                assert_eq!(gone, expected, "{name}, indexed {indexed}, {first}");
                std::fs::remove_file(card.join(name)).unwrap();
            }
        }
    }

    /// A pair goes by its JPEG's fields, while its RAW may tell another fraction, as a phone's does.
    #[test]
    fn a_raw_that_tells_another_fraction_than_its_jpeg_is_a_duplicate_once_it_arrived() {
        let (tmp, card, root) = empty();
        for dir in [&card, &root] {
            file(dir, "1.JPG", "100");
            file(dir, "1.ARW", "200");
        }
        let library = Library::open_once_at(&root, &tmp.path().join("cache")).unwrap();
        let there = super::listed(&library, "").unwrap();
        let plan = (Scan::read(&card).unwrap().plan_elsewhere("{name}", there)).unwrap();
        let actions: Vec<_> = plan.files.iter().map(|file| file.action).collect();
        assert_eq!(actions, [Action::Duplicate; 2]);
    }

    #[test]
    fn a_plan_keeps_pairs_together_skips_duplicates_and_suffixes_collisions() {
        let (_tmp, dcim, library, day) = card();
        let plan = plan(&dcim, &library, TEMPLATE).unwrap();
        let card = dcim.join("100CANON");
        let item = |name: &str, dest: &str, action, sidecar: Option<&str>| Item {
            source: card.join(name),
            dest: day.join(dest),
            action,
            sidecar: sidecar.map(|s| card.join(s)),
            lightroom: None,
            size: std::fs::metadata(card.join(name)).unwrap().len(),
        };
        let jpeg = std::fs::metadata(card.join("IMG_0001.JPG")).unwrap().len();
        assert_eq!(
            plan,
            Plan {
                library: library.clone(),
                files: vec![
                    item(
                        "IMG_0001.JPG",
                        "IMG_0001.JPG",
                        Action::Copy,
                        Some("IMG_0001.JPG.xmp")
                    ),
                    item("IMG_0001.CR3", "IMG_0001.CR3", Action::Copy, None),
                    // Named as the pair before it, which the plan has taken.
                    Item {
                        source: dcim.join("101CANON/IMG_0001.JPG"),
                        dest: day.join("IMG_0001-1.JPG"),
                        action: Action::Suffixed,
                        sidecar: None,
                        lightroom: None,
                        size: 4,
                    },
                    item("IMG_0002.JPG", "IMG_0002.JPG", Action::Duplicate, None),
                    item("IMG_0003.JPG", "IMG_0003-1.JPG", Action::Suffixed, None),
                    item("IMG_0004.JPG", "kept.jpg", Action::Duplicate, None),
                ],
                copies: 2,
                suffixed: 2,
                duplicates: 2,
                bytes: jpeg + 3 + 4 + 5,
            }
        );

        // A scan plans for another template from the fields it read.
        let by_camera = Scan::read(&dcim).unwrap().plan(&library, "{camera}/{name}");
        let by_camera = by_camera.unwrap();
        let canon = library.join("Canon EOS R6");
        assert_eq!(by_camera.files[0].dest, canon.join("IMG_0001.JPG"));
        assert_eq!(by_camera.files[1].dest, canon.join("IMG_0001.CR3"));
        assert_eq!(by_camera.duplicates, 0);
    }

    #[test]
    fn a_plan_for_another_template_reads_nothing_read_before() {
        let (_tmp, dcim, library, day) = card();
        let scan = Scan::read(&dcim).unwrap();
        let first = scan.plan(&library, TEMPLATE).unwrap();
        // Each with bytes of its own, so one read again would tell another time or compare as
        // different.
        let dirs = [dcim.join("100CANON"), dcim.join("101CANON"), day];
        let files = dirs.iter().flat_map(|dir| std::fs::read_dir(dir).unwrap());
        for (n, file) in files.enumerate() {
            refill(&file.unwrap().path(), n as u8);
        }
        assert_eq!(scan.plan(&library, TEMPLATE).unwrap(), first);
    }

    /// A JPEG three times on a card, the third time beside a RAW the first lacks, which keeps its
    /// pair together.
    #[test]
    fn the_same_photo_twice_in_the_source_is_copied_once() {
        let (_tmp, card, library) = empty();
        let at = "2025-08-03 08:00:00";
        for folder in ["100CANON", "101CANON", "102CANON"] {
            std::fs::create_dir(card.join(folder)).unwrap();
            put(&card.join(folder), "IMG_0001.JPG", "same", at);
        }
        put(&card.join("102CANON"), "IMG_0001.CR3", "raw", at);
        let plan = plan(&card, &library, "{name}").unwrap();
        let actions = plan.files.iter().map(|i| (i.action, i.dest.clone()));
        let (first, pair) = (library.join("IMG_0001.JPG"), library.join("IMG_0001-1.JPG"));
        let expected = [
            (Action::Copy, first.clone()),
            (Action::Duplicate, first),
            (Action::Suffixed, pair.clone()),
            (Action::Suffixed, pair.with_extension("CR3")),
        ];
        assert_eq!(actions.collect::<Vec<_>>(), expected);
        assert_eq!((plan.copies, plan.suffixed, plan.duplicates), (1, 2, 1));
    }

    /// A copy never takes a stem a photo of its folder holds, as an unrelated RAW, nor one the plan
    /// gives another photo, either of which would stack the two as partners.
    #[test]
    fn a_copy_never_lands_beside_an_unrelated_photo_of_its_stem() {
        let (_tmp, card, library) = empty();
        let at = "2025-08-03 08:00:00";
        put(&card, "IMG_0001.JPG", "jpeg", at);
        std::fs::create_dir(card.join("101CANON")).unwrap();
        put(&card.join("101CANON"), "IMG_0002.NEF", "nef", at);
        put(&card, "IMG_0002.JPG", "other", "2025-08-03 09:00:00");
        put(&library, "IMG_0001.CR3", "unrelated", at);
        let plan = plan(&card, &library, "{name}").unwrap();
        let mut dests: Vec<_> = plan.files.iter().map(|i| i.dest.clone()).collect();
        dests.sort();
        let names = ["IMG_0001-1.JPG", "IMG_0002-1.JPG", "IMG_0002.NEF"];
        assert_eq!(dests, names.map(|n| library.join(n)));
    }

    /// A photo the library holds under another name is copied all the same where its partner is,
    /// so the pair lands together.
    #[test]
    fn a_duplicate_held_under_another_name_goes_along_with_its_partner() {
        let (_tmp, card, library) = empty();
        let at = "2025-08-03 08:00:00";
        put(&card, "IMG_0001.JPG", "jpeg", at);
        put(&card, "IMG_0001.CR3", "raw", at);
        put(&library, "kept.jpg", "jpeg", at);
        let plan = plan(&card, &library, "{name}").unwrap();
        let actions: Vec<_> = plan
            .files
            .iter()
            .map(|i| (i.action, i.dest.clone()))
            .collect();
        let copy = |name: &str| (Action::Copy, library.join(name));
        assert_eq!(actions, [copy("IMG_0001.JPG"), copy("IMG_0001.CR3")]);
    }

    /// A photo the card holds twice, renamed the second time, is copied once.
    #[test]
    fn a_twin_renamed_on_the_card_is_copied_once() {
        let (_tmp, card, library) = empty();
        let at = "2025-08-03 08:00:00";
        put(&card, "IMG_0001.JPG", "same", at);
        put(&card, "holiday.JPG", "same", at);
        let plan = plan(&card, &library, "{name}").unwrap();
        let actions: Vec<_> = plan.files.iter().map(|i| i.action).collect();
        assert_eq!(actions, [Action::Copy, Action::Duplicate]);
    }

    /// The scan gives Lightroom's sidecar to the RAW it names alone, not to another of its stem.
    #[test]
    fn a_scan_gives_lightrooms_sidecar_to_the_raw_it_names() {
        let (_tmp, card, library) = empty();
        put(&card, "IMG_0001.CR3", "cr3", "2025-08-03 08:00:00");
        put(&card, "IMG_0001.NEF", "nef", "2025-08-03 08:00:00");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lightroom-cr3.xmp");
        std::fs::copy(fixture, card.join("IMG_0001.xmp")).unwrap();
        let plan = Scan::read(&card).unwrap().plan(&library, "{name}").unwrap();
        let mut carried: Vec<_> = (plan.files.iter())
            .map(|i| (i.source.clone(), i.lightroom.clone()))
            .collect();
        carried.sort();
        let (cr3, nef) = (card.join("IMG_0001.CR3"), card.join("IMG_0001.NEF"));
        assert_eq!(
            carried,
            [(cr3, Some(card.join("IMG_0001.xmp"))), (nef, None)]
        );
    }
}
