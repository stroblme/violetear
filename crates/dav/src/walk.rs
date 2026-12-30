//! The walk of a library over WebDAV: list its folders, skip each one whose etag has not moved,
//! and bring the core's rows up to what the others hold.
//!
//! The walk keeps the etag of each folder it listed and of each photo it read in tables of its
//! own in the library's index file, beside the core's rows and written in the same transactions,
//! so an index the core rebuilds loses both at once. A folder's etag goes in only once the rows
//! below it are in, so a walk cut short is listed again and never skipped. A photo is read again
//! where its etag or the stamp of its sidecars, a hash of their etags, has moved, since
//! `getlastmodified` counts whole seconds.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rusqlite::{Connection, OptionalExtension, params};
use violetear_api::transfer::SESSIONS;
use violetear_api::{Error, Result, to_core};
use violetear_core::index::{self, File, Index, Stat};
use violetear_core::rename::{self, Move};
use violetear_core::sidecar::{self, Store};
use violetear_core::{Coming, Event, Exif, Kind, Meta, exif, video};

use crate::http::{Entry, Server, Unnamed};
use crate::lock;
use crate::moves::Moves;
use crate::upload;

/// The walk's own tables: the etag of each folder whose rows are in, and of each photo with the
/// stamp of its sidecars and Nextcloud's id of it. An index of an older schema goes with them, so
/// what a build newly reads of a file is read of each.
pub(crate) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS dav_listed(rel TEXT PRIMARY KEY, etag TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS dav_files(rel TEXT PRIMARY KEY, etag TEXT NOT NULL, xmp INTEGER,
    fileid INTEGER) WITHOUT ROWID;
";

/// Photos per write transaction, each told of once it is in, so a first walk lands its photos
/// every second or two where a read takes about 0.13 s (Nextcloud).
/// ponytail: a batch waits for its slowest read, which may cost a first walk a tenth; reads
/// streamed into the transactions are the upgrade if that is measured.
pub(crate) const BATCH: usize = 4 * SESSIONS;

/// The bytes of a photo its EXIF is first read from, a JPEG's largest APP1 segment.
const HEAD: u64 = 64 << 10;

/// The bytes read where the head ended inside its metadata, but for a TIFF, whose directories are
/// read wherever they lie.
const GROWN: u64 = 1 << 20;

/// The parts of [`HEAD`] bytes a video or a TIFF is read in at most, two megabytes of it. A
/// video's head, its movie box, what lies after each long track in that and a camera's own box
/// behind it take four or five of most, and of a long clip one more for each track it has beside.
/// One whose movie box they do not reach stays undated.
pub(crate) const PARTS: usize = 32;

/// The parts read at most of a video whose movie box [`PARTS`] of them reached, so a time stated
/// behind more tracks than those counts as it does on the disk.
const FURTHER: usize = 256;

/// What a walk wrote, as it told it: the photos whose rows it wrote, read first, and those whose
/// rows it deleted.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Walked {
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

/// A photo a listing holds, with the stamp of its sidecars.
struct Found<'a> {
    entry: &'a Entry,
    kind: Kind,
    xmp: Option<i64>,
    /// The names of its folder, which its sidecars are looked up in.
    names: Arc<[OsString]>,
}

