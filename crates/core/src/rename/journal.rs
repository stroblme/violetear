//! A batch rename's journal: a hidden record of its moves in the library's root, written before
//! the first move and removed once they have landed or been put back, which the next open plays
//! back where the run's process stopped on its way.
//!
//! Its name tags the run, `.violetear-rename-<pid>-<n>.journal`, and it holds the start of the
//! run's process beside its pid, so a run still going in another window or in `violetear-cli` is
//! told from one whose pid a later process took, and the machine, boot and pid namespace it ran
//! in, the first two as hashes, since only there does `/proc` know its pid. Each move keeps its
//! file's etag, which tells its file under its new name, while a parked name is its move's own by
//! the run's tag and the move's number. The fields are separated by NULs, which no name holds.
//!
//! On a server, whose files outlive the link to them, whoever plays a journal back first writes it
//! anew as its own ([`Files::take_over`]), and every rename is sent on the condition that the
//! journal is still the one its run wrote, so one held up on the way never lands after it.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use super::{Disk, Files, Move, Plan};
use crate::Result;
use crate::fs::Etag;
use crate::photo::Kind;
use crate::sidecar;

const PREFIX: &str = ".violetear-rename-";

/// What the journals say that a run or a playing back of this process left to be played back, which
/// are not going any more though the process is, each with the walks it lies for between two tries
/// and those of them still to come.
static LEFT: LazyLock<Mutex<HashMap<String, (u32, u32)>>> = LazyLock::new(Mutex::default);

/// How long a journal from a run this process cannot see lies untouched before it is played back,
/// as a walk waits for a save's temp file.
const ELSEWHERE: Duration = Duration::from_secs(24 * 60 * 60);

/// The hidden name the run tagged `tag` parks the file of its move `i`, at `from`, under.
pub(super) fn parked(from: &Path, tag: &str, i: usize) -> PathBuf {
    from.with_file_name(format!("{PREFIX}{tag}-{i}"))
}

/// The journal this process keeps of a run, or of one it plays back.
pub(super) struct Kept {
    path: PathBuf,
    text: String,
}

impl Kept {
    /// Remove the journal of a run whose every file is where it belongs, answering whether it went.
    pub fn forget(&self, files: &impl Files) -> bool {
        let gone = files.remove(&self.path);
        if let Err(e) = &gone {
            let path = self.path.display();
            tracing::warn!("Cannot remove the rename journal {path}: {e}");
        }
        gone.is_ok()
    }

    /// Leave the journal to the next open or walk, this process's own too.
    pub fn leave(self) {
        leave(self.text, 0);
    }
}

/// Leave the journal that says `text` to the open or walk that comes after `walks` others.
fn leave(text: String, walks: u32) {
    let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    left.insert(text, (walks, walks));
}

/// Write the journal of `plan`, run as `tag`.
pub(super) fn write<F: Files>(plan: &Plan, tag: &str, files: &F) -> Result<Kept> {
    let etag = |m: &Move| Ok((m.clone(), files.etag(&plan.root.join(&m.from))?));
    let moves = plan.moves.iter().map(etag).collect::<Result<Vec<_>>>()?;
    let kept = Kept {
        path: plan.root.join(format!("{PREFIX}{tag}{}", F::JOURNAL)),
        text: text(&moves),
    };
    match files.keep(&kept.path, &kept.text) {
        Ok(()) => Ok(kept),
        Err(e) => {
            // It may lie there all the same.
            kept.leave();
            Err(e)
        }
    }
}

/// What the journal of `moves` says while this process runs them or brings them back, another
/// number each time, so taking one over moves its etag on a server that hashes the content too.
fn text(moves: &[(Move, Etag)]) -> String {
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let Host { machine, boot, ns } = Host::here();
    let mut fields = vec![pid.to_string(), started(pid).unwrap_or(0).to_string()];
    fields.extend([machine, boot, ns]);
    fields.push(WRITTEN.fetch_add(1, Ordering::Relaxed).to_string());
    for (m, etag) in moves {
        fields.extend([
            etag.mtime_ns.to_string(),
            etag.size.to_string(),
            etag.ino.to_string(),
            m.from.clone(),
            m.to.clone(),
        ]);
    }
    fields.join("\0")
}

/// Whether `name` is that of a journal of `F`'s.
pub fn is_journal<F: Files>(name: &str) -> bool {
    tag_of::<F>(name).is_some()
}

/// The tag of the run whose journal `name` is.
fn tag_of<F: Files>(name: &str) -> Option<&str> {
    name.strip_prefix(PREFIX)?.strip_suffix(F::JOURNAL)
}

