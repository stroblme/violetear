//! A batch rename's journal: a hidden record of its moves in the library's root, written before
//! the first move and removed once they have landed or been put back, which the next open plays
//! back where the run's process stopped on its way.
//!
//! Its name tags the run, `.colibri-rename-<pid>-<n>.journal`, and it holds the start of the
//! run's process beside its pid, so a run still going in another window or in `colibri-cli` is
//! told from one whose pid a later process took. Each move keeps its file's etag, which tells its
//! file under its new name, while a parked name is its move's own by the run's tag and the move's
//! number. The fields are separated by NULs, which no name holds.

use std::path::{Component, Path, PathBuf};

use super::{Move, Plan};
use crate::Result;
use crate::fs::{Etag, rename_new};
use crate::photo::Kind;

const PREFIX: &str = ".colibri-rename-";
const SUFFIX: &str = ".journal";

/// The hidden name the run tagged `tag` parks the file of its move `i`, at `from`, under.
pub(super) fn parked(from: &Path, tag: &str, i: usize) -> PathBuf {
    from.with_file_name(format!("{PREFIX}{tag}-{i}"))
}

/// Write the journal of `plan`, run as `tag`, and answer where it lies.
pub(super) fn write(plan: &Plan, tag: &str) -> Result<PathBuf> {
    let pid = std::process::id();
    let mut fields = vec![pid.to_string(), started(pid).unwrap_or(0).to_string()];
    for m in &plan.moves {
        let etag = Etag::of(&plan.root.join(&m.from))?;
        fields.extend([
            etag.mtime_ns.to_string(),
            etag.size.to_string(),
            etag.ino.to_string(),
            m.from.clone(),
            m.to.clone(),
        ]);
    }
    let path = plan.root.join(format!("{PREFIX}{tag}{SUFFIX}"));
    crate::fs::write_new(&path, fields.join("\0").as_bytes())?;
    Ok(path)
}

/// Put back the files of each run in the library at `root` whose process stopped on its way,
/// and answer how many photos went back. A journal goes once every file it can reach is home, and
/// one that does not read, or leads out of the library, stays as it is.
// ponytail: two processes opening the library at once may both play one journal back, which
// renames that never overwrite keep from losing a file, though one may stay parked.
pub(crate) fn recover(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut photos = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(tag) = name
            .strip_prefix(PREFIX)
            .and_then(|n| n.strip_suffix(SUFFIX))
        else {
            continue;
        };
        let path = entry.path();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let Some(journal) = parse(&text) else {
            tracing::warn!("Cannot read the rename journal {}", path.display());
            continue;
        };
        if started(journal.pid) == Some(journal.start) {
            continue;
        }
        let (back, home) = put_back(root, tag, &journal.moves);
        photos += back;
        if home && let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!("Cannot remove the rename journal {}: {e}", path.display());
        }
    }
    photos
}

/// What a journal holds.
struct Journal {
    pid: u32,
    /// When the run's process started ([`started`]).
    start: u64,
    /// Each move with the etag of its file.
    moves: Vec<(Move, Etag)>,
}

/// The journal a file holds as `text`.
fn parse(text: &str) -> Option<Journal> {
    let mut fields = text.split('\0');
    let pid = fields.next()?.parse().ok()?;
    let start = fields.next()?.parse().ok()?;
    let fields: Vec<&str> = fields.collect();
    let (moves, []) = fields.as_chunks::<5>() else {
        return None;
    };
    let moves = moves.iter().map(|[mtime_ns, size, ino, from, to]| {
        let etag = Etag {
            mtime_ns: mtime_ns.parse().ok()?,
            size: size.parse().ok()?,
            ino: ino.parse().ok()?,
        };
        let (from, to) = (from.to_string(), to.to_string());
        Some((Move { from, to }, etag))
    });
    let moves: Vec<(Move, Etag)> = moves.collect::<Option<_>>()?;
    // Anyone may leave a journal in a library, so none leads out of it.
    let inside = |rel: &str| {
        let mut parts = Path::new(rel).components().peekable();
        parts.peek().is_some() && parts.all(|c| matches!(c, Component::Normal(_)))
    };
    (moves.iter())
        .all(|(m, _)| inside(&m.from) && inside(&m.to))
        .then_some(Journal { pid, start, moves })
}