/// Walk the library on `server` into `index`, answering `false` where the root's etag has not
/// moved since the last walk, which then cost one request. Once the folders are listed, `coming`
/// holds the photos to read, and `tell` hears [`Event::Folders`], then each photo's
/// [`Event::Changed`] or [`Event::Removed`] once its row is in or gone. What an upload that broke
/// off left is taken back first, and what a batch rename cut short left is put back, which `tell`
/// hears as [`Event::PutBack`]. The `first` walk, which opens the library, ends with how many photos
/// no row can name ([`Event::Unnamed`]), and a listing that a rename here crossed is let go of as
/// [`violetear_core::Error::Cancelled`].
pub(crate) fn walk(
    server: &Server,
    index: &mut Index,
    first: bool,
    tell: &dyn Fn(Event),
    coming: &Mutex<Coming>,
) -> Result<bool> {
    server.take_back();
    let mut renames = lock(&server.renames);
    let (mut root, mut unnamed) = server.list_all(Path::new(""), 1)?;
    if (root.iter()).any(|e| rename::is_journal::<Moves>(&e.rel)) {
        let photos = rename::recover_in(Path::new(""), &Moves::new(server, None));
        if photos > 0 {
            *renames += 1;
            tell(Event::PutBack(photos));
        }
        (root, unnamed) = server.list_all(Path::new(""), 1)?;
    }
    let before = *renames;
    drop(renames);
    let this = (root.iter().find(|e| e.rel.is_empty()))
        .ok_or_else(|| Error::Protocol("the root's listing leaves the root out".to_string()))?;
    // Nextcloud's and ownCloud's folder etags move whenever anything below them does, which their
    // fileids tell them by, while a plain server's may move with the folder's own entries alone.
    let propagates = this.fileid.is_some();
    let known_root = folder_etag(index, "")?;
    if propagates && this.etag.is_some() && this.etag == known_root {
        return Ok(false);
    }
    let known = Known::read(index)?;
    let unmoved =
        |e: &Entry| propagates && e.etag.is_some() && known.folders.get(&e.rel) == e.etag.as_ref();

    // The folders listed, a level of them at a time, and those skipped whole.
    let mut listed: Vec<(String, Vec<Entry>)> = vec![(String::new(), root)];
    let mut skipped: Vec<String> = Vec::new();
    let mut level = 0;
    while level < listed.len() {
        let mut next = Vec::new();
        for (dir, entries) in &listed[level..] {
            for entry in entries.iter().filter(|e| e.folder && in_folder(e, dir)) {
                match unmoved(entry) {
                    true => skipped.push(entry.rel.clone()),
                    false => next.push(entry.rel.clone()),
                }
            }
        }
        level = listed.len();
        let lists = parallel(&next, |dir| server.list_all(Path::new(dir), 1));
        for (dir, list) in next.into_iter().zip(lists) {
            let (entries, more) = list?;
            listed.push((dir, entries));
            unnamed.extend(more);
        }
    }

    if *lock(&server.renames) != before {
        return Err(violetear_core::Error::Cancelled.into());
    }

    // What an upload left whose window ended before it could take it back.
    for entry in listed.iter().flat_map(|(_, entries)| entries) {
        if !entry.folder && upload::left_behind(entry.name()) {
            let _ = server.forget(&entry.rel);
        }
    }

    // What the listings hold, each folder's files with their names for the sidecars of its photos.
    let folders: Vec<(Vec<&Entry>, Arc<[OsString]>)> = (listed.iter())
        .map(|(dir, entries)| {
            let files: Vec<&Entry> = (entries.iter())
                .filter(|e| !e.folder && in_folder(e, dir))
                .collect();
            let names = files.iter().map(|e| e.name().into()).collect();
            (files, names)
        })
        .collect();
    let mut found = Vec::new();
    for (files, names) in &folders {
        let sidecars: HashMap<&str, &Entry> = (files.iter())
            .filter(|e| e.name().ends_with(".xmp") || e.name().ends_with(".XMP"))
            .map(|e| (e.name(), *e))
            .collect();
        let tag = |path: &Path| {
            path.to_str()
                .and_then(|name| sidecars.get(name))
                .map(|e| e.tag())
        };
        for &entry in files {
            let Some(kind) = Kind::of(Path::new(&entry.rel)) else {
                continue;
            };
            let name = Path::new(entry.name());
            let (ours, lightroom) = sidecar::find(name, tag);
            found.push(Found {
                entry,
                kind,
                xmp: stamp(ours.as_deref(), lightroom.as_deref()),
                names: names.clone(),
            });
        }
    }

    // A known photo is gone from a listed folder that no longer holds it, or with a folder gone,
    // and a known folder is gone where no listing holds it and no skipped folder lies above it.
    let seen: HashSet<&str> = (listed.iter().map(|(dir, _)| dir.as_str()))
        .chain(skipped.iter().map(String::as_str))
        .collect();
    let gone: HashSet<&str> = (known.index_folders.iter().map(String::as_str))
        .filter(|rel| !seen.contains(rel) && !skipped.iter().any(|s| below(rel, s)))
        .collect();
    let listed_dirs: HashSet<&str> = listed.iter().map(|(dir, _)| dir.as_str()).collect();
    let found_rels: HashSet<&str> = found.iter().map(|f| f.entry.rel.as_str()).collect();
    let mut removed: Vec<String> = (known.files.keys())
        .filter(|rel| {
            let dir = rel.rsplit_once('/').map_or("", |(dir, _)| dir);
            gone.contains(dir) || (listed_dirs.contains(dir) && !found_rels.contains(rel.as_str()))
        })
        .cloned()
        .collect();
    removed.sort_unstable();
    // Oldest first, so photos landing in a grid sorted by capture time, which most photos' mtimes
    // follow, mostly append to it rather than shift among each other.
    let mut changed: Vec<&Found> = (found.iter())
        .filter(|f| known.files.get(&f.entry.rel) != Some(&(f.entry.tag(), f.xmp)))
        .collect();
    changed.sort_by_key(|f| f.entry.mtime_ns);
    let new: Vec<&str> = (seen.iter().copied())
        .filter(|rel| !known.index_folders.iter().any(|k| k == rel))
        .collect();

    let folders_moved = !new.is_empty() || !gone.is_empty();
    let tx = index.write_tx()?;
    for rel in new {
        index::put_folder(&tx, rel, true)?;
    }
    for rel in &gone {
        index::put_folder(&tx, rel, false)?;
        sql(tx.execute("DELETE FROM dav_listed WHERE rel = ?1", [rel]))?;
    }
    for rel in &removed {
        index::remove(&tx, rel)?;
        sql(tx.execute("DELETE FROM dav_files WHERE rel = ?1", [rel]))?;
    }
    tx.commit().map_err(violetear_core::Error::from)?;
    for rel in &removed {
        tell(Event::Removed(rel.clone()));
    }
    // The folders are in and the photos to read known, so the window lists both again.
    if !changed.is_empty() {
        *lock(coming) = Coming {
            photos: changed.iter().map(|f| f.entry.rel.clone()).collect(),
            listed: changed.len(),
        };
    }
    if folders_moved || !changed.is_empty() {
        tell(Event::Folders);
    }

    // The folders of the photos that could not be read, whose etags, and their parents', stay
    // as they were, so the next walk lists them again and reads those photos then.
    let mut unread: Vec<&str> = Vec::new();
    let mut written: Vec<String> = Vec::new();
    // Set by the first read whose link broke off, so the rest of its batch asks nothing more and
    // a walk on a dead link ends at once, not after a timeout for each photo.
    let lost = AtomicBool::new(false);
    for batch in changed.chunks(BATCH) {
        let told = written.len();
        let read = parallel(batch, |photo| {
            if lost.load(Ordering::Relaxed) {
                return Err(Error::Lost("the link broke off".to_string()));
            }
            let read = read(server, photo);
            if matches!(
                read,
                Err(Error::Lost(_) | Error::Refused(_) | Error::Login(_))
            ) {
                lost.store(true, Ordering::Relaxed);
            }
            read
        });
        let tx = index.write_tx()?;
        for (photo, read) in batch.iter().zip(read) {
            let entry = photo.entry;
            let Some((exif, meta)) = read? else {
                unread.push(entry.rel.rsplit_once('/').map_or("", |(dir, _)| dir));
                continue;
            };
            written.push(entry.rel.clone());
            let file = File {
                rel: entry.rel.clone(),
                kind: photo.kind,
                stat: Stat {
                    size: entry.size,
                    mtime_ns: entry.mtime_ns,
                    xmp_mtime_ns: photo.xmp,
                },
                // Nextcloud keeps a file's id through every write, as a file keeps its inode.
                ino: entry.fileid.unwrap_or(0) as u64,
            };
            index::put(&tx, &file, &exif, &meta)?;
            put_file(&tx, &entry.rel, &entry.tag(), photo.xmp, entry.fileid)?;
        }
        tx.commit().map_err(violetear_core::Error::from)?;
        // After the commit, so a read of the index after one of `coming` finds each photo in
        // either. The batch is the head of what is coming, read and unread alike.
        let mut left = lock(coming);
        let read = batch.len().min(left.photos.len());
        left.photos.drain(..read);
        drop(left);
        for rel in &written[told..] {
            tell(Event::Changed(rel.clone()));
        }
    }

    // Each listed folder's etag, now that the rows below it are in.
    let tx = index.write_tx()?;
    let done = |dir: &str| {
        !unread
            .iter()
            .any(|u| dir.is_empty() || *u == dir || below(u, dir))
    };
    for (dir, entries) in listed.iter().filter(|(dir, _)| done(dir)) {
        let etag = entries
            .iter()
            .find(|e| e.rel == *dir)
            .and_then(|e| e.etag.as_ref());
        if let Some(etag) = etag {
            sql(tx.execute(
                "INSERT INTO dav_listed(rel, etag) VALUES (?1, ?2)
                 ON CONFLICT(rel) DO UPDATE SET etag = excluded.etag",
                [dir, etag],
            ))?;
        }
    }
    tx.commit().map_err(violetear_core::Error::from)?;
    // Nextcloud and ownCloud, whose unmoved folders are skipped, take no such name in.
    let unnamed = if first { photos_of(server, unnamed) } else { 0 };
    if unnamed > 0 {
        tell(Event::Unnamed(unnamed));
    }
    Ok(true)
}

