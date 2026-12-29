//! The walk: list a library's folders and photos, and bring the index up to what they say.
//!
//! A photo whose size, mtime and sidecar stamp match its row costs a stat and nothing more. The
//! others are read on a thread per core (`exif::read`, `sidecar::read`) and written by the one
//! thread that walks, in batched `BEGIN IMMEDIATE` transactions in walk order, a folder's photos
//! before its subfolders'. Every stat is taken before its file is read, so a file changed during
//! the read keeps a row whose stat is stale and is read again on the watcher's news of it.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use crate::fs::Etag;
use crate::index::{self, Index};
use crate::library::Event;
use crate::photo::{Exif, Kind, Meta};
use crate::sidecar::Listed;
use crate::stack::folder;
use crate::{Error, Result, exif, sidecar};

/// Photos per write transaction, enough to spread a commit's cost, few enough that the window's
/// reads in between see the walk move.
const BATCH: usize = 256;

/// A photo as the walk finds it on disk, or a library over WebDAV finds it on its server.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// The path relative to the library root, with `/` between folders.
    pub rel: String,
    pub kind: Kind,
    pub stat: Stat,
    pub ino: u64,
}

/// What tells a changed photo from an unchanged one: its size and mtime and its sidecars' stamp
/// ([`xmp_stamp`]), `None` while it has no sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub size: u64,
    pub mtime_ns: i64,
    pub xmp_mtime_ns: Option<i64>,
}

/// What a walk wrote: the photos whose rows it wrote, read first, but for those it told of as they
/// landed, and those whose rows it deleted.
#[derive(Debug, Default)]
pub(crate) struct Walked {
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    /// The folders whose rows it deleted, which are watched no longer.
    pub gone: Vec<String>,
    /// Whether it made or deleted a folder's row, which no photo's row tells of an empty folder.
    pub folders: bool,
    /// How many photos it left out for their names ([`unnamed`]).
    pub unnamed: usize,
    /// The folders below the root that hold a batch rename's journal.
    pub journals: Vec<String>,
    /// Every file link of the library, shown or not, for a walk of the whole library alone.
    pub links: Option<Vec<String>>,
}

/// Walk the folder `dir` of the library at `root`, `""` being the whole library, and bring its
/// rows in the index up to what is on disk. `watch` is given each folder before it is listed, so
/// a change made after the listing is heard. `tell` hears of the photos it is to read once they and
/// their folders are in ([`Event::Coming`]), the oldest first, and of each once its row is. `stop`
/// ends it as [`Error::Cancelled`] at the next file, a listing cut short writing nothing, so no
/// photo it missed reads as removed.
///
/// Another walk of the library may have written rows since the listing, so the disk is asked once
/// more about each row the listing lacks.
pub(crate) fn walk(
    index: &mut Index,
    root: &Path,
    dir: &str,
    watch: &mut dyn FnMut(&Path),
    tell: Option<&Sender<Event>>,
    stop: &AtomicBool,
) -> Result<Walked> {
    walk_in(index, root, dir, false, watch, tell, stop)
}

/// [`walk`] the folder `root` alone and none below it, as a loose library lists its photos.
pub(crate) fn walk_alone(index: &mut Index, root: &Path) -> Result<Walked> {
    // One that does not list fails here, before its photos read as removed.
    std::fs::read_dir(root).map_err(|e| Error::io(root.display(), e))?;
    let stop = AtomicBool::new(false);
    walk_in(index, root, "", true, &mut |_| {}, None, &stop)
}

