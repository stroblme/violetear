//! Importing from a camera or a card into the library: a plan the window previews, then a run
//! that copies it.
//!
//! On a card the source is the mount's `DCIM`, and a camera is the folder gvfs mounts it at through
//! gphoto2. The library's watcher sees the copies land, so nothing here tells the index.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::fs::Etag;
use crate::photo::{Exif, Kind, Photo};
use crate::rename::{Fields, Group, Listings, Template, ext, groups, move_back, stem};
use crate::{Error, Library, Query, Result, exif, sidecar};

/// How many photos a run copies at once. Cameras and cards are bound by their I/O, so a few copies
/// in flight overlap one file's transfer with another's fsync and rename, while more would only
/// queue at the device. rayon's pool, a thread per core, stays free for thumbnails meanwhile.
const THREADS: usize = 4;

/// How much of a file [`Folders::same`] compares before reading it whole.
const HEAD: u64 = 64 * 1024;

/// The hash of each file compared, of its head or of it whole, with the etag it was read at.
pub type Hashes = HashMap<(PathBuf, bool), (Etag, blake3::Hash)>;

/// What an import does with each photo of its source, which [`run`] carries out.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    /// Whether each source is deleted once it and its sidecars are copied.
    pub move_files: bool,
}

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub copied: usize,
    /// Each photo whose copy failed, with why, in the plan's order. Its source stays where it was.
    pub failed: Vec<(PathBuf, Error)>,
    /// Whether the run was cancelled before every copy was made.
    pub cancelled: bool,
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
    /// A photo's capture time and camera, where the index there has read them of the file as it
    /// is.
    shot: Option<(NaiveDateTime, String)>,
}

impl There {
    /// The file at `rel` as a listing has it, `row` being the index's of the photo there.
    pub fn new(rel: String, size: u64, mtime_ns: i64, row: Option<&Photo>) -> There {
        let row = row.filter(|row| (row.size, row.mtime_ns) == (size, mtime_ns));
        let shot = row.and_then(|row| Some((row.exif.taken?, row.exif.model.clone())));
        There {
            rel,
            size,
            mtime_ns,
            shot,
        }
    }
}

/// The files in the folder `folder` of `library`, as the plan of an import from another machine
/// looks at them, none for one not made yet.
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
        there.push(There::new(rel, etag.size, etag.mtime_ns, row));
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
    /// The hash of each file a plan compared, with the etag it was read at, so a plan for another
    /// template reads again only a file that changed since.
    hashes: Mutex<Hashes>,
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
            hashes: Mutex::default(),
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
        let folders = Folders::new(&self.hashes);
        self.plan_in(library, &Template::parse(template)?, folders)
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
    /// No photo there is read, so one is a duplicate only where the file under its own name has
    /// its size and its capture time and camera, or its mtime, which an import keeps. Any other is
    /// copied, since a double is better than a lost photo.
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
            ..Folders::new(&self.hashes)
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

/// Copy what `plan` copies on a few threads ([`THREADS`]), telling `progress` how many of how
/// many bytes are done as each copy goes, until every copy is made or `cancel` is set.
///
/// A library whose root is gone, such as one on a drive since unplugged, is refused before
/// anything is copied, where the copies would otherwise make its folders afresh under the mount
/// point. Each copy never writes over a file, so a destination taken since the plan fails that
/// photo alone, and a move deletes a source only once its copy and its sidecars' are complete. A
/// duplicate stays where it is. `cancel` stops the copies in flight too, each leaving nothing.
pub fn run(
    plan: &Plan,
    opts: Options,
    progress: impl Fn(u64, u64) + Sync,
    cancel: &AtomicBool,
) -> Result<Report> {
    if !plan.library.is_dir() {
        return Err(Error::NotFound(plan.library.display().to_string()));
    }
    let copy = |item: &Item, copied: &mut dyn FnMut(u64) -> bool| copy(item, opts, copied);
    Ok(run_by(plan, copy, progress, cancel))
}