/// The names in the folder `root` with how long each has lain untouched, going by its ctime, as a
/// write or a sync moves it.
pub(super) fn on_disk(root: &Path) -> Vec<(String, Duration)> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap_or_default().as_secs() as i64;
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    (entries.filter(|entry| is_journal::<Disk>(&entry.file_name().to_string_lossy())))
        .map(|entry| {
            let changed = entry.metadata().map_or(now, |meta| meta.ctime());
            let age = Duration::from_secs(now.saturating_sub(changed).max(0) as u64);
            (entry.file_name().to_string_lossy().into_owned(), age)
        })
        .collect()
}

/// Put back the files of each run in the library at `root` whose process stopped on its way,
/// and answer how many photos went back. A journal goes once every file it can reach is home, and
/// one that does not read, or leads out of the library, stays as it is.
// ponytail: two processes opening the library at once may both play one journal back, which
// renames that never overwrite keep from losing a file, though one may stay parked.
pub(crate) fn recover(root: &Path) -> usize {
    recover_in(root, &Disk)
}

/// [`recover`] in a library whose files are `files`.
pub fn recover_in<F: Files>(root: &Path, files: &F) -> usize {
    let here = Host::here();
    let mut photos = 0;
    for (name, age) in files.journals(root) {
        let Some(tag) = tag_of::<F>(&name) else {
            continue;
        };
        let path = root.join(&name);
        let said = files.load(&path).unwrap_or_default();
        let Some(journal) = parse(&said) else {
            tracing::warn!("Cannot read the rename journal {}", path.display());
            continue;
        };
        let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
        // A server may hold a file locked for long, so each try in vain doubles the wait.
        let walks = match left.get_mut(&said) {
            Some((_, wait @ 1..)) => {
                *wait -= 1;
                continue;
            }
            Some((walks, _)) => walks.saturating_mul(2).saturating_add(1),
            None if live(&journal, &here, age) => continue,
            None => 1,
        };
        drop(left);
        let kept = Kept {
            text: text(&journal.moves),
            path,
        };
        if let Err(e) = files.take_over(&kept.path, &kept.text) {
            let path = kept.path.display();
            tracing::warn!("Cannot play back the rename journal {path} yet: {e}");
            // Whether it was written the server may not have said.
            leave(said, walks);
            leave(kept.text, walks);
            continue;
        }
        let (back, home) = put_back(root, tag, &journal.moves, files);
        photos += back;
        // One that waits for a taken name is this process's own from here on, so a server's next
        // walks let it lie until violetear starts anew. On the disk it still says what its run
        // wrote, and the next open plays it back.
        if !(home && kept.forget(files)) && files.again() {
            leave(kept.text, walks);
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
/// process's `/proc` knows the run's pid. Each is empty where it does not read, and the first two are
/// hashes keyed for violetear, since a journal may lie on a server and machine-id(5) has the id
/// kept from any network.
#[derive(Clone, Debug, PartialEq)]
struct Host {
    machine: String,
    boot: String,
    ns: String,
}

impl Host {
    /// This process's.
    fn here() -> Host {
        let hashed = |path| match std::fs::read_to_string(path).unwrap_or_default().trim() {
            "" => String::new(),
            id => {
                let key =
                    blake3::derive_key("violetear 2026-12-27 rename journal host", id.as_bytes());
                blake3::Hash::from_bytes(key).to_string()
            }
        };
        let ns = std::fs::read_link("/proc/self/ns/pid").unwrap_or_default();
        Host {
            machine: hashed("/etc/machine-id"),
            boot: hashed("/proc/sys/kernel/random/boot_id"),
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
    // Six fields before the moves, five before a writing had its number, or two before the host was
    // kept.
    let header = match fields.len() % 5 {
        2 => 2,
        0 => 5,
        _ => 6,
    };
    let (head, fields) = fields.split_at_checked(header)?;
    let pid = head[0].parse().ok()?;
    let start = head[1].parse().ok()?;
    let host = (header > 2).then(|| Host {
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

/// The names a file of a run may lie under, its old one, its new one and the one it is parked under.
const HOME: usize = 0;
const NEW: usize = 1;
const PARKED: usize = 2;

/// A file of a run that lies under one of its names.
struct Found {
    names: [PathBuf; 3],
    at: usize,
}

impl Found {
    /// Rename it to its name `to` where it is not there, answering whether it then is.
    fn go(&mut self, to: usize, files: &impl Files) -> bool {
        if self.at != to && moved(&self.names[self.at], &self.names[to], files) {
            self.at = to;
        }
        self.at == to
    }

    fn is_photo(&self) -> bool {
        Kind::of(&self.names[HOME]).is_some()
    }
}

/// The files of `group` that its others go beside, its photos or a sidecar found alone.
fn leads(group: &[Found]) -> impl Iterator<Item = &Found> {
    let alone = group.first().filter(|f| !f.is_photo());
    alone
        .into_iter()
        .chain(group.iter().filter(|f| f.is_photo()))
}

/// Where the files of `moves` lie, the photos of one old stem together, each with its sidecars
/// after it, as its run listed them.
///
/// A parked file is known by its name and any other by its etag, but a sidecar beside its photo is
/// that photo's whatever its etag, as the photo may have been rated since. A photo gone or written
/// since, or one a remount gave another inode, stays where it is with the sidecars in sight.
fn found(root: &Path, tag: &str, moves: &[(Move, Etag)], files: &impl Files) -> Vec<Vec<Found>> {
    let is = |path: &Path, etag: &Etag| files.etag(path).ok().as_ref() == Some(etag);
    let stem = |path: &Path| path.with_extension("");
    let mut groups: Vec<Vec<Found>> = Vec::new();
    // Where the photo of the sidecars that follow lies.
    let mut beside: Option<usize> = None;
    for (i, (m, etag)) in moves.iter().enumerate() {
        let (from, to) = (root.join(&m.from), root.join(&m.to));
        let photo = Kind::of(&from).is_some();
        let names = [from.clone(), to, parked(&from, tag, i)];
        let by_etag = || [HOME, NEW].into_iter().find(|&at| is(&names[at], etag));
        let at = match beside {
            _ if files.holds(&names[PARKED]) => Some(PARKED),
            _ if photo => by_etag(),
            Some(at) if at != PARKED && files.holds(&names[at]) => Some(at),
            Some(_) => by_etag(),
            None => None,
        };
        let file = at.map(|at| Found { names, at });
        let joins = |group: &&mut Vec<Found>| match photo {
            true => group[0].is_photo() && stem(&group[0].names[HOME]) == stem(&from),
            false => beside.is_some(),
        };
        match groups.last_mut().filter(joins) {
            Some(group) => group.extend(file),
            None => groups.extend(file.map(|f| vec![f])),
        }
        if photo {
            beside = at;
        }
    }
    groups
}

/// Which of its names each of `groups` goes to, where those in `stuck` stay at theirs, or `None`
/// where each of its photos stays as it lies.
fn goals(
    groups: &[Vec<Found>],
    stuck: &HashMap<usize, usize>,
    files: &impl Files,
) -> Vec<Option<usize>> {
    let mut goals = vec![Some(HOME); groups.len()];
    let (mut held, mut ours, mut by_old) = (HashSet::new(), HashSet::new(), HashMap::new());
    for (g, group) in groups.iter().enumerate() {
        if let Some(&at) = stuck.get(&g) {
            goals[g] = Some(at);
            held.extend(group.iter().map(|f| &f.names[at]));
        } else {
            ours.extend(group.iter().map(|f| &f.names[f.at]));
            by_old.extend(group.iter().map(|f| (&f.names[HOME], g)));
        }
    }
    let taken = |name: &PathBuf| held.contains(name) || files.holds(name) && !ours.contains(name);
    for (g, group) in groups.iter().enumerate() {
        let stays = leads(group).all(|f| f.at == HOME) || stuck.contains_key(&g);
        if stays || !group.iter().any(|f| taken(&f.names[HOME])) {
            continue;
        }
        // The photos that make room for one another, from this one on up to names that are free.
        let (mut row, mut free, mut last) = (vec![g], true, 0);
        while let Some(&at) = row.get(last) {
            free &= !leads(&groups[at]).any(|f| taken(&f.names[NEW]));
            for next in groups[at].iter().filter_map(|f| by_old.get(&f.names[NEW])) {
                if !row.contains(next) {
                    row.push(*next);
                }
            }
            last += 1;
        }
        // Up to a taken name they have a name less than they are, so one that is parked stays so,
        // a pair parked whole before one with a photo in sight, whose name another may need.
        let parked = |f: &Found| f.at == PARKED;
        let whole = row.iter().position(|&at| leads(&groups[at]).all(parked));
        let hidden = whole.or_else(|| row.iter().position(|&at| leads(&groups[at]).any(parked)));
        let moving = if free { row.len() } else { hidden.unwrap_or(0) };
        for &at in &row[..moving] {
            goals[at] = Some(NEW);
        }
        if let Some(&at) = row.get(moving) {
            goals[at] = None;
        }
    }
    goals
}

/// Bring each of `moves`' files back to its old name: each one found under its new name first onto
/// the hidden name the run `tag` parks it under, then those and the parked ones home, so a swap the
/// run landed half or whole goes back too. A photo waits under its new name where its old one or
/// one of its sidecars' is taken, its partners and all their sidecars with it, one the run had yet
/// to move included, and where that new name is another's old one, that photo under its own new
/// name in turn, so none stays hidden while the names suffice.
/// A run whose every file lies under its new name has finished, and stays so. Answers how many
/// photos went back and whether every file is home or out of reach.
fn put_back(root: &Path, tag: &str, moves: &[(Move, Etag)], files: &impl Files) -> (usize, bool) {
    let mut groups = found(root, tag, moves, files);
    let whole = groups.iter().flatten().count() == moves.len();
    let landed = |groups: &[Vec<Found>]| whole && groups.iter().flatten().all(|f| f.at == NEW);
    if landed(&groups) {
        return (0, true);
    }
    for group in &mut groups {
        // One first rated where it waits has a sidecar that its run did not list.
        for i in (0..group.len()).rev() {
            if !group[i].is_photo() {
                continue;
            }
            let beside = |name: &PathBuf| sidecar::path_for(name);
            let names = group[i].names.each_ref().map(beside);
            let listed = group.iter().any(|f| f.names[HOME] == names[HOME]);
            let mut held = [PARKED, group[i].at].into_iter();
            if let Some(at) = held.find(|&at| !listed && files.holds(&names[at])) {
                group.insert(i + 1, Found { names, at });
            }
        }
    }

    let were: Vec<usize> = groups.iter().flatten().map(|f| f.at).collect();
    // A photo of which one file does not move, as a locked one, keeps the others beside it, so
    // the rest are planned again around it.
    let mut stuck = HashMap::new();
    let goals = loop {
        let goals = goals(&groups, &stuck, files);
        let before = stuck.len();
        for (g, (group, goal)) in groups.iter_mut().zip(&goals).enumerate() {
            let Some(goal) = *goal else {
                continue;
            };
            let mut moving = (group.iter_mut()).filter(|f| f.at != goal && f.at != PARKED);
            if let Some(at) = moving.find_map(|f| (!f.go(PARKED, files)).then_some(f.at)) {
                stuck.entry(g).or_insert(at);
            }
        }
        if stuck.len() == before {
            break goals;
        }
    };
    for (group, goal) in groups.iter_mut().zip(goals) {
        let mut beside = None;
        for file in group {
            match (beside, goal) {
                (Some(at), _) if !file.is_photo() => {
                    file.go(at, files);
                    continue;
                }
                // A name taken this moment leaves it the other one.
                (_, Some(goal)) if !file.go(goal, files) => {
                    file.go(HOME + NEW - goal, files);
                }
                _ => {}
            }
            beside = Some(file.at);
        }
    }
    let photos = (groups.iter().flatten().zip(were))
        .filter(|(f, was)| *was != HOME && f.at == HOME && f.is_photo())
        .count();
    // With every file under its new name the run has finished after all.
    if landed(&groups) {
        return (photos, true);
    }
    let waiting: Vec<&Found> = groups.iter().flatten().filter(|f| f.at != HOME).collect();
    for f in waiting.iter().filter(|_| files.stayed()) {
        let (at, home) = (f.names[f.at].display(), f.names[HOME].display());
        tracing::warn!("{at} waits for its old name {home}, which a later start may find free");
    }
    (photos, waiting.is_empty())
}

/// Rename `from` to `to` unless something holds `to`, answering whether it did and logging why
/// where it did not.
pub(super) fn moved(from: &Path, to: &Path, files: &impl Files) -> bool {
    let done = files.rename(from, to);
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
        let path = root.join(".violetear-rename-7-0.journal");
        std::fs::write(&path, format!("4194304\x000\x00{}", moves.join("\0"))).unwrap();
        path
    }

    #[test]
    fn parked_files_go_back_by_name_and_nothing_found_in_sight_is_hidden() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path();
        // A swap parked whole, whose inodes a remount has changed since.
        std::fs::write(dir.join(".violetear-rename-7-0-0"), "a").unwrap();
        std::fs::write(dir.join(".violetear-rename-7-0-1"), "b").unwrap();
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
        assert_eq!(
            parked.collect::<Vec<_>>(),
            [".violetear-rename-7-0.journal"]
        );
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
        let written = write(&plan, "7-0", &Disk).unwrap();
        let ours = parse(&written.text).unwrap();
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

    /// A journal may lie on a server, so it holds neither the machine's id nor its boot's, and no two
    /// writings of one say the same, as a server's etag may be a hash of what they say. One from
    /// before the writings were numbered still reads.
    #[test]
    fn a_journal_holds_no_raw_id_and_says_something_else_each_time() {
        let said = text(&[]);
        for id in ["/etc/machine-id", "/proc/sys/kernel/random/boot_id"] {
            let id = std::fs::read_to_string(id).unwrap_or_default();
            assert!(id.trim().is_empty() || !said.contains(id.trim()));
        }
        assert_ne!(text(&[]), said);
        let before = parse("7\x000\0machine\0boot\0ns\x001\x002\x003\0a.jpg\0b.jpg").unwrap();
        assert_eq!(before.host.unwrap().machine, "machine");
        assert_eq!(before.moves.len(), 1);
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