fn walk_in(
    index: &mut Index,
    root: &Path,
    dir: &str,
    alone: bool,
    watch: &mut dyn FnMut(&Path),
    tell: Option<&Sender<Event>>,
    stop: &AtomicBool,
) -> Result<Walked> {
    let mut listing = Listing {
        root,
        alone,
        canonical_root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        followed: Vec::new(),
        folders: Vec::new(),
        files: Vec::new(),
        links: Vec::new(),
        unnamed: 0,
        journals: Vec::new(),
        watch,
        now: std::time::SystemTime::now(),
        stop,
    };
    let path = root.join(dir);
    // A root that does not list is unmounted or unreadable for now, and its rows wait for it.
    if dir.is_empty() && !path.is_dir() {
        return Err(Error::NotFound(root.display().to_string()));
    }
    // A folder the watcher names may be a link made since the walk, held to the same rules.
    if dir.is_empty() || !path.is_symlink() || listing.admit(&path) {
        listing.list(dir);
    }
    if stop.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    let known = index.stats_under(dir)?;
    let mut had = index.folders_under(dir)?;
    // Each folder after the one it lies in, so the disk is asked about the top one alone of those
    // that went.
    had.sort_unstable();
    let mut folders: HashSet<String> = std::mem::take(&mut listing.folders).into_iter().collect();
    // Whether the folder of `rel` holds just that name, each folder listed once. The phone's storage
    // finds a file by its name in another case too, so one renamed in case alone would never go.
    let mut names = HashMap::new();
    let mut named = |rel: &str| {
        let held = names.entry(folder(rel).to_string()).or_insert_with(|| {
            let entries = std::fs::read_dir(root.join(folder(rel)));
            let entries = entries.into_iter().flatten().flatten();
            entries.map(|e| e.file_name()).collect::<HashSet<_>>()
        });
        Path::new(rel).file_name().is_some_and(|n| held.contains(n))
    };
    for rel in &had {
        if !folders.contains(rel)
            && (rel.as_str() == dir || folders.contains(folder(rel)) && named(rel))
        {
            let path = root.join(rel);
            if (!path.is_symlink() || listing.admit(&path)) && std::fs::read_dir(&path).is_ok() {
                folders.insert(rel.clone());
            }
        }
    }
    let Listing {
        mut files,
        links,
        unnamed,
        journals,
        watch,
        ..
    } = listing;
    // Which of several files is a photo's own takes the whole library to tell.
    if !dir.is_empty() && !links.is_empty() {
        return walk(index, root, "", watch, tell, stop);
    }
    let links = (dir.is_empty()).then(|| once(root, &mut files, &links));

    let found: HashSet<&str> = files.iter().map(|f| f.rel.as_str()).collect();
    // A link listed and not found is one [`once`] left out, whatever lies there.
    let listed: HashSet<&str> = links.iter().flatten().map(String::as_str).collect();
    let mut landed = |rel: &str| {
        folders.contains(folder(rel))
            && !listed.contains(rel)
            && named(rel)
            && stat(root, rel).is_some()
    };
    let mut removed: Vec<String> = (known.keys())
        .filter(|rel| !found.contains(rel.as_str()) && !landed(rel))
        .cloned()
        .collect();
    removed.sort_unstable();
    let mut changed: Vec<File> = (files.into_iter())
        .filter(|f| known.get(&f.rel) != Some(&f.stat))
        .collect();

    let gone: Vec<String> = (had.iter())
        .filter(|rel| !folders.contains(*rel))
        .cloned()
        .collect();
    let had: HashSet<&str> = had.iter().map(String::as_str).collect();
    let new: Vec<&String> = folders
        .iter()
        .filter(|rel| !had.contains(rel.as_str()))
        .collect();
    let folders_changed = !new.is_empty() || !gone.is_empty();
    if folders_changed {
        let tx = index.write_tx()?;
        for rel in new {
            index::put_folder(&tx, rel, true)?;
        }
        for rel in &gone {
            index::put_folder(&tx, rel, false)?;
        }
        tx.commit()?;
    }

    if let Some(tell) = tell.filter(|_| !changed.is_empty()) {
        // As most photos' mtimes follow their capture, they mostly append to a grid sorted by it.
        changed.sort_by_key(|f| f.stat.mtime_ns);
        for part in changed.chunks(BATCH) {
            let _ = tell.send(Event::Coming(part.iter().map(|f| f.rel.clone()).collect()));
        }
    }
    write(index, root, &changed, &removed, tell, stop)?;
    if tell.is_some() {
        changed.clear();
    }
    if dir.is_empty() {
        // Every photo has its row. One that fails, as on a busy index, is made up for by the next.
        let _ = index.connection().execute("DELETE FROM hashed", []);
    }
    Ok(Walked {
        changed: changed.into_iter().map(|f| f.rel).collect(),
        removed,
        gone,
        folders: folders_changed,
        unnamed,
        journals,
        links,
    })
}

