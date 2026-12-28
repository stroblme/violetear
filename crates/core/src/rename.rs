//! Batch renaming in place: the selected photos named by a template, each with its RAW+JPEG
//! partners and their sidecars, planned first so that every conflict shows before anything moves.
//!
//! The library's watcher sees the renames, so nothing here tells the index. The files lie on the
//! disk or on a server ([`Files`]), whose client tells its index itself.

mod journal;
mod template;

pub(crate) use journal::recover;
pub use journal::{is_journal, recover_in};
pub use template::TOKENS;
pub(crate) use template::{Fields, Group, Template, ext, groups, groups_by, groups_in, stem};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;

use crate::fs::Etag;
use crate::photo::Kind;
use crate::{Error, Result, exif, sidecar};

/// The renames of one batch, which [`run`] makes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Plan {
    pub root: PathBuf,
    /// Each file's rename, relative to `root` with `/` between folders, a photo's sidecars right
    /// after it.
    pub moves: Vec<Move>,
    /// What keeps the plan from running, all of it found before anything moves.
    pub conflicts: Vec<Conflict>,
}

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Report {
    /// The plan that puts every file back, which an Undo runs.
    pub undo: Plan,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Move {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Conflict {
    /// Photos of several stems would take the new stem `to`, which stacks them as partners, or
    /// the Lightroom sidecars of several RAWs would be named `to`.
    Shared { to: String, from: Vec<String> },
    /// `to`, the new name of the photo `from` or of one of its sidecars, is held by a file that
    /// stays.
    Taken { to: String, from: String },
    /// `to`, a photo that stays, holds the new stem of the photo `from`, so the two would stack
    /// as partners.
    Partner { to: String, from: String },
}

/// Where the files a rename moves lie: the disk, or a server a library is read from over WebDAV.
/// Each path is one of the plan's joined to its root.
pub trait Files: Sync {
    /// What a run's journal ends in, another here than on a server, so a folder a sync client
    /// keeps of one never has its journal played back here by etags that are the server's.
    const JOURNAL: &str;

    /// What the folder `dir` holds, the size of each by its name, and nothing for one not made yet.
    fn sizes(&self, dir: &Path) -> Result<HashMap<String, u64>>;
    /// When `photo` was taken and the camera's model, `None` where it does not say when.
    fn taken(&self, photo: &Path) -> Option<(NaiveDateTime, String)>;
    /// The mtime of `photo`.
    fn mtime(&self, photo: &Path) -> Result<SystemTime>;
    /// Lightroom's sidecar of the RAW `photo` where it has one of its own ([`sidecar::lightroom_in`]).
    fn lightroom(&self, photo: &Path) -> Result<Option<PathBuf>>;

    /// What tells the file at `path` from any other under whatever name a rename gives it.
    fn etag(&self, path: &Path) -> Result<Etag>;
    /// Whether something is at `path`, a dangling link too.
    fn holds(&self, path: &Path) -> bool;
    /// Rename `from` to `to`, refused as [`Error::Exists`] where something holds `to`.
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;
    /// Whether the rename that failed surely left its file where it was, which a server whose
    /// answer got lost does not say.
    fn stayed(&self) -> bool {
        true
    }
    /// Whether a rename or a removal failed on what may pass, as a link that broke off or a file
    /// the server holds locked, so a later walk plays the journal back once more.
    fn again(&self) -> bool {
        false
    }

    /// The names in the library's root that may be journals, with how long each has lain untouched.
    fn journals(&self, root: &Path) -> Vec<(String, Duration)>;
    /// Write a run's journal, before its first rename.
    fn keep(&self, journal: &Path, text: &str) -> Result<()>;
    fn load(&self, journal: &Path) -> Result<String>;
    /// Write `text` over the journal just loaded, to be the only one who plays it back, and have a
    /// rename of its run that is still on its way refused.
    fn take_over(&self, _journal: &Path, _text: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, journal: &Path) -> Result<()>;
}

/// The file system, on which a rename has happened or not once its process has gone.
pub(crate) struct Disk;

impl Files for Disk {
    const JOURNAL: &str = ".journal";

    fn sizes(&self, dir: &Path) -> Result<HashMap<String, u64>> {
        let failed = |e| Error::io(dir.display(), e);
        let mut sizes = HashMap::new();
        match std::fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(failed)?;
                    // A file gone since the listing, as a save's temp file renamed over its
                    // photo's sidecar, is not there to collide with.
                    let size = match entry.metadata() {
                        Ok(meta) => meta.len(),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(failed(e)),
                    };
                    sizes.insert(entry.file_name().to_string_lossy().into_owned(), size);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e)),
        }
        Ok(sizes)
    }

    fn taken(&self, photo: &Path) -> Option<(NaiveDateTime, String)> {
        let exif = exif::read(photo).ok()?;
        Some((exif.taken?, exif.model))
    }

    fn mtime(&self, photo: &Path) -> Result<SystemTime> {
        let modified = std::fs::metadata(photo).and_then(|m| m.modified());
        modified.map_err(|e| Error::io(photo.display(), e))
    }

    fn lightroom(&self, photo: &Path) -> Result<Option<PathBuf>> {
        sidecar::lightroom_for(photo)
    }

    fn etag(&self, path: &Path) -> Result<Etag> {
        Etag::of(path)
    }

    fn holds(&self, path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        crate::fs::rename_new(from, to)
    }

    fn journals(&self, root: &Path) -> Vec<(String, Duration)> {
        journal::on_disk(root)
    }

    fn keep(&self, journal: &Path, text: &str) -> Result<()> {
        crate::fs::write_new(journal, text.as_bytes()).map(drop)
    }

    fn load(&self, journal: &Path) -> Result<String> {
        std::fs::read_to_string(journal).map_err(|e| Error::io(journal.display(), e))
    }

    fn remove(&self, journal: &Path) -> Result<()> {
        std::fs::remove_file(journal).map_err(|e| Error::io(journal.display(), e))
    }
}