/// [`run`] of a plan whose photos `copy` copies, as one that sends them to a library elsewhere
/// does, telling the bytes of each chunk as [`crate::fs::copy_new`] tells them.
pub fn run_by(
    plan: &Plan,
    copy: impl Fn(&Item, &mut dyn FnMut(u64) -> bool) -> Result<()> + Sync,
    progress: impl Fn(u64, u64) + Sync,
    cancel: &AtomicBool,
) -> Report {
    let work: Vec<&Item> = (plan.files.iter())
        .filter(|item| item.action != Action::Duplicate)
        .collect();
    let (next, copied, bytes) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0));
    let add = |n| progress(bytes.fetch_add(n, Ordering::Relaxed) + n, plan.bytes);
    // Each failure by its place in the plan, which the copies finish out of.
    let failed = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..THREADS.min(work.len()) {
            scope.spawn(|| {
                while !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = work.get(i) else {
                        break;
                    };
                    let mut done = 0;
                    let landed = copy(item, &mut |n| {
                        done += n;
                        add(n);
                        !cancel.load(Ordering::Relaxed)
                    });
                    match landed {
                        Ok(()) => _ = copied.fetch_add(1, Ordering::Relaxed),
                        Err(Error::Cancelled) => break,
                        Err(e) => {
                            let mut failed = failed.lock().unwrap_or_else(PoisonError::into_inner);
                            failed.insert(i, (item.source.clone(), e));
                        }
                    }
                    // A move by a rename copies no chunks, and a failed copy only some.
                    add(item.size.saturating_sub(done));
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
    let failed: Vec<_> = failed.into_values().collect();
    let copied = copied.into_inner();
    Report {
        cancelled: copied + failed.len() < work.len(),
        copied,
        failed,
    }
}

/// A photo sent into a library from another machine, in one file with its sidecars' bytes behind
/// its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sent {
    /// Where the photo goes, from the library's root.
    pub rel: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// Where each sidecar goes, and its size.
    pub sidecars: Vec<(String, u64)>,
}

/// Land in `library` what `temp`, a temp file in the photo's folder ([`crate::fs::empty_in`]),
/// holds of `sent`, each file under its name where nothing holds it, the photo last, so one that
/// is there has its sidecars. One that arrived short or finds a name taken leaves nothing.
pub fn land_sent(library: &Path, temp: tempfile::TempPath, sent: &Sent) -> Result<()> {
    let to = library.join(&sent.rel);
    let failed = |e| Error::io(to.display(), e);
    let mut file = (std::fs::File::options().read(true).write(true))
        .open(&temp)
        .map_err(failed)?;
    let whole = sent.size + sent.sidecars.iter().map(|(_, size)| size).sum::<u64>();
    let arrived = file.metadata().map_err(failed)?.len();
    if arrived != whole {
        let why = format!("{}: {arrived} of {whole} bytes arrived", to.display());
        return Err(Error::Io(why));
    }
    file.seek(SeekFrom::Start(sent.size)).map_err(failed)?;
    let mut sidecars = Vec::new();
    for (rel, size) in &sent.sidecars {
        let mut bytes = Vec::new();
        (Read::by_ref(&mut file).take(*size).read_to_end(&mut bytes)).map_err(failed)?;
        let path = library.join(rel);
        sidecars.push((crate::fs::stage_new(&path, &bytes)?, path));
    }
    file.set_len(sent.size).map_err(failed)?;
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_nanos(sent.mtime_ns.max(0) as u64);
    file.set_modified(mtime).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    let mut landed = Vec::new();
    let done = (sidecars.into_iter())
        .try_for_each(|(staged, path)| {
            landed.push((staged.land()?, path));
            Ok(())
        })
        .and_then(|()| crate::fs::land(temp, &to));
    if done.is_err() {
        for (etag, path) in landed {
            let _ = crate::fs::remove(&path, etag);
        }
    }
    done
}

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
/// it can be tried again, and a folder that is gone is not made afresh, as [`run`] makes none.
///
/// An upload or a file of the card whose content the folder it would land in holds already, as one a
/// camera sends again after its link dropped before the answer, is let go of, and its partner lands
/// beside the photo found where it can. `hashes` keeps what was read for that, for the next shots.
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
    hashes: &Mutex<Hashes>,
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
        Some((exif.taken?, exif.model))
    });
    let told = exif.is_some();
    let (taken, model) =
        exif.unwrap_or_else(|| (chrono::Local::now().naive_local(), String::new()));
    let fields = Fields {
        name: stem(Path::new(&first.0)),
        taken,
        camera: if model.is_empty() {
            camera.into()
        } else {
            model
        },
        seq: (*next).max(1),
    };
    let mut folders = Folders::new(hashes);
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
            (None, true) => other_size(&mut folders.listed, &dest, held, &fields)?,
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
            found = partner(&mut folders.listed, &dest, held, &fields)?;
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