/// Leave each file link of `links`, by its place in `files` with the device of its file, out of
/// `files` where the walk lists that file itself or a link to it comes first by its path, so a
/// photo shows once whatever links to it lie in the library (user decision 2026-12-26), while a
/// hard link is a photo of its own. Answers every link's path.
fn once(root: &Path, files: &mut Vec<File>, links: &[(usize, u64)]) -> Vec<String> {
    if links.is_empty() {
        return Vec::new();
    }
    let linked: HashSet<usize> = links.iter().map(|&(at, _)| at).collect();
    let inodes: HashSet<u64> = links.iter().map(|&(at, _)| files[at].ino).collect();
    // Only a file whose inode a link's file shares has its device looked up.
    let device = |rel: &str| std::fs::metadata(root.join(rel)).ok().map(|m| m.dev());
    let mut shown: HashSet<(u64, u64)> = (files.iter().enumerate())
        .filter(|(at, f)| !linked.contains(at) && inodes.contains(&f.ino))
        .filter_map(|(_, f)| Some((device(&f.rel)?, f.ino)))
        .collect();
    let mut by_path = links.to_vec();
    by_path.sort_by(|a, b| files[a.0].rel.cmp(&files[b.0].rel));
    let hidden: HashSet<usize> = (by_path.into_iter())
        .filter(|&(at, dev)| !shown.insert((dev, files[at].ino)))
        .map(|(at, _)| at)
        .collect();
    let rels = links.iter().map(|&(at, _)| files[at].rel.clone()).collect();
    let mut at = 0;
    files.retain(|_| {
        at += 1;
        !hidden.contains(&(at - 1))
    });
    rels
}

/// Bring the rows of the photos at `rels` up to what is on disk, as the watcher names them,
/// `stop` ending it as it ends a [`walk`].
pub(crate) fn sync(
    index: &mut Index,
    root: &Path,
    rels: &[String],
    stop: &AtomicBool,
) -> Result<Walked> {
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    for rel in rels {
        match (stat(root, rel), index.stat(rel)?) {
            (Some(file), known) if known != Some(file.stat) => changed.push(file),
            (None, Some(_)) => removed.push(rel.clone()),
            _ => {}
        }
    }
    write(index, root, &changed, &removed, None, stop)?;
    Ok(Walked {
        changed: changed.into_iter().map(|f| f.rel).collect(),
        removed,
        ..Walked::default()
    })
}

/// The photo at `rel` as it is on disk, `None` where there is none.
fn stat(root: &Path, rel: &str) -> Option<File> {
    let path = root.join(rel);
    let kind = Kind::of(&path)?;
    let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
    Some(file(rel.to_string(), kind, &meta, xmp_stamp(&path)))
}

/// The stamp of `photo`'s sidecars as they are on disk, as [`stamp`] makes it.
pub(crate) fn xmp_stamp(photo: &Path) -> Option<i64> {
    let (ours, lightroom) = sidecar::find(photo, |path| {
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file());
        meta.map(|m| Etag::from_meta(&m).mtime_ns)
    });
    stamp(ours, lightroom)
}

/// What tells a photo's sidecars changed: the mtime of `<name>.<ext>.xmp`, plus that of a RAW's
/// `<stem>.xmp` whichever RAW it belongs to, `None` while neither is there. The sum moves when
/// either file changes or goes, where the newer of the two would miss the older one deleted or
/// synced in with an older mtime.
fn stamp(ours: Option<i64>, lightroom: Option<i64>) -> Option<i64> {
    match (ours, lightroom) {
        (Some(ours), Some(lightroom)) => Some(ours.wrapping_add(lightroom)),
        (ours, lightroom) => ours.or(lightroom),
    }
}

