//! Importing from a camera or a card into the library: a plan the window previews, then a run
//! that copies it.
//!
//! On a card the source is the mount's `DCIM`, and a camera is the folder gvfs mounts it at through
//! gphoto2. The library's watcher sees the copies land, so nothing here tells the index.

mod plan;
mod shot;

pub use plan::{Action, Hashes, Item, Plan, Scan, There, listed, plan};
pub(crate) use shot::SMALL;
pub use shot::{Held, Trash, land_shot};

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::rename::move_back;
use crate::{Error, Result};

/// How many photos a run copies at once. Cameras and cards are bound by their I/O, so a few copies
/// in flight overlap one file's transfer with another's fsync and rename, while more would only
/// queue at the device. rayon's pool, a thread per core, stays free for thumbnails meanwhile.
const THREADS: usize = 4;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Etag;
    use chrono::{NaiveDateTime, TimeZone as _};
    /// `text`, a local time as `2025-08-03 08:00:00`, as a file's mtime.
    pub(super) fn at(text: &str) -> SystemTime {
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap();
        chrono::Local.from_local_datetime(&naive).unwrap().into()
    }

    pub(super) fn put(dir: &Path, name: &str, bytes: &str, mtime: &str) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        std::io::Write::write_all(&mut &file, bytes.as_bytes()).unwrap();
        file.set_modified(at(mtime)).unwrap();
    }

    pub(super) fn mtime(path: &Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    /// Fill the file at `path` with `byte` under the etag it had, which nothing tells but a read.
    pub(super) fn refill(path: &Path, byte: u8) {
        let (etag, modified) = (Etag::of(path).unwrap(), mtime(path));
        std::fs::write(path, vec![byte; etag.size as usize]).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
        assert_eq!(Etag::of(path).unwrap(), etag);
    }

    /// A card holding a RAW+JPEG pair, the JPEG with a sidecar, three JPEGs and in a second folder
    /// a JPEG named as the pair, beside a library that holds the first JPEG's content by name, the
    /// third's renamed, and another photo under the second's name. Answers the card's `DCIM`, the
    /// library and the day folder the template files the photos in.
    pub(super) fn card() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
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

    pub(super) const TEMPLATE: &str = "{year}/{year}-{month}-{day}/{name}";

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
    pub(super) fn empty() -> (tempfile::TempDir, PathBuf, PathBuf) {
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
}