/// Plan renaming the photos `rels` of the library at `root` by `template`, each in its folder.
///
/// A selected photo's partners, the files beside it that share its stem, go along, and every
/// sidecar goes with its photo, Lightroom's under the RAW's new stem. A photo the template names
/// as it is already named stays.
pub fn plan(root: &Path, rels: &[String], template: &str) -> Result<Plan> {
    plan_in(root, rels, template, &Disk)
}

/// [`plan`] of a library whose files are `files`.
pub fn plan_in(root: &Path, rels: &[String], template: &str, files: &impl Files) -> Result<Plan> {
    let template = Template::parse(template)?;
    if template.has_folders() {
        return Err(Error::Template(
            "a rename keeps photos in their folders, so its template has no /".into(),
        ));
    }
    let mut folders = Listings(files, HashMap::new());
    let mut photos = BTreeSet::new();
    for rel in rels {
        let path = root.join(rel);
        let dir = path.parent().unwrap_or(root);
        if folders.size_at(&path)?.is_none() {
            return Err(Error::NotFound(rel.clone()));
        }
        let partners = (folders.listing(dir)?.keys())
            .map(|name| dir.join(name))
            .filter(|p| Kind::of(p).is_some() && stem(p) == stem(&path));
        photos.extend(partners);
    }

    let mut renames = Vec::new();
    for group in groups_in(photos.into_iter().collect(), files)? {
        for file in group.files {
            let to = file.with_file_name(template.render(&group.fields, &ext(&file), 0)?);
            if to != file {
                renames.push((file, to));
            }
        }
    }
    let mut moves = Vec::new();
    // Lightroom's sidecars by their new names, which two RAWs of one new stem would share.
    let mut lightrooms: BTreeMap<PathBuf, Vec<&PathBuf>> = BTreeMap::new();
    for (from, to) in &renames {
        moves.push((from.clone(), to.clone()));
        let xmp = sidecar::path_for(from);
        if folders.size_at(&xmp)?.is_some() {
            moves.push((xmp, sidecar::path_for(to)));
        }
        if let Some(xmp) = files.lightroom(from)? {
            let new = to.with_extension(xmp.extension().unwrap_or_default());
            lightrooms.entry(new.clone()).or_default().push(from);
            moves.push((xmp, new));
        }
    }

    let leaving: HashSet<&PathBuf> = moves.iter().map(|(from, _)| from).collect();
    let mut targets: BTreeMap<&PathBuf, Vec<&PathBuf>> = BTreeMap::new();
    for (from, to) in &renames {
        targets.entry(to).or_default().push(from);
    }
    let rel = |path: &Path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let mut conflicts = Vec::new();
    for (to, from) in &targets {
        if let [from] = from[..] {
            let mut names = vec![(*to).clone(), sidecar::path_for(to)];
            names.extend(sidecar::lightroom_paths(to));
            for taken in names {
                if folders.size_at(&taken)?.is_some() && !leaving.contains(&taken) {
                    conflicts.push(Conflict::Taken {
                        to: rel(&taken),
                        from: rel(from),
                    });
                }
            }
        }
    }
    // Each new stem, a path without its extension, with the old stems that take it and their
    // files, since files of one folder and stem stack as partners.
    let mut stems: BTreeMap<PathBuf, (BTreeSet<PathBuf>, Vec<&PathBuf>)> = BTreeMap::new();
    for (from, to) in &renames {
        let (olds, files) = stems.entry(to.with_extension("")).or_default();
        olds.insert(from.with_extension(""));
        files.push(from);
    }
    for (new, (olds, files)) in &stems {
        if olds.len() > 1 {
            conflicts.push(Conflict::Shared {
                to: rel(new),
                from: files.iter().map(|f| rel(f)).collect(),
            });
            continue;
        }
        let dir = new.parent().unwrap_or(root);
        let mut staying: Vec<PathBuf> = (folders.listing(dir)?.keys())
            .map(|name| dir.join(name))
            .filter(|p| Kind::of(p).is_some() && p.with_extension("") == *new)
            .filter(|p| !leaving.contains(p) && !targets.contains_key(p))
            .collect();
        staying.sort();
        for photo in staying {
            conflicts.push(Conflict::Partner {
                to: rel(&photo),
                from: rel(files[0]),
            });
        }
    }
    for (to, from) in lightrooms.iter().filter(|(_, from)| from.len() > 1) {
        conflicts.push(Conflict::Shared {
            to: rel(to),
            from: from.iter().map(|f| rel(f)).collect(),
        });
    }
    Ok(Plan {
        root: root.to_path_buf(),
        moves: (moves.iter())
            .map(|(from, to)| Move {
                from: rel(from),
                to: rel(to),
            })
            .collect(),
        conflicts,
    })
}

