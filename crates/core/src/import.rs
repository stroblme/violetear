//! Importing from a camera or a card into the library: a plan the window previews, then a run
//! that copies it.
//!
//! On a card the source is the mount's `DCIM`, and a camera is the folder gvfs mounts it at through
//! gphoto2. The library's watcher sees the copies land, so nothing here tells the index.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::photo::Kind;
use crate::rename::{Group, Template, ext, groups};
use crate::{Error, Result, sidecar};

/// How many photos a run copies at once. Cameras and cards are bound by their I/O, so a few copies
/// in flight overlap one file's transfer with another's fsync and rename, while more would only
/// queue at the device. rayon's pool, a thread per core, stays free for thumbnails meanwhile.
const THREADS: usize = 4;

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
    /// How many the library holds already.
    pub duplicates: usize,
    /// What the copies take, their sidecars left out.
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub source: PathBuf,
    /// Where the copy goes, or for a duplicate the file in the library that has its content.
    pub dest: PathBuf,
    pub action: Action,
    /// The source's sidecar, copied beside the destination under its name.
    pub sidecar: Option<PathBuf>,
    /// A RAW source's Lightroom sidecar, copied beside the destination under its stem.
    pub lightroom: Option<PathBuf>,
}

impl Item {
    /// Each sidecar the photo carries with where it goes.
    fn sidecars(&self) -> Vec<(&Path, PathBuf)> {
        let ours = (self.sidecar.iter()).map(|xmp| (xmp.as_path(), sidecar::path_for(&self.dest)));
        let lightroom = (self.lightroom.iter()).map(|xmp| {
            (
                xmp.as_path(),
                self.dest
                    .with_extension(xmp.extension().unwrap_or_default()),
            )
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
    /// Skipped, since a file in its destination folder has the same content.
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
    /// Each photo whose copy failed, with why. Its source stays where it was.
    pub failed: Vec<(PathBuf, Error)>,
    /// Whether the run was cancelled before every copy was made.
    pub cancelled: bool,
}

/// Plan importing every photo under `source` into the library at `library`, named by `template`,
/// as [`Scan::plan`] does.
pub fn plan(source: &Path, library: &Path, template: &str) -> Result<Plan> {
    Scan::read(source)?.plan(library, template)
}

/// The photos of a source, grouped with their partners in capture order with what a template
/// names for each, read once so that a plan for another template walks and reads nothing again.
#[derive(Debug, Clone, Default)]
pub struct Scan {
    groups: Vec<Group>,
    sizes: HashMap<PathBuf, u64>,
}

impl Scan {
    /// Every photo under `source` with its size, and the EXIF its template fields come from.
    pub fn read(source: &Path) -> Result<Scan> {
        let mut sizes = HashMap::new();
        walk(source, &mut sizes)?;
        let groups = groups(sizes.keys().cloned().collect())?;
        Ok(Scan { groups, sizes })
    }

    /// Plan importing the photos into the library at `library`, named by `template`.
    ///
    /// Partners, the files of one folder that share a stem, get one name and one suffix, and
    /// sidecars go with their photo, Lightroom's under the RAW's new stem. A photo is skipped as a
    /// duplicate where a file in its destination folder has the same size and content. A
    /// destination held by another file, by its name or its sidecars', takes the first suffix that
    /// frees every partner's.
    pub fn plan(&self, library: &Path, template: &str) -> Result<Plan> {
        let template = Template::parse(template)?;
        let sizes = &self.sizes;
        let mut folders = Folders::default();
        let mut plan = Plan {
            library: library.to_path_buf(),
            ..Plan::default()
        };
        for group in &self.groups {
            let mut suffix = 0;
            let dests = loop {
                let dests = (group.files.iter())
                    .map(|f| Ok(library.join(template.render(&group.fields, &ext(f), suffix)?)))
                    .collect::<Result<Vec<_>>>()?;
                if folders.fit(&group.files, &dests, sizes)? {
                    break dests;
                }
                suffix += 1;
            };
            for (file, dest) in group.files.iter().zip(dests) {
                let size = sizes[file];
                let (action, dest) = match folders.copy_of(file, size, &dest)? {
                    Some(held) => {
                        plan.duplicates += 1;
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
                let xmp = sidecar::path_for(file);
                let item = Item {
                    sidecar: xmp.is_file().then_some(xmp),
                    lightroom: sidecar::lightroom_for(file)?,
                    source: file.clone(),
                    dest,
                    action,
                };
                if action != Action::Duplicate {
                    plan.bytes += size;
                    folders.claimed.insert(item.dest.clone());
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
/// many are done after each photo, until every copy is made or `cancel` is set.
///
/// A library whose root is gone, such as one on a drive since unplugged, is refused before
/// anything is copied, where the copies would otherwise make its folders afresh under the mount
/// point. Each copy never writes over a file, so a destination taken since the plan fails that
/// photo alone, and a move deletes a source only once its copy and its sidecars' are complete. A
/// duplicate stays where it is.
pub fn run(
    plan: &Plan,
    opts: Options,
    progress: impl Fn(usize, usize) + Sync,
    cancel: &AtomicBool,
) -> Result<Report> {
    if !plan.library.is_dir() {
        return Err(Error::NotFound(plan.library.display().to_string()));
    }
    let work: Vec<&Item> = (plan.files.iter())
        .filter(|item| item.action != Action::Duplicate)
        .collect();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..THREADS.min(work.len()) {
            scope.spawn(|| {
                while !cancel.load(Ordering::Relaxed) {
                    let Some(item) = work.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if let Err(e) = copy(item, opts) {
                        let mut failed = failed.lock().unwrap_or_else(PoisonError::into_inner);
                        failed.push((item.source.clone(), e));
                    }
                    progress(done.fetch_add(1, Ordering::Relaxed) + 1, work.len());
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
    let done = done.into_inner();
    Ok(Report {
        copied: done - failed.len(),
        failed,
        cancelled: done < work.len(),
    })
}

/// Copy `item`'s photo and then its sidecars, and for a move delete the sources after. A move
/// within one filesystem renames them instead, and puts back what moved if a sidecar cannot follow.
fn copy(item: &Item, opts: Options) -> Result<()> {
    let sidecars = item.sidecars();
    if opts.move_files && crate::fs::move_new(&item.source, &item.dest)? {
        let mut moved = vec![(item.source.as_path(), item.dest.clone())];
        for (from, to) in sidecars {
            if let Err(e) = crate::fs::rename_new(from, &to) {
                for (from, to) in moved.into_iter().rev() {
                    if let Err(back) = crate::fs::rename_new(&to, from) {
                        tracing::error!("Cannot move {} back: {back}", to.display());
                    }
                }
                return Err(e);
            }
            moved.push((from, to));
        }
        return Ok(());
    }
    crate::fs::copy_new(&item.source, &item.dest)?;
    for (from, to) in &sidecars {
        crate::fs::copy_new(from, to)?;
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

/// The destination folders a plan looks into, each listed once, and the files it compared.
#[derive(Default)]
struct Folders {
    /// The size of everything in each folder by name, nothing for one not made yet.
    listed: HashMap<PathBuf, HashMap<String, u64>>,
    /// The destinations the plan's copies and their sidecars take.
    claimed: HashSet<PathBuf>,
    hashes: HashMap<PathBuf, blake3::Hash>,
}

impl Folders {
    /// Whether each of `files` can go to its destination in `dests`, which it can where nothing
    /// holds the name or its sidecars', a RAW's Lightroom one included, or where the name holds a
    /// file of the same content.
    fn fit(
        &mut self,
        files: &[PathBuf],
        dests: &[PathBuf],
        sizes: &HashMap<PathBuf, u64>,
    ) -> Result<bool> {
        for (file, dest) in files.iter().zip(dests) {
            let fits = match self.size_at(dest)? {
                Some(size) => size == sizes[file] && self.same(file, dest)?,
                None => {
                    let mut names = sidecar::lightroom_paths(dest);
                    names.extend([dest.clone(), sidecar::path_for(dest)]);
                    let mut free = true;
                    for name in &names {
                        free =
                            free && !self.claimed.contains(name) && self.size_at(name)?.is_none();
                    }
                    free
                }
            };
            if !fits {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The file in `dest`'s folder with the content of `file`, `dest` itself looked at first.
    fn copy_of(&mut self, file: &Path, size: u64, dest: &Path) -> Result<Option<PathBuf>> {
        let dir = dest.parent().unwrap_or(dest);
        let mut same_size: Vec<PathBuf> = (self.listing(dir)?.iter())
            .filter(|&(_, &s)| s == size)
            .map(|(name, _)| dir.join(name))
            .collect();
        same_size.sort_by_key(|path| path != dest);
        for held in same_size {
            if self.same(file, &held)? {
                return Ok(Some(held));
            }
        }
        Ok(None)
    }

    /// Whether `held` has the content of `file`, which a folder or a file that does not read has
    /// not.
    fn same(&mut self, file: &Path, held: &Path) -> Result<bool> {
        let hash = self.hash(file)?;
        Ok(self.hash(held).is_ok_and(|held| held == hash))
    }

    /// The size of what is at `path`, `None` where nothing is.
    fn size_at(&mut self, path: &Path) -> Result<Option<u64>> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(None);
        };
        Ok(self.listing(dir)?.get(&*name.to_string_lossy()).copied())
    }

    fn listing(&mut self, dir: &Path) -> Result<&HashMap<String, u64>> {
        if !self.listed.contains_key(dir) {
            let failed = |e| Error::io(dir.display(), e);
            let mut sizes = HashMap::new();
            match std::fs::read_dir(dir) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry.map_err(failed)?;
                        let size = entry.metadata().map_err(failed)?.len();
                        sizes.insert(entry.file_name().to_string_lossy().into_owned(), size);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(failed(e)),
            }
            self.listed.insert(dir.to_path_buf(), sizes);
        }
        Ok(&self.listed[dir])
    }

    /// The blake3 hash of the file at `path`, read once.
    fn hash(&mut self, path: &Path) -> Result<blake3::Hash> {
        if let Some(hash) = self.hashes.get(path) {
            return Ok(*hash);
        }
        let failed = |e| Error::io(path.display(), e);
        let file = std::fs::File::open(path).map_err(failed)?;
        let hash = (blake3::Hasher::new().update_reader(file))
            .map_err(failed)?
            .finalize();
        self.hashes.insert(path.to_path_buf(), hash);
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDateTime, TimeZone as _};
    use std::time::SystemTime;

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
        assert_eq!(*seen.lock().unwrap(), (4, 4));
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
            }]
        );
        let opts = Options { move_files: true };
        let report = run(&plan, opts, |_, _| {}, &AtomicBool::new(false)).unwrap();
        assert_eq!(report.copied, 1);
        let read = |path: PathBuf| std::fs::read(path).unwrap();
        assert_eq!(read(library.join("IMG_0001-1.xmp")), read(fixture));
        assert_eq!(std::fs::read_dir(&card).unwrap().count(), 0);
    }
}