fn file(rel: String, kind: Kind, meta: &std::fs::Metadata, xmp_mtime_ns: Option<i64>) -> File {
    let etag = Etag::from_meta(meta);
    File {
        rel,
        kind,
        stat: Stat {
            size: etag.size,
            mtime_ns: etag.mtime_ns,
            xmp_mtime_ns,
        },
        ino: etag.ino,
    }
}

/// Delete the rows of `removed`, then read `changed` on the pool and write their rows, a batch a
/// transaction, `tell` hearing of each photo once its row is in, until `stop`.
fn write(
    index: &mut Index,
    root: &Path,
    changed: &[File],
    removed: &[String],
    tell: Option<&Sender<Event>>,
    stop: &AtomicBool,
) -> Result<()> {
    if !removed.is_empty() {
        let tx = index.write_tx()?;
        for rel in removed {
            index::remove(&tx, rel)?;
        }
        tx.commit()?;
    }
    let sidecars = Listed::default();
    for batch in changed.chunks(BATCH) {
        let read = read_all(root, batch, &sidecars, stop);
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let tx = index.write_tx()?;
        let files: Vec<_> = (batch.iter().zip(&read))
            .map(|(file, (exif, meta))| (file, exif, meta))
            .collect();
        index::put_all(&tx, &files)?;
        tx.commit()?;
        if let Some(tell) = tell {
            for file in batch {
                let _ = tell.send(Event::Changed(file.rel.clone()));
            }
        }
    }
    Ok(())
}

/// Read each of `files` on a thread per core, the results in the order of `files`, until `stop`
/// leaves out those not read yet.
// ponytail: the writer waits for each batch's reads, a reorder buffer if a cold walk's writes
// ever show behind its reads.
fn read_all(
    root: &Path,
    files: &[File],
    sidecars: &Listed,
    stop: &AtomicBool,
) -> Vec<(Exif, Meta)> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let share = files.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let parts: Vec<_> = (files.chunks(share))
            .map(|part| {
                let files = (part.iter()).take_while(|_| !stop.load(Ordering::Relaxed));
                s.spawn(move || files.map(|f| read(root, f, sidecars)).collect::<Vec<_>>())
            })
            .collect();
        (parts.into_iter())
            .flat_map(|part| part.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    })
}

/// What `file` embeds and what its sidecar says, the defaults for what does not read.
fn read(root: &Path, file: &File, sidecars: &Listed) -> (Exif, Meta) {
    let path = root.join(&file.rel);
    let exif = exif::read(&path).unwrap_or_else(|e| {
        tracing::debug!("{}: {e}", file.rel);
        Exif::default()
    });
    let meta = match file.stat.xmp_mtime_ns {
        Some(_) => sidecar::read_from(&path, sidecars).unwrap_or_else(|e| {
            tracing::warn!("{}'s sidecar: {e}", file.rel);
            Meta::default()
        }),
        None => Meta::default(),
    };
    (exif, meta)
}

/// How many photos lie at `path`, one itself or a folder, whose name is no UTF-8 and so no row's.
/// No link to a folder is followed, and what is hidden is passed over as everywhere.
fn unnamed(path: &Path) -> usize {
    let hidden = |name: &OsStr| name.as_encoded_bytes().starts_with(b".");
    if path.file_name().is_none_or(hidden) {
        0
    } else if path.is_dir() && !path.is_symlink() {
        let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
        entries.map(|e| unnamed(&e.path())).sum()
    } else if Kind::of(path).is_some() && path.is_file() {
        tracing::warn!("{} is left out, its name being no UTF-8", path.display());
        1
    } else {
        0
    }
}