/// Make `plan`'s renames in the order [`steps`] gives, reporting the plan that undoes them.
///
/// Each step is a rename that never overwrites. A step that fails, on a name taken since the plan
/// among others, puts every file back where it was before the error returns. The run's journal
/// lies in the library's root meanwhile, so the next open puts every file back where a kill
/// stopped the run on its way.
pub fn run(plan: &Plan) -> Result<Report> {
    run_in(plan, &Disk)
}

/// [`run`] of a library whose files are `files`. Where a failed step leaves it open whether its file
/// moved, nothing goes back here, and the journal is left to the next open or walk, which looks where
/// each file lies.
pub fn run_in(plan: &Plan, files: &impl Files) -> Result<Report> {
    if let Some(
        Conflict::Shared { to, .. } | Conflict::Taken { to, .. } | Conflict::Partner { to, .. },
    ) = plan.conflicts.first()
    {
        return Err(Error::Exists(plan.root.join(to).display().to_string()));
    }
    static RUNS: AtomicU64 = AtomicU64::new(0);
    let tag = format!(
        "{}-{}",
        std::process::id(),
        RUNS.fetch_add(1, Ordering::Relaxed)
    );
    let journal = journal::write(plan, &tag, files)?;
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (from, to) in steps(plan, &tag) {
        if let Err(e) = files.rename(&from, &to) {
            // A file that did not go back is left to the journal, which the next open plays back.
            let back = files.stayed() && move_back_in(&done, files);
            if !(back && journal.forget(files)) {
                journal.leave();
            }
            return Err(e);
        }
        done.push((from, to));
    }
    if !journal.forget(files) {
        journal.leave();
    }
    let undo = Plan {
        root: plan.root.clone(),
        moves: (plan.moves.iter())
            .map(|m| Move {
                from: m.to.clone(),
                to: m.from.clone(),
            })
            .collect(),
        conflicts: Vec::new(),
    };
    Ok(Report { undo })
}

/// Rename each of `done`'s files back from its new name to its old one, last first, answering
/// whether every one went back.
pub(crate) fn move_back(done: &[(PathBuf, PathBuf)]) -> bool {
    move_back_in(done, &Disk)
}

fn move_back_in(done: &[(PathBuf, PathBuf)], files: &impl Files) -> bool {
    (done.iter().rev()).fold(true, |back, (from, to)| {
        journal::moved(to, from, files) && back
    })
}