/// How many photos are among `unnamed` and in its folders, which no row can name as their paths are
/// no UTF-8. What is hidden is passed over as everywhere, and so is a folder that does not list.
fn photos_of(server: &Server, mut unnamed: Vec<Unnamed>) -> usize {
    let mut photos = 0;
    while let Some((path, folder)) = unnamed.pop() {
        let name = path.file_name().unwrap_or_default();
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if folder {
            let (_, below) = server.list_all(&path, 1).unwrap_or_default();
            unnamed.extend(below.into_iter().filter(|(p, _)| p.parent() == Some(&path)));
        } else if Kind::of(&path).is_some() {
            tracing::warn!("{} is left out, its name being no UTF-8", path.display());
            photos += 1;
        }
    }
    photos
}

/// What the index holds: the walk's etags of folders and photos, and the core's folders.
struct Known {
    folders: HashMap<String, String>,
    files: HashMap<String, (String, Option<i64>)>,
    index_folders: Vec<String>,
}

impl Known {
    fn read(index: &Index) -> Result<Known> {
        let conn = index.connection();
        let folders = sql(conn.prepare("SELECT rel, etag FROM dav_listed")).and_then(|mut s| {
            let rows = sql(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))))?;
            sql(rows.collect::<rusqlite::Result<_>>())
        })?;
        let files =
            sql(conn.prepare("SELECT rel, etag, xmp FROM dav_files")).and_then(|mut s| {
                let rows = sql(s.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))))?;
                sql(rows.collect::<rusqlite::Result<_>>())
            })?;
        Ok(Known {
            folders,
            files,
            index_folders: index.folders()?,
        })
    }
}