/// A walk's listing as it goes.
struct Listing<'a> {
    root: &'a Path,
    /// Whether it lists the root's own photos and no folder below it, removing nothing there.
    alone: bool,
    canonical_root: PathBuf,
    /// The targets of the links followed so far, each walked once.
    followed: Vec<PathBuf>,
    folders: Vec<String>,
    files: Vec<File>,
    /// The file links among `files`, each by its place there with the device of its file.
    links: Vec<(usize, u64)>,
    unnamed: usize,
    journals: Vec<String>,
    watch: &'a mut dyn FnMut(&Path),
    /// When the walk started, which ages the temp files a crash left ([`crate::fs::left_behind`]).
    now: std::time::SystemTime,
    /// Set to end the listing at the next folder, as [`walk`] says.
    stop: &'a AtomicBool,
}

impl Listing<'_> {
    /// List the folder `rel` and the folders below it, depth first by name, skipping hidden
    /// entries and anything that is no photo, the sidecars' stamp going onto their photo. A save's
    /// temp file that a crash left a day ago is removed, as nothing else ever would.
    fn list(&mut self, rel: &str) {
        let path = self.root.join(rel);
        if self.stop.load(Ordering::Relaxed) || !path.is_dir() {
            return;
        }
        (self.watch)(&path);
        let Ok(entries) = std::fs::read_dir(&path) else {
            return;
        };
        self.folders.push(rel.to_string());
        let now = self.now;
        // Not to its end where it is stopped, as a phone keeps all its photos in one folder.
        let entries = (entries.flatten()).take_while(|_| !self.stop.load(Ordering::Relaxed));
        let mut entries: Vec<_> = entries
            .filter_map(|e| {
                let Ok(name) = e.file_name().into_string() else {
                    if !(self.alone && e.path().is_dir()) {
                        self.unnamed += unnamed(&e.path());
                    }
                    return None;
                };
                if !rel.is_empty() && crate::rename::is_journal::<crate::rename::Disk>(&name) {
                    self.journals.push(rel.to_string());
                }
                let link = e.file_type().ok()?.is_symlink();
                // Following a link, whose target is what the walk lists.
                let meta = std::fs::metadata(e.path()).ok()?;
                if !link && !self.alone && crate::fs::left_behind(&name, &meta, now) {
                    tracing::info!("Removing {}, which a crash left behind", e.path().display());
                    let _ = std::fs::remove_file(e.path());
                }
                (!name.starts_with('.')).then_some((name, link, meta))
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let sidecars: HashMap<&str, i64> = (entries.iter())
            .filter(|(name, _, meta)| {
                (name.ends_with(".xmp") || name.ends_with(".XMP")) && meta.is_file()
            })
            .map(|(name, _, meta)| (name.as_str(), Etag::from_meta(meta).mtime_ns))
            .collect();
        let mtime = |path: &Path| path.to_str().and_then(|name| sidecars.get(name)).copied();
        let mut below = Vec::new();
        for (name, link, meta) in &entries {
            let child = match rel {
                "" => name.clone(),
                _ => format!("{rel}/{name}"),
            };
            if meta.is_dir() {
                if !self.alone && (!link || self.admit(&path.join(name))) {
                    below.push(child);
                }
            } else if let Some(kind) = Kind::of(Path::new(name)).filter(|_| meta.is_file()) {
                let (ours, lightroom) = sidecar::find(Path::new(name), mtime);
                if *link {
                    self.links.push((self.files.len(), meta.dev()));
                }
                self.files
                    .push(file(child, kind, meta, stamp(ours, lightroom)));
            }
        }
        for rel in below {
            self.list(&rel);
        }
    }

    /// Whether the folder link at `link` is followed, as accent's walk decides: never into the
    /// library itself or a folder above the link, which would list a folder twice or without end,
    /// never into a kernel tree or a FUSE mount, and only once to each target.
    fn admit(&mut self, link: &Path) -> bool {
        let Ok(target) = link.canonicalize() else {
            return false;
        };
        let here = link.parent().and_then(|p| p.canonicalize().ok());
        let refused = here.is_some_and(|here| here.starts_with(&target))
            || target.starts_with(&self.canonical_root)
            || self.followed.iter().any(|t| target.starts_with(t))
            || system_tree(&target);
        if !refused {
            self.followed.push(target);
        }
        !refused
    }
}

/// Whether `path` is on a kernel pseudo filesystem (`/proc`, `/sys`) or a FUSE one (gvfs, the
/// document portal, sshfs). Neither holds a library, and gvfs shows a remote host's links as
/// folders, which no loop check tells from folders. A library on an sshfs mount is still walked,
/// being the root and no link.
#[cfg(target_os = "linux")]
fn system_tree(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const PROC: i64 = 0x9fa0;
    const SYSFS: i64 = 0x6265_6572;
    const FUSE: i64 = 0x6573_5546;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut fs = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: a NUL-terminated path, and a buffer `statfs` fills whenever it returns 0.
    if unsafe { libc::statfs(path.as_ptr(), fs.as_mut_ptr()) } != 0 {
        return false;
    }
    // SAFETY: `statfs` returned 0, so it filled the buffer. Its width differs between platforms.
    #[allow(clippy::unnecessary_cast)]
    let kind = unsafe { fs.assume_init() }.f_type as i64;
    matches!(kind, PROC | SYSFS | FUSE)
}

#[cfg(not(target_os = "linux"))]
fn system_tree(_: &Path) -> bool {
    false
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// A small library in the generator's shape: nested folders of JPEGs with a RAW+JPEG pair, a
    /// video, scans, sidecars, and what the walk leaves out (a hidden folder, a text file, a
    /// sidecar whose photo is gone).
    pub(crate) fn library() -> tempfile::TempDir {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        for rel in [
            "2025/2025-08 Alps/IMG_0101.JPG",
            "2025/2025-08 Alps/IMG_0102.JPG",
            "2025/2025-08 Alps/IMG_0102.CR3",
            "2025/2025-08 Alps/IMG_0102.CR3.xmp",
            "2025/2025-08 Alps/Panoramas/IMG_0201.JPG",
            "2026/2026-01 Family/PXL_1.jpg",
            "2026/2026-01 Family/PXL_1.jpg.xmp",
            "2026/2026-01 Family/PXL_2.mp4",
            "Scans/postcard-1.png",
            "Scans/negative-1.tif",
            "Scans/gone.jpg.xmp",
            "Scans/notes.txt",
            ".trash/IMG_9.jpg",
        ] {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, rel).unwrap();
        }
        root
    }

    fn walk_all(index: &mut Index, root: &Path) -> Walked {
        walk(index, root, "", &mut |_| {}, None, &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn a_walk_lists_photos_and_reads_only_what_changed() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let first = walk_all(&mut index, root.path());
        assert_eq!(first.changed.len(), 8, "{:?}", first.changed);
        assert!(first.changed.iter().all(|rel| !rel.ends_with(".xmp")));
        assert!(!first.changed.iter().any(|rel| rel.starts_with('.')));
        assert_eq!(
            index.folders().unwrap(),
            [
                "",
                "2025",
                "2025/2025-08 Alps",
                "2025/2025-08 Alps/Panoramas",
                "2026",
                "2026/2026-01 Family",
                "Scans"
            ]
        );
        let q = crate::Query::default();
        let alps = index.photos("2025/2025-08 Alps", false, &q).unwrap();
        let kinds: Vec<_> = alps.iter().map(|p| (p.rel.as_str(), p.kind)).collect();
        assert_eq!(
            kinds,
            [
                ("2025/2025-08 Alps/IMG_0101.JPG", Kind::Image),
                ("2025/2025-08 Alps/IMG_0102.CR3", Kind::Raw),
                ("2025/2025-08 Alps/IMG_0102.JPG", Kind::Image),
            ]
        );
        assert_eq!(index.photos("2025", true, &q).unwrap().len(), 4);

        let again = walk_all(&mut index, root.path());
        assert!(again.changed.is_empty() && again.removed.is_empty());

        fs::write(root.path().join("Scans/gone.jpg"), "back").unwrap();
        fs::write(root.path().join("Scans/postcard-1.png.xmp"), "x").unwrap();
        // Lightroom's sidecar is the RAW's alone, and never a photo.
        fs::write(root.path().join("2025/2025-08 Alps/IMG_0102.xmp"), "x").unwrap();
        fs::remove_dir_all(root.path().join("2026")).unwrap();
        let after = walk_all(&mut index, root.path());
        assert_eq!(
            after.changed,
            [
                "2025/2025-08 Alps/IMG_0102.CR3",
                "Scans/gone.jpg",
                "Scans/postcard-1.png"
            ]
        );
        assert_eq!(after.removed.len(), 2);
        assert_eq!(after.gone.len(), 2);
    }

    /// A walk stopped at its first folder, as a dropped library's worker is, writes nothing and
    /// takes none of the photos it did not list for removed.
    #[test]
    fn a_stopped_walk_writes_and_removes_nothing() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let stopped = |index: &mut Index| {
            let stop = AtomicBool::new(false);
            let watch = &mut |_: &Path| stop.store(true, Ordering::Relaxed);
            walk(index, root.path(), "", watch, None, &stop).map(|_| ())
        };
        assert_eq!(stopped(&mut index), Err(Error::Cancelled));
        assert!(index.folders().unwrap().is_empty());
        walk_all(&mut index, root.path());
        fs::remove_file(root.path().join("Scans/postcard-1.png")).unwrap();
        assert_eq!(stopped(&mut index), Err(Error::Cancelled));
        let q = crate::Query::default();
        assert_eq!(index.photos("", true, &q).unwrap().len(), 8);
        assert_eq!(index.folders().unwrap().len(), 7);
    }

    #[test]
    fn a_walk_removes_a_saves_temp_file_a_crash_left_a_day_ago() {
        let root = library();
        let scans = root.path().join("Scans");
        let (temp, renamed, journal, small) = (
            scans.join(".violetear-aB3dE9"),
            scans.join(".violetear-rename-7-0-0"),
            scans.join(".violetear-rename-7-0.journal"),
            scans.join(".violetear-small-DSC09192.JPG"),
        );
        for path in [&temp, &renamed, &journal, &small] {
            fs::write(path, "x").unwrap();
        }
        let list = |now| {
            let mut listing = Listing {
                alone: false,
                root: root.path(),
                canonical_root: root.path().to_path_buf(),
                followed: Vec::new(),
                folders: Vec::new(),
                files: Vec::new(),
                links: Vec::new(),
                unnamed: 0,
                journals: Vec::new(),
                watch: &mut |_| {},
                now,
                stop: &AtomicBool::new(false),
            };
            listing.list("");
        };
        // A save may still be writing it.
        let now = std::time::SystemTime::now();
        list(now);
        assert!(temp.exists() && small.exists());
        list(now + std::time::Duration::from_secs(2 * 24 * 60 * 60));
        assert!(!temp.exists() && !small.exists());
        // A batch rename's hidden name holds a photo, and its journal the way back.
        assert!(renamed.exists() && journal.exists());
    }

    #[test]
    fn a_link_loop_or_a_link_into_the_library_is_not_followed() {
        let root = library();
        symlink(root.path(), root.path().join("Scans/up")).unwrap();
        symlink(root.path().join("2026"), root.path().join("again")).unwrap();
        let outside = tempfile::tempdir_in("/tmp").unwrap();
        fs::write(outside.path().join("IMG_1.jpg"), "x").unwrap();
        symlink(outside.path(), root.path().join("linked")).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let walked = walk_all(&mut index, root.path());
        assert_eq!(walked.changed.len(), 9, "{:?}", walked.changed);
        assert!(walked.changed.contains(&"linked/IMG_1.jpg".to_string()));
    }

    /// What lands once a walk has listed its folder has its row from another walk of the library,
    /// as the phone's job walks beside the app, and the first one leaves that row alone.
    #[test]
    fn a_walk_keeps_the_rows_another_one_wrote_since_its_listing() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let db = cache.path().join("i.db");
        let mut index = Index::open_at(&db).unwrap();
        walk_all(&mut index, root.path());
        let outside = tempfile::tempdir_in("/tmp").unwrap();
        for name in ["IMG_1.jpg", "original"] {
            fs::write(outside.path().join(name), "x").unwrap();
        }
        fs::remove_file(root.path().join("2025/2025-08 Alps/IMG_0101.JPG")).unwrap();
        fs::remove_dir_all(root.path().join("2025/2025-08 Alps/Panoramas")).unwrap();
        let landed = [
            "PXL_6.jpg",
            "2026/link.jpg",
            "2026/2026-01 Family/PXL_3.jpg",
            "2026/2026-02 Snow/Deep/PXL_4.jpg",
            "2026/linked/IMG_1.jpg",
            "2027/PXL_5.jpg",
        ];
        let watch = &mut |path: &Path| {
            if !path.ends_with("Scans") {
                return;
            }
            fs::create_dir_all(root.path().join("2026/2026-02 Snow/Deep")).unwrap();
            symlink(outside.path().join("original"), root.path().join(landed[1])).unwrap();
            fs::create_dir(root.path().join("2027")).unwrap();
            for rel in [landed[0], landed[2], landed[3], landed[5]] {
                fs::write(root.path().join(rel), "x").unwrap();
            }
            symlink(outside.path(), root.path().join("2026/linked")).unwrap();
            let other = walk_all(&mut Index::open_at(&db).unwrap(), root.path());
            assert_eq!(other.changed, landed);
        };
        let stop = AtomicBool::new(false);
        let walked = walk(&mut index, root.path(), "", watch, None, &stop).unwrap();
        assert_eq!((walked.removed, walked.gone), (Vec::new(), Vec::new()));
        let photos = index.photos("", true, &crate::Query::default()).unwrap();
        for rel in landed {
            assert!(photos.iter().any(|p| p.rel == rel), "{rel} lost its row");
        }
        assert_eq!(photos.len(), 12);
        let folders = [
            "2026/2026-02 Snow",
            "2026/2026-02 Snow/Deep",
            "2026/linked",
            "2027",
        ];
        for rel in folders {
            assert!(index.has_folder(rel).unwrap(), "{rel} lost its row");
        }
    }

    /// A photo shows once whatever file links to it lie in the library: its own file where that
    /// lies in it, else the first link by path, while a hard link is a photo of its own.
    #[test]
    fn a_photo_shows_once_whatever_links_to_it() {
        let root = library();
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        walk_all(&mut index, root.path());
        let alps = root.path().join("2025/2025-08 Alps");
        let scans = root.path().join("Scans");
        symlink(alps.join("IMG_0101.JPG"), scans.join("IMG_0101.JPG")).unwrap();
        fs::hard_link(alps.join("IMG_0101.JPG"), alps.join("IMG_0103.JPG")).unwrap();
        let outside = tempfile::tempdir_in("/tmp").unwrap();
        fs::write(outside.path().join("IMG_1.jpg"), "x").unwrap();
        for rel in ["Scans/b.jpg", "Scans/a.jpg", "2026/IMG_1.jpg"] {
            symlink(outside.path().join("IMG_1.jpg"), root.path().join(rel)).unwrap();
        }
        // A file in a hidden folder is no photo of the library's.
        symlink(
            root.path().join(".trash/IMG_9.jpg"),
            root.path().join("IMG_9.jpg"),
        )
        .unwrap();
        let mut walked = walk_all(&mut index, root.path());
        walked.changed.sort();
        let shown = [
            "2025/2025-08 Alps/IMG_0103.JPG",
            "2026/IMG_1.jpg",
            "IMG_9.jpg",
        ];
        assert_eq!(walked.changed, shown);
        assert_eq!(walked.links.unwrap().len(), 5);
        // A walk of a folder that holds a link walks all, as the first by path may lie elsewhere.
        fs::remove_file(root.path().join("2026/IMG_1.jpg")).unwrap();
        let stop = AtomicBool::new(false);
        let walked = walk(&mut index, root.path(), "Scans", &mut |_| {}, None, &stop).unwrap();
        assert_eq!(walked.changed, ["Scans/a.jpg"]);
        assert_eq!(walked.removed, ["2026/IMG_1.jpg"]);
    }
}
