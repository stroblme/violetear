//! A batch rename's journal: a hidden record of its moves in the library's root, written before
//! the first move and removed once they have landed or been put back, which the next open plays
//! back where the run's process stopped on its way.
//!
//! Its name tags the run, `.colibri-rename-<pid>-<n>.journal`, and it holds the start of the
//! run's process beside its pid, so a run still going in another window or in `colibri-cli` is
//! told from one whose pid a later process took. Each move keeps its file's etag, which finds the
//! file under any name the run gave it. The fields are separated by NULs, which no name holds.

use std::path::{Path, PathBuf};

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
/// and answer how many photos went back. A journal goes once every file it finds is back, and
/// one that does not read stays as it is.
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
    let moves = moves.collect::<Option<_>>()?;
    Some(Journal { pid, start, moves })
}

/// Bring each of `moves`' files back to its old name, wherever its etag finds it: each one away
/// from it first onto the hidden name the run `tag` parks it under, then each of those home, so a
/// swap the run landed half or whole goes back too. A file gone or written since stays where it
/// is. Answers how many photos went back and whether every file found is home.
fn put_back(root: &Path, tag: &str, moves: &[(Move, Etag)]) -> (usize, bool) {
    let mut away = Vec::new();
    let mut home = true;
    for (i, (m, etag)) in moves.iter().enumerate() {
        let (from, to) = (root.join(&m.from), root.join(&m.to));
        let parked = parked(&from, tag, i);
        match [&from, &parked, &to]
            .iter()
            .position(|p| Etag::of(p).ok() == Some(*etag))
        {
            Some(0) | None => {}
            Some(1) => away.push((parked, from)),
            Some(_) if moved(&to, &parked) => away.push((parked, from)),
            Some(_) => home = false,
        }
    }
    let mut photos = 0;
    for (parked, from) in away {
        match moved(&parked, &from) {
            true => photos += usize::from(Kind::of(&from).is_some()),
            false => home = false,
        }
    }
    (photos, home)
}

/// Rename `from` to `to` unless something holds `to`, answering whether it did and logging why
/// where it did not.
fn moved(from: &Path, to: &Path) -> bool {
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