/// The renames that make `plan`'s moves, in order. A move onto another move's old name parks under
/// a hidden name in its folder first and lands once every other file has moved, so a swap or a
/// cycle lands, while every other move goes straight to its new name, so a kill on the way leaves
/// all but the parked files under a name the walk lists. Names are compared without case, since
/// FAT and exFAT take a name in another case for the same file. The parked names carry the run's
/// `tag`.
fn steps(plan: &Plan, tag: &str) -> Vec<(PathBuf, PathBuf)> {
    let sources: HashSet<String> = plan.moves.iter().map(|m| m.from.to_lowercase()).collect();
    let (mut park, mut direct, mut land) = (Vec::new(), Vec::new(), Vec::new());
    for (i, m) in plan.moves.iter().enumerate() {
        let (from, to) = (plan.root.join(&m.from), plan.root.join(&m.to));
        if sources.contains(&m.to.to_lowercase()) {
            let parked = journal::parked(&from, tag, i);
            park.push((from, parked.clone()));
            land.push((parked, to));
        } else {
            direct.push((from, to));
        }
    }
    park.into_iter().chain(direct).chain(land).collect()
}

/// What each folder a plan of a rename or an import looks into holds, the size of everything in
/// it by name, each folder listed once and nothing for one not made yet.
pub(crate) struct Listings<'a, F = Disk>(&'a F, HashMap<PathBuf, HashMap<String, u64>>);

impl Default for Listings<'_> {
    fn default() -> Self {
        Listings(&Disk, HashMap::new())
    }
}

impl Listings<'_> {
    /// Folders of another machine as they were `listed`, which holds each one asked for, as any
    /// other would be looked for here.
    pub(crate) fn of(listed: HashMap<PathBuf, HashMap<String, u64>>) -> Self {
        Listings(&Disk, listed)
    }
}