/// The photo of the shot `fields` describes that landed before the one `held` holds came, as a RAW
/// the camera sent late has a JPEG: in `dest`'s folder, of the other kind, with no file of `dest`'s
/// extension beside it, and taken by the same camera at the same time.
///
/// A burst has several shots within the second EXIF tells, so the fraction of it has to agree too.
/// Where one of the two tells none, the camera's name for the shot does, if `dest` holds it.
// ponytail: under a template without {name} each such photo of the folder has its EXIF read, so
// remember what landed if a folder of lone photos ever holds a shot up.
fn partner(
    listed: &mut Listings,
    dest: &Path,
    held: &Held,
    fields: &Fields,
) -> Result<Option<PathBuf>> {
    let other = match Kind::of(dest) {
        Some(Kind::Image) => Kind::Raw,
        Some(Kind::Raw) => Kind::Image,
        _ => return Ok(None),
    };
    let (dir, ext) = (dest.parent().unwrap_or(dest), ext(dest));
    // The camera's names are all of one length, so none holds another.
    let named = stem(dest).contains(&fields.name);
    let listing = listed.listing(dir)?;
    let mut alone: Vec<PathBuf> = (listing.keys())
        .map(Path::new)
        // A hidden one is an upload that has not landed.
        .filter(|there| Kind::of(there) == Some(other) && !stem(there).starts_with('.'))
        .filter(|there| !named || stem(there).contains(&fields.name))
        .filter(|there| !listing.contains_key(&format!("{}.{ext}", stem(there))))
        .map(|there| dir.join(there))
        .collect();
    alone.sort();
    let fraction = fraction_of(held);
    Ok(alone.into_iter().find(|there| {
        exif::read(there).is_ok_and(|its| same_shot(there, &its, fields, &fraction, named))
    }))
}

/// The fraction of its second the photo `held` holds was taken in ([`exif::fraction`]).
fn fraction_of(held: &Held) -> Option<String> {
    match held {
        Held::Bytes(bytes) | Held::Fetched(bytes) => exif::fraction(Cursor::new(bytes)),
        Held::File(path) => std::fs::File::open(path).ok().and_then(exif::fraction),
    }
}