/// The etag the folder `rel` was last listed at.
fn folder_etag(index: &Index, rel: &str) -> Result<Option<String>> {
    let conn = index.connection();
    sql(conn
        .query_row("SELECT etag FROM dav_listed WHERE rel = ?1", [rel], |r| {
            r.get(0)
        })
        .optional())
}

/// The etag and Nextcloud's id of the photo at `rel` as the walk read it, `None` where it has not.
pub(crate) fn file(index: &Index, rel: &str) -> Result<Option<(String, Option<i64>)>> {
    let conn = index.connection();
    sql(conn
        .query_row(
            "SELECT etag, fileid FROM dav_files WHERE rel = ?1",
            [rel],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional())
}

/// Write what the walk goes by of the photo at `rel`: its etag, its sidecars' stamp and its id.
fn put_file(
    conn: &Connection,
    rel: &str,
    etag: &str,
    xmp: Option<i64>,
    fileid: Option<i64>,
) -> Result<()> {
    sql(conn.execute(
        "INSERT INTO dav_files(rel, etag, xmp, fileid) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(rel) DO UPDATE SET etag = excluded.etag, xmp = excluded.xmp,
             fileid = excluded.fileid",
        params![rel, etag, xmp, fileid],
    ))?;
    Ok(())
}

/// Give the photos that `moves` renamed on the server their new names in the index, with the etags
/// they had, which a server that keeps them has the next walk read nothing again for.
pub(crate) fn follow(index: &mut Index, moves: &[Move]) -> Result<()> {
    let mut moved = Vec::new();
    for m in moves {
        let known: Option<(String, Option<i64>, Option<i64>)> = sql(index
            .connection()
            .query_row(
                "SELECT etag, xmp, fileid FROM dav_files WHERE rel = ?1",
                [&m.from],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional())?;
        if let (Some(photo), Some(known)) = (index.photo_at(&m.from)?, known) {
            moved.push((m, photo, known));
        }
    }
    let tx = index.write_tx()?;
    for (m, ..) in &moved {
        index::remove(&tx, &m.from)?;
        sql(tx.execute("DELETE FROM dav_files WHERE rel = ?1", [&m.from]))?;
    }
    for (m, photo, (etag, xmp, fileid)) in &moved {
        let file = File {
            rel: m.to.clone(),
            kind: photo.kind,
            stat: Stat {
                size: photo.size,
                mtime_ns: photo.mtime_ns,
                xmp_mtime_ns: *xmp,
            },
            ino: fileid.unwrap_or(0) as u64,
        };
        index::put(&tx, &file, &photo.exif, &photo.meta)?;
        put_file(&tx, &m.to, etag, *xmp, *fileid)?;
    }
    tx.commit().map_err(violetear_core::Error::from)?;
    Ok(())
}

/// Write the stamp of the sidecars of the photo at `rel`, after a write of them.
pub(crate) fn set_stamp(index: &Index, rel: &str, xmp: Option<i64>) -> Result<()> {
    let conn = index.connection();
    sql(conn.execute(
        "UPDATE dav_files SET xmp = ?2 WHERE rel = ?1",
        params![rel, xmp],
    ))?;
    Ok(())
}

/// What `photo` embeds and what its sidecars say, `None` where the server refused a file of it,
/// as one gone since the listing, which the next walk then reads again. A link that broke off
/// fails the walk, and a sidecar that does not read as XMP reads as the defaults, as on disk.
fn read(server: &Server, photo: &Found) -> Result<Option<(Exif, Meta)>> {
    let rel = &photo.entry.rel;
    let skipped = |e: &dyn std::fmt::Display| tracing::warn!("{rel} is read at the next walk: {e}");
    let Some(exif) = embedded(server, rel, photo.kind, photo.entry.size)? else {
        return Ok(None);
    };
    let meta = match photo.xmp {
        None => Meta::default(),
        Some(_) => {
            let sidecars = Sidecars::new(server, Some(photo.names.clone()));
            match sidecar::read_from(Path::new(rel), &sidecars) {
                Ok(meta) => meta,
                Err(violetear_core::Error::Sidecar(e)) => {
                    tracing::warn!("{rel}'s sidecar: {e}");
                    Meta::default()
                }
                Err(e) => {
                    skipped(&e);
                    return Ok(None);
                }
            }
        }
    };
    Ok(Some((exif, meta)))
}

/// What the photo at `rel`, `size` bytes long, embeds, `None` where the server refused it, as
/// [`read`] says.
pub(crate) fn embedded(server: &Server, rel: &str, kind: Kind, size: u64) -> Result<Option<Exif>> {
    // An empty placeholder.
    if size == 0 {
        return Ok(Some(Exif::default()));
    }
    match if kind == Kind::Video { filmed } else { head }(server, rel, size) {
        Ok(exif) => Ok(Some(exif)),
        Err(e @ (Error::Lost(_) | Error::Refused(_) | Error::Login(_))) => Err(e),
        Err(e) => {
            tracing::warn!("{rel} is read at the next walk: {e}");
            Ok(None)
        }
    }
}

/// The EXIF of the file at `rel`, `size` bytes long, from a ranged read of its head, grown once
/// where that ended inside its metadata, or for a TIFF from where its directories lie.
fn head(server: &Server, rel: &str, size: u64) -> Result<Exif> {
    let first = server.part(rel, 0, HEAD)?;
    let (exif, cut) = exif::read_head(&first);
    if !cut || size <= HEAD {
        return Ok(exif);
    }
    let mut parts = Parts::new(server, rel, size);
    parts.read.push((0, first));
    let tiff = exif::read_tiff(&mut parts);
    match (parts.failed, tiff) {
        (Some(e), _) => Err(e),
        (None, Some(exif)) => Ok(exif),
        (None, None) => Ok(exif::read_head(&server.part(rel, 0, GROWN)?).0),
    }
}

/// What the video at `rel`, `size` bytes long, says of itself, from [`PARTS`] ranged reads at most,
/// or [`FURTHER`] where those took it into its movie box.
fn filmed(server: &Server, rel: &str, size: u64) -> Result<Exif> {
    let mut parts = Parts::new(server, rel, size);
    let mut exif = video::read(&mut parts);
    if parts.read.len() == PARTS && exif != Exif::default() {
        parts.most = FURTHER;
        exif = video::read(&mut parts);
    }
    parts.failed.map_or(Ok(exif), Err)
}

/// A video or a TIFF on the server, read where the core seeks in it, [`HEAD`] bytes at a time.
struct Parts<'a> {
    server: &'a Server,
    rel: &'a str,
    size: u64,
    at: u64,
    /// Each part read, by where it starts, and how many are read at most.
    read: Vec<(u64, Vec<u8>)>,
    most: usize,
    /// Why the server sent no part, which the core takes for the file's end.
    failed: Option<Error>,
}

impl<'a> Parts<'a> {
    fn new(server: &'a Server, rel: &'a str, size: u64) -> Parts<'a> {
        Parts {
            server,
            rel,
            size,
            at: 0,
            read: Vec::new(),
            most: PARTS,
            failed: None,
        }
    }

    /// What the parts read hold from where the core reads on.
    fn held(&self) -> Option<&[u8]> {
        self.read.iter().find_map(|(start, part)| {
            let from = usize::try_from(self.at.checked_sub(*start)?).ok()?;
            part.get(from..).filter(|rest| !rest.is_empty())
        })
    }
}