/// Bring each of `moves`' files back to its old name: each one parked or found under its new name
/// first onto the hidden name the run `tag` parks it under, then each of those home, so a swap the
/// run landed half or whole goes back too. A file whose old name is taken goes to its new one
/// instead, so nothing found in sight is left hidden. A file gone or written since, or one a
/// remount gave another inode, stays where it is. Answers how many photos went back and whether
/// every file is home or out of reach.
fn put_back(root: &Path, tag: &str, moves: &[(Move, Etag)]) -> (usize, bool) {
    let mut away = Vec::new();
    let mut home = true;
    for (i, (m, etag)) in moves.iter().enumerate() {
        let (from, to) = (root.join(&m.from), root.join(&m.to));
        let parked = parked(&from, tag, i);
        let at = |path: &Path| Etag::of(path).ok() == Some(*etag);
        if parked.symlink_metadata().is_ok() {
            away.push((parked, from, to));
        } else if !at(&from) && at(&to) {
            match moved(&to, &parked) {
                true => away.push((parked, from, to)),
                false => home = false,
            }
        }
    }
    let mut photos = 0;
    for (parked, from, to) in away {
        if moved(&parked, &from) {
            photos += usize::from(Kind::of(&from).is_some());
        } else {
            home = false;
            moved(&parked, &to);
        }
    }
    (photos, home)
}

/// Rename `from` to `to` unless something holds `to`, answering whether it did and logging why
/// where it did not.
pub(super) fn moved(from: &Path, to: &Path) -> bool {
    let done = rename_new(from, to);
    if let Err(e) = &done {
        let (from, to) = (from.display(), to.display());
        tracing::error!("Cannot put {from} back as {to}: {e}");
    }
    done.is_ok()
}

/// When the process `pid` started, in clock ticks after boot, `None` where none runs.
fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Its name in parentheses may hold spaces, so the fields count from after it, the start
    // being the 22nd of them all.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = (std::fs::read_dir(dir).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The journal of a run whose process has gone, a pid above the kernel's largest, with the
    /// moves `from`, `to` and etag fields of `moves`.
    fn stopped(root: &Path, moves: &[&str]) -> PathBuf {
        let path = root.join(".colibri-rename-7-0.journal");
        std::fs::write(&path, format!("4194304\x000\x00{}", moves.join("\0"))).unwrap();
        path
    }

    #[test]
    fn parked_files_go_back_by_name_and_nothing_found_in_sight_is_hidden() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        // A swap parked whole, whose inodes a remount has changed since.
        std::fs::write(dir.join(".colibri-rename-7-0-0"), "a").unwrap();
        std::fs::write(dir.join(".colibri-rename-7-0-1"), "b").unwrap();
        let journal = stopped(
            dir,
            &[
                "0", "0", "0", "a.jpg", "b.jpg", "0", "0", "0", "b.jpg", "a.jpg",
            ],
        );
        assert_eq!(recover(dir), 2);
        assert_eq!(names(dir), ["a.jpg", "b.jpg"]);
        assert_eq!(std::fs::read_to_string(dir.join("a.jpg")).unwrap(), "a");
        assert!(!journal.exists());

        // A file made at the old name since keeps the photo under its new one, and the journal
        // for a later open.
        std::fs::write(dir.join("d.jpg"), "c").unwrap();
        std::fs::write(dir.join("c.jpg"), "made since").unwrap();
        let e = Etag::of(&dir.join("d.jpg")).unwrap();
        let (m, s, i) = (
            e.mtime_ns.to_string(),
            e.size.to_string(),
            e.ino.to_string(),
        );
        let journal = stopped(dir, &[&m, &s, &i, "c.jpg", "d.jpg"]);
        assert_eq!(recover(dir), 0);
        assert_eq!(std::fs::read_to_string(dir.join("d.jpg")).unwrap(), "c");
        assert!(journal.exists());
        let parked = names(dir).into_iter().filter(|n| n.starts_with(PREFIX));
        assert_eq!(parked.collect::<Vec<_>>(), [".colibri-rename-7-0.journal"]);
    }

    #[test]
    fn a_journal_leading_out_of_the_library_is_not_played() {
        let lib = tempfile::tempdir().unwrap();
        let root = lib.path().join("library");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("in.jpg"), "x").unwrap();
        let e = Etag::of(&root.join("in.jpg")).unwrap();
        let (m, s, i) = (
            e.mtime_ns.to_string(),
            e.size.to_string(),
            e.ino.to_string(),
        );
        let journal = stopped(&root, &[&m, &s, &i, "../out.jpg", "in.jpg"]);
        assert_eq!(recover(&root), 0);
        assert!(root.join("in.jpg").exists() && journal.exists());
        assert_eq!(names(lib.path()), ["library"]);
    }
}