impl<F: Files> Listings<'_, F> {
    pub(crate) fn listing(&mut self, dir: &Path) -> Result<&HashMap<String, u64>> {
        if !self.1.contains_key(dir) {
            self.1.insert(dir.to_path_buf(), self.0.sizes(dir)?);
        }
        Ok(&self.1[dir])
    }

    /// The size of what is at `path`, `None` where nothing is.
    pub(crate) fn size_at(&mut self, path: &Path) -> Result<Option<u64>> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(None);
        };
        Ok(self.listing(dir)?.get(&*name.to_string_lossy()).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// Write `bytes` to `name` in `dir` with an mtime `secs` after the epoch.
    fn put(dir: &Path, name: &str, bytes: &str, secs: u64) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        std::io::Write::write_all(&mut &file, bytes.as_bytes()).unwrap();
        (file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))).unwrap();
    }

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    fn names(dir: &Path) -> BTreeSet<String> {
        (std::fs::read_dir(dir).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    fn rels(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn moves(pairs: &[(&str, &str)]) -> Vec<Move> {
        (pairs.iter())
            .map(|(from, to)| Move {
                from: from.to_string(),
                to: to.to_string(),
            })
            .collect()
    }

    #[test]
    fn a_rename_takes_partners_and_sidecars_along_and_its_undo_puts_them_back() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path().join("2025");
        std::fs::create_dir(&dir).unwrap();
        put(&dir, "IMG_1.jpg", "one", 1000);
        put(&dir, "IMG_1.jpg.xmp", "one's", 1000);
        put(&dir, "IMG_1.CR3", "raw", 5000);
        put(&dir, "IMG_1.CR3.xmp", "raw's", 5000);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lightroom-cr3.xmp");
        std::fs::copy(&fixture, dir.join("IMG_1.xmp")).unwrap();
        put(&dir, "IMG_2.jpg", "two", 2000);
        let before = names(&dir);

        let plan = plan(
            lib.path(),
            &rels(&["2025/IMG_1.jpg", "2025/IMG_2.jpg"]),
            "trip-{seq:2}",
        );
        let plan = plan.unwrap();
        assert_eq!(plan.conflicts, []);
        assert_eq!(
            plan.moves,
            moves(&[
                ("2025/IMG_1.jpg", "2025/trip-01.jpg"),
                ("2025/IMG_1.jpg.xmp", "2025/trip-01.jpg.xmp"),
                ("2025/IMG_1.CR3", "2025/trip-01.CR3"),
                ("2025/IMG_1.CR3.xmp", "2025/trip-01.CR3.xmp"),
                ("2025/IMG_1.xmp", "2025/trip-01.xmp"),
                ("2025/IMG_2.jpg", "2025/trip-02.jpg"),
            ])
        );
        let undo = run(&plan).unwrap().undo;
        assert_eq!(read(&dir, "trip-01.CR3.xmp"), "raw's");
        assert_eq!(
            read(&dir, "trip-01.xmp"),
            std::fs::read_to_string(&fixture).unwrap()
        );
        assert_eq!(read(&dir, "trip-02.jpg"), "two");
        assert_eq!(names(&dir).len(), before.len());

        run(&undo).unwrap();
        assert_eq!(names(&dir), before);
        assert_eq!(read(&dir, "IMG_1.jpg.xmp"), "one's");
    }

    #[test]
    fn only_a_move_onto_another_moves_old_name_parks_under_a_hidden_one() {
        let plan = Plan {
            root: PathBuf::from("/l"),
            moves: moves(&[
                ("a.jpg", "b.jpg"),
                ("b.jpg", "c.jpg"),
                ("d.jpg", "e.jpg"),
                ("f.jpg", "F.jpg"),
            ]),
            conflicts: Vec::new(),
        };
        let (parked, cased) = ("/l/.violetear-rename-7-0-0", "/l/.violetear-rename-7-0-3");
        let steps: Vec<(String, String)> = (steps(&plan, "7-0").iter())
            .map(|(from, to)| (from.display().to_string(), to.display().to_string()))
            .collect();
        let want = [
            ("/l/a.jpg", parked),
            ("/l/f.jpg", cased),
            ("/l/b.jpg", "/l/c.jpg"),
            ("/l/d.jpg", "/l/e.jpg"),
            (parked, "/l/b.jpg"),
            (cased, "/l/F.jpg"),
        ];
        assert_eq!(steps, want.map(|(f, t)| (f.to_string(), t.to_string())));
    }

    #[test]
    fn the_next_open_puts_back_a_run_stopped_at_any_step_but_leaves_a_live_or_finished_one() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        // In capture order p2 comes first, so `p{seq}` swaps the two, and c goes straight to p3.
        put(dir, "p2.jpg", "older", 1000);
        put(dir, "p2.jpg.xmp", "older's", 1000);
        put(dir, "p1.jpg", "newer", 2000);
        put(dir, "c.jpg", "last", 3000);
        let plan = plan(dir, &rels(&["p1.jpg", "p2.jpg", "c.jpg"]), "p{seq}").unwrap();
        let before: Vec<(String, String)> = (names(dir).into_iter())
            .map(|n| (read(dir, &n), n))
            .collect();
        let tag = "7-0";
        let steps = steps(&plan, tag);
        for kill in 0..=steps.len() {
            journal::write(&plan, tag, &Disk).unwrap();
            let journal = dir.join(format!(".violetear-rename-{tag}.journal"));
            for (from, to) in &steps[..kill] {
                crate::fs::rename_new(from, to).unwrap();
            }
            // While its process runs the journal is left alone.
            assert_eq!(recover(dir), 0);
            assert!(journal.exists());
            // A pid above the kernel's largest names no process.
            let text = std::fs::read_to_string(&journal).unwrap();
            let rest = text.split_once('\0').unwrap().1;
            std::fs::write(&journal, format!("4194304\0{rest}")).unwrap();
            let moved = (steps[..kill].iter())
                .filter(|(f, _)| Kind::of(f).is_some())
                .count();
            // Killed after its last move, before its journal went, the run has finished.
            let finished = kill == steps.len();
            let back = recover(dir);
            assert_eq!(
                back > 0,
                moved > 0 && !finished,
                "killed after {kill} steps"
            );
            assert!(!journal.exists(), "killed after {kill} steps");
            let after: Vec<(String, String)> = (names(dir).into_iter())
                .map(|n| (read(dir, &n), n))
                .collect();
            match finished {
                true => assert_eq!(
                    (read(dir, "p1.jpg"), read(dir, "p3.jpg")),
                    ("older".into(), "last".into())
                ),
                false => assert_eq!(after, before, "killed after {kill} steps"),
            }
        }
    }

    /// A photo whose old name was taken since its run stopped waits in sight under its new one with
    /// its sidecar, and the photo of that name under its own new one in turn, until a later open in
    /// the same process finds the name free and puts each back, a rating given meanwhile with it. A
    /// swap then has a name less than photos, so one of them stays parked, while a run whose every
    /// file came to its new name so has finished.
    #[test]
    fn a_photo_whose_old_name_was_taken_waits_in_sight_with_its_sidecar_while_the_names_suffice() {
        let chain = [("a.jpg", "b.jpg"), ("b.jpg", "c.jpg"), ("d.jpg", "e.jpg")];
        let swap = [("a.jpg", "b.jpg"), ("b.jpg", "a.jpg"), ("d.jpg", "e.jpg")];
        let turned = [chain[1], chain[0], chain[2]];
        let (home, landed) = (["a.jpg", "b.jpg", "d.jpg"], ["b.jpg", "c.jpg", "d.jpg"]);
        // The photo d has no sidecar until it is rated.
        let rated = |name: &str| name != "d.jpg";
        let own = |photo: &str| match photo {
            "another's" => String::new(),
            photo if rated(photo) => format!("{photo}'s"),
            _ => String::new(),
        };
        for (pairs, hidden, end) in [
            (&chain[..], 0, home),
            (&turned, 0, home),
            (&swap, 1, home),
            (&chain[..2], 0, landed),
        ] {
            for kill in 1..8 {
                let lib = tempfile::tempdir().unwrap();
                let dir = lib.path();
                for name in home {
                    put(dir, name, name, 1000);
                    if rated(name) {
                        put(dir, &format!("{name}.xmp"), &own(name), 1000);
                    }
                }
                let with_sidecars: Vec<(String, String)> = (pairs.iter())
                    .flat_map(|(from, to)| {
                        let sidecar =
                            rated(from).then(|| (format!("{from}.xmp"), format!("{to}.xmp")));
                        [(from.to_string(), to.to_string())]
                            .into_iter()
                            .chain(sidecar)
                    })
                    .collect();
                let plan = Plan {
                    root: dir.to_path_buf(),
                    moves: (with_sidecars.into_iter())
                        .map(|(from, to)| Move { from, to })
                        .collect(),
                    conflicts: Vec::new(),
                };
                let steps = steps(&plan, "7-0");
                journal::write(&plan, "7-0", &Disk).unwrap();
                for (from, to) in steps.iter().take(kill) {
                    crate::fs::rename_new(from, to).unwrap();
                }
                let journal = dir.join(".violetear-rename-7-0.journal");
                let text = std::fs::read_to_string(&journal).unwrap();
                let rest = text.split_once('\0').unwrap().1;
                std::fs::write(&journal, format!("4194304\0{rest}")).unwrap();
                if kill >= steps.len() || dir.join("a.jpg").exists() {
                    continue;
                }
                put(dir, "a.jpg", "another's", 3000);
                recover(dir);
                let said = format!("{pairs:?} after {kill}: {:?}", names(dir));
                let photos = || {
                    let mut photos = names(dir);
                    photos.retain(|n| n.ends_with(".jpg"));
                    photos
                };
                for name in photos() {
                    let sidecar = read(dir, &format!("{name}.xmp"));
                    assert_eq!(sidecar, own(&read(dir, &name)), "{name}, {said}");
                }
                let mut held: Vec<String> = names(dir).iter().map(|n| read(dir, n)).collect();
                held.retain(|text| text.ends_with(".jpg") && !text.contains('\0'));
                held.sort();
                assert_eq!(held, home, "{said}");
                let journals = usize::from(journal.exists());
                assert_eq!(journals, usize::from(end == home), "{said}");
                let dotted = names(dir).iter().filter(|n| n.starts_with('.')).count();
                // Its sidecar with it, which one of the two photos of a swap has.
                assert_eq!(dotted - journals, 2 * hidden, "{said}");

                // Each photo in sight is rated, the one that has no sidecar too.
                for name in photos().iter().filter(|n| read(dir, n) != "another's") {
                    put(
                        dir,
                        &format!("{name}.xmp"),
                        &format!("{}'s", read(dir, name)),
                        4000,
                    );
                }
                std::fs::remove_file(dir.join("a.jpg")).unwrap();
                recover(dir);
                let said = format!("{said}, then {:?}", names(dir));
                let mut want: Vec<String> = (end.iter())
                    .flat_map(|n| [n.to_string(), format!("{n}.xmp")])
                    .collect();
                want.sort();
                assert!(names(dir).iter().eq(&want), "{said}");
                assert_eq!(read(dir, end[0]), "a.jpg", "{said}");
                for name in end {
                    let sidecar = read(dir, &format!("{name}.xmp"));
                    assert_eq!(sidecar, format!("{}'s", read(dir, name)), "{name}, {said}");
                }
            }
        }
    }

    /// The photos of a pair whose run stopped at any step go home together with their sidecars, or
    /// wait together under their new names where another file took the old name of one of them,
    /// one its run had yet to move included. A swap or a ring then has a name less than photos, so
    /// one of its pairs stays hidden, and a later open that finds the names free puts all back.
    #[test]
    fn the_photos_of_a_pair_go_home_or_wait_together_whichever_name_was_taken() {
        let apart = [("a", "b"), ("d", "e")];
        let chain = [("a", "b"), ("b", "c"), ("d", "e")];
        let turned = [("d", "e"), ("b", "c"), ("a", "b")];
        let swap = [("a", "b"), ("b", "a"), ("d", "e")];
        let ring = [("c", "a"), ("a", "b"), ("b", "c")];
        const EXTS: [&str; 4] = ["jpg", "jpg.xmp", "CR3", "CR3.xmp"];
        for (stems, hides) in [
            (&apart[..], false),
            (&chain, false),
            (&turned, false),
            (&swap, true),
            (&ring, true),
        ] {
            // Where a sidecar's name alone is taken, a swap has names enough for its photos.
            let names_taken =
                &["a.jpg", "a.CR3", "a.jpg.xmp", "a.CR3.xmp"][..if hides { 2 } else { 4 }];
            for taken in names_taken {
                let files = |(from, to): &(&str, &str)| {
                    EXTS.map(|ext| (format!("{from}.{ext}"), format!("{to}.{ext}")))
                };
                let pairs: Vec<(String, String)> = stems.iter().flat_map(files).collect();
                for kill in 1.. {
                    let lib = tempfile::tempdir().unwrap();
                    let dir = lib.path();
                    for (from, _) in &pairs {
                        put(dir, from, from, 1000);
                    }
                    let before = names(dir);
                    let plan = Plan {
                        root: dir.to_path_buf(),
                        moves: (pairs.iter().cloned())
                            .map(|(from, to)| Move { from, to })
                            .collect(),
                        conflicts: Vec::new(),
                    };
                    let steps = steps(&plan, "7-0");
                    if kill == steps.len() {
                        break;
                    }
                    journal::write(&plan, "7-0", &Disk).unwrap();
                    for (from, to) in &steps[..kill] {
                        crate::fs::rename_new(from, to).unwrap();
                    }
                    let journal = dir.join(".violetear-rename-7-0.journal");
                    let text = std::fs::read_to_string(&journal).unwrap();
                    let rest = text.split_once('\0').unwrap().1;
                    std::fs::write(&journal, format!("4194304\0{rest}")).unwrap();
                    if dir.join(taken).exists() {
                        continue;
                    }
                    put(dir, taken, "another's", 3000);
                    recover(dir);
                    let said = format!("{stems:?}, {taken} after {kill}: {:?}", names(dir));
                    // Where the four files of each stem lie, by the name each had.
                    let now: HashMap<String, String> =
                        names(dir).into_iter().map(|n| (read(dir, &n), n)).collect();
                    let split = (stems.iter()).filter(|(stem, _)| {
                        let at = |ext| &now[&format!("{stem}.{ext}")];
                        let to = at("jpg").strip_suffix(".jpg").unwrap_or_default();
                        to.is_empty() || EXTS.iter().any(|ext| *at(ext) != format!("{to}.{ext}"))
                    });
                    assert_eq!(split.count(), usize::from(hides), "{said}");
                    assert!(journal.exists(), "{said}");

                    std::fs::remove_file(dir.join(taken)).unwrap();
                    recover(dir);
                    assert_eq!(names(dir), before, "{said}");
                    for name in &before {
                        assert_eq!(read(dir, name), *name, "{said}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_rename_lands_a_swap_and_refuses_conflicts_before_anything_moves() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        // In capture order p2 comes first, so `p{seq}` swaps the two.
        put(dir, "p2.jpg", "older", 1000);
        put(dir, "p2.jpg.xmp", "older's", 1000);
        put(dir, "p1.jpg", "newer", 2000);
        let plan = plan(dir, &rels(&["p1.jpg", "p2.jpg"]), "p{seq}").unwrap();
        assert_eq!(plan.conflicts, []);
        let undo = run(&plan).unwrap().undo;
        assert_eq!(read(dir, "p1.jpg"), "older");
        assert_eq!(read(dir, "p1.jpg.xmp"), "older's");
        assert_eq!(read(dir, "p2.jpg"), "newer");
        assert!(!dir.join("p2.jpg.xmp").exists());
        run(&undo).unwrap();
        assert_eq!(read(dir, "p2.jpg.xmp"), "older's");
        assert_eq!(names(dir).len(), 3);

        for name in [
            "a.jpg",
            "b.jpg",
            "c.jpg",
            "c-x.jpg",
            "d.jpg",
            "d-x.jpg.xmp",
            "e.CR3",
            "e-x.xmp",
        ] {
            put(dir, name, name, 3000);
        }
        let before = names(dir);
        let shared = super::plan(dir, &rels(&["a.jpg", "b.jpg"]), "same").unwrap();
        assert_eq!(
            shared.conflicts,
            [Conflict::Shared {
                to: "same".into(),
                from: rels(&["a.jpg", "b.jpg"]),
            }]
        );
        let taken = super::plan(dir, &rels(&["c.jpg", "d.jpg", "e.CR3"]), "{name}-x").unwrap();
        assert_eq!(
            taken.conflicts,
            [
                Conflict::Taken {
                    to: "c-x.jpg".into(),
                    from: "c.jpg".into(),
                },
                // An orphaned sidecar would hand its metadata to the photo renamed beside it.
                Conflict::Taken {
                    to: "d-x.jpg.xmp".into(),
                    from: "d.jpg".into(),
                },
                Conflict::Taken {
                    to: "e-x.xmp".into(),
                    from: "e.CR3".into(),
                },
            ]
        );
        assert!(matches!(run(&shared), Err(Error::Exists(_))));
        assert!(matches!(run(&taken), Err(Error::Exists(_))));
        assert_eq!(names(dir), before);
        assert!(matches!(
            super::plan(dir, &rels(&["a.jpg"]), "{year}/{name}"),
            Err(Error::Template(_))
        ));
        for gone in ["gone.jpg", "gone/a.jpg"] {
            assert_eq!(
                super::plan(dir, &rels(&[gone]), "{name}-x"),
                Err(Error::NotFound(gone.into()))
            );
        }
    }

    /// A new name whose stem a photo that stays holds, or that two photos of other stems would
    /// share whatever their extensions, is a conflict, since either would stack them as partners.
    #[test]
    fn a_rename_never_names_a_photo_as_the_partner_of_another() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        for name in ["a.jpg", "b.CR3", "c.jpg", "d.CR3"] {
            put(dir, name, name, 3000);
        }
        let beside = plan(dir, &rels(&["a.jpg"]), "b").unwrap();
        let partner = Conflict::Partner {
            to: "b.CR3".into(),
            from: "a.jpg".into(),
        };
        assert_eq!(beside.conflicts, [partner]);
        let shared = plan(dir, &rels(&["c.jpg", "d.CR3"]), "same").unwrap();
        assert_eq!(
            shared.conflicts,
            [Conflict::Shared {
                to: "same".into(),
                from: rels(&["c.jpg", "d.CR3"]),
            }]
        );
    }

    #[test]
    fn a_run_that_fails_on_the_way_puts_every_file_back() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        // A swap parks both, the sidecar goes straight, and then c meets a name taken since.
        put(dir, "p2.jpg", "older", 1000);
        put(dir, "p2.jpg.xmp", "older's", 1000);
        put(dir, "p1.jpg", "newer", 2000);
        put(dir, "c.jpg", "last", 3000);
        let plan = plan(dir, &rels(&["p1.jpg", "p2.jpg", "c.jpg"]), "p{seq}").unwrap();
        assert_eq!(plan.conflicts, []);
        put(dir, "p3.jpg", "made since", 4000);
        let before: Vec<(String, String)> = (names(dir).into_iter())
            .map(|n| (read(dir, &n), n))
            .collect();
        assert!(matches!(run(&plan), Err(Error::Exists(_))));
        let after: Vec<(String, String)> = (names(dir).into_iter())
            .map(|n| (read(dir, &n), n))
            .collect();
        assert_eq!(after, before, "every file is back and the journal gone");
    }
}