impl Read for Parts<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let more = self.at < self.size && self.failed.is_none() && self.read.len() < self.most;
        if self.held().is_none() && more {
            let len = HEAD.min(self.size - self.at);
            match self.server.part(self.rel, self.at, len) {
                // A server that sends no part further on is asked for none again.
                Ok(part) if part.is_empty() => self.size = self.at,
                Ok(part) => self.read.push((self.at, part)),
                Err(e) => self.failed = Some(e),
            }
        }
        let n = self.held().unwrap_or_default().read(buf)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Parts<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = to.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// A photo's sidecars on the server, as the core's `sidecar` reads and writes them, each gated
/// on the etag it was loaded at.
pub(crate) struct Sidecars<'a> {
    server: &'a Server,
    /// The names in the photo's folder, from the walk's listing or listed where needed.
    names: OnceLock<Arc<[OsString]>>,
    /// Whether what is loaded is about to be written over, so a file the server gives no gate for
    /// is refused as it is loaded, before the other sidecar is written.
    writes: bool,
    /// The etag each file was last loaded or written at.
    tags: RefCell<HashMap<PathBuf, String>>,
}

impl<'a> Sidecars<'a> {
    /// The sidecars of a photo in a folder of `names`, where they are known, to read them.
    pub fn new(server: &'a Server, names: Option<Arc<[OsString]>>) -> Sidecars<'a> {
        let known = OnceLock::new();
        if let Some(names) = names {
            let _ = known.set(names);
        }
        Sidecars {
            server,
            names: known,
            writes: false,
            tags: RefCell::default(),
        }
    }

    /// Those of a photo about to be rated or edited.
    pub fn to_write(server: &'a Server) -> Sidecars<'a> {
        Sidecars {
            writes: true,
            ..Sidecars::new(server, None)
        }
    }

    /// The stamp of `photo`'s sidecars as this store last saw them, as the walk makes it from a
    /// listing.
    pub fn stamp(&self, photo: &Path) -> Option<i64> {
        let tags = self.tags.borrow();
        let (ours, lightroom) = sidecar::find(photo, |p| tags.get(p));
        stamp(ours.map(String::as_str), lightroom.map(String::as_str))
    }
}

impl Store for Sidecars<'_> {
    type Tag = String;

    fn load(&self, path: &Path) -> violetear_core::Result<Option<(Vec<u8>, String)>> {
        let listed = self.names.get().map(|names| {
            let name = path.file_name().unwrap_or_default();
            names.iter().any(|n| n == name)
        });
        // A file the folder's listing does not hold costs no request.
        if listed == Some(false) {
            return Ok(None);
        }
        let loaded = self.server.load(&rel(path)).map_err(to_core)?;
        if let Some((_, etag)) = &loaded {
            if self.writes {
                self.server.gates(&rel(path), etag).map_err(to_core)?;
            }
            self.tags
                .borrow_mut()
                .insert(path.to_path_buf(), etag.clone());
        }
        Ok(loaded)
    }

    fn save(&self, path: &Path, bytes: &[u8], tag: Option<String>) -> violetear_core::Result<()> {
        let etag = (self.server.put(&rel(path), bytes, tag.as_deref())).map_err(to_core)?;
        let mut tags = self.tags.borrow_mut();
        match etag {
            Some(etag) => tags.insert(path.to_path_buf(), etag),
            None => tags.remove(path),
        };
        Ok(())
    }

    fn names(&self, dir: &Path) -> violetear_core::Result<Arc<[OsString]>> {
        if let Some(names) = self.names.get() {
            return Ok(names.clone());
        }
        let listing = self.server.list(&rel(dir), 1).map_err(to_core)?;
        let names: Arc<[OsString]> = (listing.iter())
            .filter(|e| !e.rel.is_empty() && e.rel != rel(dir))
            .map(|e| e.name().into())
            .collect();
        Ok(self.names.get_or_init(|| names).clone())
    }
}

/// `path` as the walk names it, with `/` between folders.
pub(crate) fn rel(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn sql<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|e| violetear_core::Error::from(e).into())
}

