//! A batch rename's journal: a hidden record of its moves in the library's root, written before
//! the first move and removed once they have landed or been put back, which the next open plays
//! back where the run's process stopped on its way.
//!
//! Its name tags the run, `.colibri-rename-<pid>-<n>.journal`, and it holds the start of the
//! run's process beside its pid, so a run still going in another window or in `colibri-cli` is
//! told from one whose pid a later process took, and the machine, boot and pid namespace it ran
//! in, since only there does `/proc` know its pid. Each move keeps its file's etag, which tells its
//! file under its new name, while a parked name is its move's own by the run's tag and the move's
//! number. The fields are separated by NULs, which no name holds.

use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{Move, Plan};
use crate::Result;
use crate::fs::{Etag, rename_new};
use crate::photo::Kind;

const PREFIX: &str = ".colibri-rename-";
const SUFFIX: &str = ".journal";

/// How long a journal from a run this process cannot see lies untouched before it is played back,
/// as a walk waits for a save's temp file.
const ELSEWHERE: Duration = Duration::from_secs(24 * 60 * 60);

/// The hidden name the run tagged `tag` parks the file of its move `i`, at `from`, under.
pub(super) fn parked(from: &Path, tag: &str, i: usize) -> PathBuf {
    from.with_file_name(format!("{PREFIX}{tag}-{i}"))
}