/// Whether the photo at `there`, whose EXIF is `its`, is of the shot `fields` describes, taken in
/// the fraction `fraction` of its second: by the same camera at the same time, and in the same
/// fraction where both tell one, else only where both bear the camera's name for it (`named`).
fn same_shot(
    there: &Path,
    its: &Exif,
    fields: &Fields,
    fraction: &Option<String>,
    named: bool,
) -> bool {
    let open = std::fs::File::open(there).ok();
    (its.taken == Some(fields.taken) && its.model == fields.camera)
        && match (fraction, open.and_then(exif::fraction)) {
            (Some(ours), Some(its)) => *ours == its,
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
    listed: &mut Listings,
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
    let listing = listed.listing(dir)?;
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
    let fraction = fraction_of(held);
    // ponytail: under a template without {name} each JPEG of the folder has its EXIF read, as
    // `partner` reads its candidates', so remember what landed if a large folder holds a shot up.
    let shots: Vec<_> = (held_by.into_iter())
        .filter(|(_, file)| {
            exif::read(file).is_ok_and(|its| same_shot(file, &its, fields, &fraction, named))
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

/// Copy `item`'s photo and then its sidecars, and for a move delete the sources after. A move
/// within one filesystem renames them instead, and puts back what moved if a sidecar cannot follow.
/// `copied` is told the photo's bytes as [`crate::fs::copy_new`] tells them, and can stop it, while
/// the sidecars of a photo that landed always follow it.
fn copy(item: &Item, opts: Options, copied: impl FnMut(u64) -> bool) -> Result<()> {
    let sidecars = item.sidecars();
    if opts.move_files && crate::fs::move_new(&item.source, &item.dest)? {
        let mut moved = vec![(item.source.clone(), item.dest.clone())];
        for (from, to) in sidecars {
            if let Err(e) = crate::fs::rename_new(from, &to) {
                move_back(&moved);
                return Err(e);
            }
            moved.push((from.to_path_buf(), to));
        }
        return Ok(());
    }
    crate::fs::copy_new(&item.source, &item.dest, copied)?;
    for (from, to) in &sidecars {
        crate::fs::copy_new(from, to, |_| true)?;
    }
    if opts.move_files {
        let sources = sidecars.iter().map(|(from, _)| *from);
        for source in std::iter::once(item.source.as_path()).chain(sources) {
            std::fs::remove_file(source).map_err(|e| Error::io(source.display(), e))?;
        }
    }
    Ok(())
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
fn name_free(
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
struct Folders<'a> {
    listed: Listings<'static>,
    /// The destinations the plan's copies and their sidecars take.
    claimed: HashSet<PathBuf>,
    /// The stems the plan's copies take, each a path without its extension.
    stems: HashSet<PathBuf>,
    /// The scan's hashes, which outlive the plan.
    hashes: &'a Mutex<Hashes>,
    /// The files of a library elsewhere by their paths, `None` for one here, whose files are read.
    there: Option<HashMap<PathBuf, There>>,
    /// The photo of the source each of the plan's duplicates stands for, by where it lies.
    stands: HashMap<PathBuf, PathBuf>,
}

impl<'a> Folders<'a> {
    fn new(hashes: &'a Mutex<Hashes>) -> Folders<'a> {
        Folders {
            listed: Listings::default(),
            claimed: HashSet::new(),
            stems: HashSet::new(),
            hashes,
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
    fn copy_of(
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
    /// stands for one photo of the source and its twins, never for the next shot of a burst.
    // ponytail: under a template without {name} a shot of the same second and size still passes for
    // one that arrived and has left the card since. The fraction of the second would tell them
    // apart once an index keeps it.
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
        // A server may keep whole seconds alone.
        let second = |mtime_ns: i64| mtime_ns.div_euclid(1_000_000_000);
        let shot = |(taken, camera): &(NaiveDateTime, String)| {
            (*taken, camera) == (fields.taken, &fields.camera)
        };
        Ok(there.shot.as_ref().is_some_and(shot)
            || second(there.mtime_ns) == second(Etag::of(file)?.mtime_ns))
    }

    /// Whether `held` has the content of `file`, which a folder or a file that does not read has
    /// not. Their heads are compared first, so the shots of a burst of uncompressed RAWs, of one
    /// size and second, are told apart without being read whole.
    fn same(&self, file: &Path, held: &Path) -> Result<bool> {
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
        let mut hashes = self.hashes.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (path.to_path_buf(), whole);
        if let Some(&(at, hash)) = hashes.get(&key)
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
        hashes.insert(key, (etag, hash));
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    /// `text`, a local time as `2025-08-03 08:00:00`, as a file's mtime.
    fn at(text: &str) -> SystemTime {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap();
        chrono::Local.from_local_datetime(&naive).unwrap().into()
    }

    fn put(dir: &Path, name: &str, bytes: &str, mtime: &str) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        std::io::Write::write_all(&mut &file, bytes.as_bytes()).unwrap();
        file.set_modified(at(mtime)).unwrap();
    }

    fn mtime(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    /// A card holding a RAW+JPEG pair, the JPEG with a sidecar, three JPEGs and in a second folder
    /// a JPEG named as the pair, beside a library that holds the first JPEG's content by name, the
    /// third's renamed, and another photo under the second's name. Answers the card's `DCIM`, the
    /// library and the day folder the template files the photos in.
    fn card() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (dcim, library) = (tmp.path().join("card/DCIM"), tmp.path().join("library"));
        let (card, day) = (dcim.join("100CANON"), library.join("2025/2025-08-03"));
        std::fs::create_dir_all(&card).unwrap();
        std::fs::create_dir_all(&day).unwrap();
        // EXIF from a Canon EOS R6 that says 2025-08-03 06:43:56.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/IMG_0104.JPG");
        std::fs::copy(fixture, card.join("IMG_0001.JPG")).unwrap();
        // A CR3's EXIF does not read, and its mtime is years off.
        put(&card, "IMG_0001.CR3", "raw", "2020-01-01 12:00:00");
        put(&card, "IMG_0001.JPG.xmp", "sidecar", "2020-01-01 12:00:00");
        put(&card, "IMG_0002.JPG", "two", "2025-08-03 08:00:00");
        put(&card, "IMG_0003.JPG", "three", "2025-08-03 09:00:00");
        put(&card, "IMG_0004.JPG", "four", "2025-08-03 10:00:00");
        put(&card, "._IMG_0002.JPG", "a Mac's", "2025-08-03 08:00:00");
        std::fs::create_dir(dcim.join("101CANON")).unwrap();
        put(
            &dcim.join("101CANON"),
            "IMG_0001.JPG",
            "next",
            "2025-08-03 07:00:00",
        );
        put(&day, "IMG_0002.JPG", "two", "2025-08-03 08:00:00");
        put(&day, "IMG_0003.JPG", "another", "2025-08-03 09:00:00");
        put(&day, "kept.jpg", "four", "2025-08-03 10:00:00");
        (tmp, dcim, library, day)
    }

    const TEMPLATE: &str = "{year}/{year}-{month}-{day}/{name}";

    /// The files under `library`'s day folder as a server lists them, with `row`'s rows.
    fn listed(library: &Path, row: impl Fn(&Path) -> Option<Photo>) -> Vec<There> {
        let day = library.join("2025/2025-08-03");
        (std::fs::read_dir(day).unwrap())
            .map(|entry| {
                let path = entry.unwrap().path();
                let etag = Etag::of(&path).unwrap();
                let rel = path.strip_prefix(library).unwrap().display().to_string();
                There::new(rel, etag.size, etag.mtime_ns, row(&path).as_ref())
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
        let there = |rel: &str| There::new(rel.into(), 3, mtime_ns, None);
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
    fn shot(name: &str, second: &str, fraction: &str) -> (String, Held) {
        use ::exif::{Field, In, Tag, Value, experimental::Writer};
        let fields = [
            (Tag::Model, "ILCE-7CM2"),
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
    fn a_run_keeps_mtimes_never_overwrites_and_stops_when_cancelled() {
        let (tmp, dcim, library, day) = card();
        let card = dcim.join("100CANON");
        let plan = plan(&dcim, &library, TEMPLATE).unwrap();
        let unplugged = Plan {
            library: tmp.path().join("unplugged"),
            ..plan.clone()
        };
        let never = |_, _| panic!("copied into a library that is gone");
        let gone = run(
            &unplugged,
            Options::default(),
            never,
            &AtomicBool::new(false),
        );
        assert!(matches!(gone, Err(Error::NotFound(_))));
        let listed = std::fs::read_dir(&day).unwrap().count();
        let report = run(&plan, Options::default(), |_, _| {}, &AtomicBool::new(true)).unwrap();
        assert!(report.cancelled && report.copied == 0);
        assert_eq!(std::fs::read_dir(&day).unwrap().count(), listed);

        // Taken after the plan, so its copy has to refuse it.
        put(&day, "IMG_0001.CR3", "intruder", "2025-08-03 06:00:00");
        let jpeg = std::fs::read(card.join("IMG_0001.JPG")).unwrap();
        let mtimes = [mtime(&card.join("IMG_0001.JPG")), at("2025-08-03 09:00:00")];
        let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
        let moved = inode(&card.join("IMG_0003.JPG"));
        let seen = Mutex::new((0, 0));
        let bytes = plan.bytes;
        let progress = |done, total| {
            let mut seen = seen.lock().unwrap();
            *seen = (seen.0.max(done), total);
        };
        let opts = Options { move_files: true };
        let report = run(&plan, opts, progress, &AtomicBool::new(false)).unwrap();
        let taken = day.join("IMG_0001.CR3").display().to_string();
        assert_eq!(
            report,
            Report {
                copied: 3,
                failed: vec![(card.join("IMG_0001.CR3"), Error::Exists(taken))],
                cancelled: false,
            }
        );
        // In bytes, a move's rename and a failed copy counted whole.
        assert_eq!(*seen.lock().unwrap(), (bytes, bytes));
        let read = |path: PathBuf| std::fs::read(path).unwrap_or_default();
        assert_eq!(read(day.join("IMG_0001.JPG")), jpeg);
        assert_eq!(read(day.join("IMG_0001.JPG.xmp")), b"sidecar");
        assert_eq!(read(day.join("IMG_0003-1.JPG")), b"three");
        assert_eq!(read(day.join("IMG_0001.CR3")), b"intruder");
        assert_eq!(read(day.join("IMG_0003.JPG")), b"another");
        let copies = [day.join("IMG_0001.JPG"), day.join("IMG_0003-1.JPG")];
        assert_eq!(copies.map(|p| mtime(&p)), mtimes);
        // Four copies and the intruder, and no temp file left behind.
        assert_eq!(std::fs::read_dir(&day).unwrap().count(), listed + 5);
        // On one filesystem a move renames rather than copies.
        assert_eq!(inode(&day.join("IMG_0003-1.JPG")), moved);

        // A move took only what it copied.
        let mut left: Vec<_> = (std::fs::read_dir(&card).unwrap())
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let expected = [
            "._IMG_0002.JPG",
            "IMG_0001.CR3",
            "IMG_0002.JPG",
            "IMG_0004.JPG",
        ];
        assert_eq!(left, expected);
    }

    /// A RAW's Lightroom sidecar goes along under the RAW's new stem, and a destination whose
    /// `<stem>.xmp` another file holds is suffixed as one whose sidecar's name is held.
    #[test]
    fn a_raw_takes_lightrooms_sidecar_along_under_its_new_stem() {
        let tmp = tempfile::tempdir().unwrap();
        let (card, library) = (tmp.path().join("DCIM"), tmp.path().join("library"));
        std::fs::create_dir_all(&card).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        put(&card, "IMG_0001.CR3", "raw", "2025-08-03 08:00:00");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lightroom-cr3.xmp");
        std::fs::copy(&fixture, card.join("IMG_0001.xmp")).unwrap();
        put(&library, "IMG_0001.xmp", "an orphan", "2025-08-03 08:00:00");
        let plan = plan(&card, &library, "{name}").unwrap();
        assert_eq!(
            plan.files,
            [Item {
                source: card.join("IMG_0001.CR3"),
                dest: library.join("IMG_0001-1.CR3"),
                action: Action::Suffixed,
                sidecar: None,
                lightroom: Some(card.join("IMG_0001.xmp")),
                size: 3,
            }]
        );
        let opts = Options { move_files: true };
        let report = run(&plan, opts, |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.copied, 1);
        let read = |path: PathBuf| std::fs::read(path).unwrap();
        assert_eq!(read(library.join("IMG_0001-1.xmp")), read(fixture));
        assert_eq!(std::fs::read_dir(&card).unwrap().count(), 0);
    }

    /// A card and a library beside it, both empty.
    fn empty() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (card, library) = (tmp.path().join("DCIM"), tmp.path().join("library"));
        std::fs::create_dir_all(&card).unwrap();
        std::fs::create_dir_all(&library).unwrap();
        (tmp, card, library)
    }

    #[test]
    fn a_move_whose_sidecar_cannot_follow_puts_the_photo_back() {
        let (_tmp, card, library) = empty();
        put(&card, "IMG_0001.JPG", "jpeg", "2025-08-03 08:00:00");
        put(&card, "IMG_0001.JPG.xmp", "ours", "2025-08-03 08:00:00");
        let plan = plan(&card, &library, "{name}").unwrap();
        put(&library, "IMG_0001.JPG.xmp", "since", "2025-08-03 08:00:00");
        let opts = Options { move_files: true };
        let report = run(&plan, opts, |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert!(matches!(report.failed[..], [(_, Error::Exists(_))]));
        assert_eq!(std::fs::read(card.join("IMG_0001.JPG")).unwrap(), b"jpeg");
        assert!(!library.join("IMG_0001.JPG").exists());
    }

    #[test]
    fn a_cancel_stops_a_copy_part_way_and_leaves_nothing() {
        let (_tmp, card, library) = empty();
        put(&card, "IMG_0001.JPG", "0123456789", "2025-08-03 08:00:00");
        let plan = plan(&card, &library, "{year}/{name}").unwrap();
        let (cancel, seen) = (AtomicBool::new(false), Mutex::new(Vec::new()));
        let progress = |done, total| {
            seen.lock().unwrap().push((done, total));
            cancel.store(true, Ordering::Relaxed);
        };
        let report = run(&plan, Options::default(), progress, &cancel).unwrap();
        assert_eq!(
            report,
            Report {
                cancelled: true,
                ..Report::default()
            }
        );
        // The first chunk, of the bytes the plan copies.
        assert_eq!(*seen.lock().unwrap(), [(4, 10)]);
        // Neither the copy nor its temp file.
        assert_eq!(std::fs::read_dir(library.join("2025")).unwrap().count(), 0);
    }

    #[test]
    fn failures_come_in_the_plans_order() {
        let (_tmp, card, library) = empty();
        // The first fails only once its copy is whole, long after the others.
        put(&card, "a.JPG", &"a".repeat(1 << 16), "2025-08-03 08:00:00");
        for (name, mtime) in [("b.JPG", "09"), ("c.JPG", "10"), ("d.JPG", "11")] {
            put(&card, name, name, &format!("2025-08-03 {mtime}:00:00"));
        }
        let plan = plan(&card, &library, "{name}").unwrap();
        put(&library, "a.JPG", "taken", "2025-08-03 08:00:00");
        for name in ["b.JPG", "c.JPG", "d.JPG"] {
            std::fs::remove_file(card.join(name)).unwrap();
        }
        let go = AtomicBool::new(false);
        let report = run(&plan, Options::default(), |_, _| {}, &go).unwrap();
        let failed: Vec<_> = report.failed.into_iter().map(|(s, _)| s).collect();
        let names = ["a.JPG", "b.JPG", "c.JPG", "d.JPG"];
        assert_eq!(failed, names.map(|n| card.join(n)));
    }

    #[test]
    fn a_plan_for_another_template_reads_nothing_read_before() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, dcim, library, day) = card();
        let scan = Scan::read(&dcim).unwrap();
        let first = scan.plan(&library, TEMPLATE).unwrap();
        // A file read again, a photo or a sidecar, would now fail or compare as different.
        for dir in [dcim.join("100CANON"), dcim.join("101CANON"), day] {
            for entry in std::fs::read_dir(dir).unwrap() {
                let none = std::fs::Permissions::from_mode(0o000);
                std::fs::set_permissions(entry.unwrap().path(), none).unwrap();
            }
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