/// The stamp of a photo's sidecars, a hash of the etags of `<name>.<ext>.xmp` and of a RAW's
/// `<stem>.xmp` whichever RAW it belongs to, `None` while neither is there.
fn stamp(ours: Option<&str>, lightroom: Option<&str>) -> Option<i64> {
    if ours.is_none() && lightroom.is_none() {
        return None;
    }
    let both = format!("{}\0{}", ours.unwrap_or(""), lightroom.unwrap_or(""));
    Some(i64::from_le_bytes(hash8(both.as_bytes())))
}

/// The first 8 bytes of the blake3 hash of `bytes`, which make a number that moves with them.
pub(crate) fn hash8(bytes: &[u8]) -> [u8; 8] {
    let hash = blake3::hash(bytes);
    hash.as_bytes()[..8].try_into().expect("8 bytes")
}

/// Whether `entry` lies directly in the folder `dir` and is no hidden one.
fn in_folder(entry: &Entry, dir: &str) -> bool {
    let parent = entry.rel.rsplit_once('/').map_or("", |(parent, _)| parent);
    !entry.rel.is_empty() && entry.rel != dir && parent == dir && !entry.name().starts_with('.')
}

/// Whether the folder `rel` lies below the folder `dir`.
fn below(rel: &str, dir: &str) -> bool {
    rel.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// `f` of each of `items` on [`SESSIONS`] threads, so a walk keeps that many requests in flight,
/// the answers in the order of `items`.
pub(crate) fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut answers: Vec<Option<R>> = items.iter().map(|_| None).collect();
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..SESSIONS.min(items.len()))
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(at) else {
                            return done;
                        };
                        done.push((at, f(item)));
                    }
                })
            })
            .collect();
        for thread in threads {
            let done = thread
                .join()
                .unwrap_or_else(|p| std::panic::resume_unwind(p));
            for (at, answer) in done {
                answers[at] = Some(answer);
            }
        }
    });
    answers
        .into_iter()
        .map(|a| a.expect("every item is answered"))
        .collect()
}

#[cfg(test)]
mod tests {
    /// A stamp stays as existing indexes hold it, so their photos are not read again.
    #[test]
    fn a_stamp_is_the_head_of_a_hash_of_both_etags() {
        let hash = blake3::hash(b"\"a\"\0");
        let head = i64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
        assert_eq!(super::stamp(Some("\"a\""), None), Some(head));
        assert_eq!(super::stamp(None, None), None);
    }
}