/// Write the journal of `plan`, run as `tag`, and answer where it lies.
pub(super) fn write(plan: &Plan, tag: &str) -> Result<PathBuf> {
    let pid = std::process::id();
    let Host { machine, boot, ns } = Host::here();
    let mut fields = vec![pid.to_string(), started(pid).unwrap_or(0).to_string()];
    fields.extend([machine, boot, ns]);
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

/// Whether `name` is a journal's.
pub(crate) fn is_journal(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(SUFFIX)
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
    let here = Host::here();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap_or_default().as_secs() as i64;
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
        // Its ctime is what ages, as a write or a sync moves it.
        let changed = entry.metadata().map_or(now, |meta| meta.ctime());
        let age = Duration::from_secs(now.saturating_sub(changed).max(0) as u64);
        if live(&journal, &here, age) {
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
#[derive(Clone)]
struct Journal {
    pid: u32,
    /// When the run's process started ([`started`]).
    start: u64,
    /// Where it ran, `None` for a journal from before that was kept.
    host: Option<Host>,
    /// Each move with the etag of its file.
    moves: Vec<(Move, Etag)>,
}

/// Where a run ran: the machine, its boot and the pid namespace, which together say whether this
/// process's `/proc` knows the run's pid. Each is empty where it does not read.
#[derive(Clone, Debug, PartialEq)]
struct Host {
    machine: String,
    boot: String,
    ns: String,
}

impl Host {
    /// This process's.
    fn here() -> Host {
        let read = |path| {
            std::fs::read_to_string(path)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let ns = std::fs::read_link("/proc/self/ns/pid").unwrap_or_default();
        Host {
            machine: read("/etc/machine-id"),
            boot: read("/proc/sys/kernel/random/boot_id"),
            ns: ns.display().to_string(),
        }
    }
}

/// Whether the run of `journal`, whose file has lain `age` untouched, may still be going, as a
/// process at `here` can tell. Its own machine, boot and pid namespace answer by its pid and start,
/// an earlier boot of this machine runs nothing, and a run elsewhere, as on another machine or
/// beside a Flatpak's sandbox, is taken as going until its journal is a day old ([`ELSEWHERE`]).
/// A journal from before the host was kept is this machine's.
fn live(journal: &Journal, here: &Host, age: Duration) -> bool {
    let by_pid = || started(journal.pid) == Some(journal.start);
    let Some(host) = &journal.host else {
        return by_pid();
    };
    let machine = !here.machine.is_empty() && host.machine == here.machine;
    match (machine, host.boot == here.boot, host.ns == here.ns) {
        (true, true, true) => by_pid(),
        (true, false, _) => false,
        _ => age < ELSEWHERE,
    }
}

/// The journal a file holds as `text`.
fn parse(text: &str) -> Option<Journal> {
    let fields: Vec<&str> = text.split('\0').collect();
    // Five fields before the moves, or two before the host was kept.
    let header = if fields.len() % 5 == 2 { 2 } else { 5 };
    let (head, fields) = fields.split_at_checked(header)?;
    let pid = head[0].parse().ok()?;
    let start = head[1].parse().ok()?;
    let host = (header == 5).then(|| Host {
        machine: head[2].to_string(),
        boot: head[3].to_string(),
        ns: head[4].to_string(),
    });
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
        .then_some(Journal {
            pid,
            start,
            host,
            moves,
        })
}

/// Bring each of `moves`' files back to its old name: each one parked or found under its new name
/// first onto the hidden name the run `tag` parks it under, then each of those home, so a swap the
/// run landed half or whole goes back too. A file whose old name is taken goes to its new one
/// instead, so nothing found in sight is left hidden. A file gone or written since, or one a
/// remount gave another inode, stays where it is. A run whose every file lies under its new name
/// had finished before its journal went, and stays so. Answers how many photos went back and
/// whether every file is home or out of reach.
fn put_back(root: &Path, tag: &str, moves: &[(Move, Etag)]) -> (usize, bool) {
    let landed = |(m, etag): &(Move, Etag)| Etag::of(&root.join(&m.to)).ok() == Some(*etag);
    if moves.iter().all(landed) {
        return (0, true);
    }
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
        // of a run stopped before e.jpg moved waits for a later open.
        std::fs::write(dir.join("d.jpg"), "c").unwrap();
        std::fs::write(dir.join("c.jpg"), "made since").unwrap();
        std::fs::write(dir.join("e.jpg"), "e").unwrap();
        let etag = |name: &str| {
            let e = Etag::of(&dir.join(name)).unwrap();
            [
                e.mtime_ns.to_string(),
                e.size.to_string(),
                e.ino.to_string(),
            ]
        };
        let ([dm, ds, di], [em, es, ei]) = (etag("d.jpg"), etag("e.jpg"));
        let moves = [
            &dm, &ds, &di, "c.jpg", "d.jpg", &em, &es, &ei, "e.jpg", "f.jpg",
        ];
        let journal = stopped(dir, &moves);
        assert_eq!(recover(dir), 0);
        assert_eq!(std::fs::read_to_string(dir.join("d.jpg")).unwrap(), "c");
        assert!(journal.exists());
        let parked = names(dir).into_iter().filter(|n| n.starts_with(PREFIX));
        assert_eq!(parked.collect::<Vec<_>>(), [".colibri-rename-7-0.journal"]);
    }

    /// This machine's run in this boot and pid namespace goes while its process does, an earlier
    /// boot's never, and a run this `/proc` cannot see, as on another machine or beside a
    /// Flatpak's sandbox, until its journal is a day old. A journal from before the host was kept
    /// is this machine's.
    #[test]
    fn a_run_goes_by_its_process_here_and_by_its_journals_age_elsewhere() {
        let lib = tempfile::tempdir().unwrap();
        std::fs::write(lib.path().join("a.jpg"), "a").unwrap();
        let plan = Plan {
            root: lib.path().to_path_buf(),
            moves: vec![Move {
                from: "a.jpg".into(),
                to: "b.jpg".into(),
            }],
            conflicts: Vec::new(),
        };
        let written = write(&plan, "7-0").unwrap();
        let ours = parse(&std::fs::read_to_string(written).unwrap()).unwrap();
        let here = Host::here();
        assert_eq!(ours.host.as_ref(), Some(&here));
        let (fresh, old) = (
            Duration::from_secs(60),
            Duration::from_secs(2 * 24 * 60 * 60),
        );
        assert!(
            live(&ours, &here, old),
            "this process, however old its journal"
        );
        let gone = Journal {
            pid: 4194304,
            ..ours.clone()
        };
        assert!(!live(&gone, &here, fresh));
        let host = |change: fn(&mut Host)| {
            let mut host = here.clone();
            change(&mut host);
            Some(host)
        };
        let rebooted = Journal {
            host: host(|h| h.boot.push('x')),
            ..ours.clone()
        };
        assert!(
            !live(&rebooted, &here, fresh),
            "an earlier boot runs nothing"
        );
        for elsewhere in [host(|h| h.machine.push('x')), host(|h| h.ns.push('x'))] {
            let journal = Journal {
                host: elsewhere,
                ..ours.clone()
            };
            assert!(live(&journal, &here, fresh) && !live(&journal, &here, old));
        }
        let before = Journal { host: None, ..gone };
        assert!(!live(&before, &here, fresh));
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
