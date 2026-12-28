//! Safe reads and atomic saves, after accent's.
//!
//! A read hands out an etag, and a save gated on it never lands over a change nobody has seen,
//! which keeps a sidecar another tool (digiKam, darktable, Syncthing) wrote meanwhile.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use crate::{Error, Result};

/// Cheap identity of a file's content, taken from `stat(2)`.
///
/// `ino` is part of it on purpose: every save replaces the file through a rename, so a save by
/// us or by Syncthing changes the inode even where mtime granularity would hide the write.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Etag {
    pub mtime_ns: i64,
    pub size: u64,
    pub ino: u64,
}

impl Etag {
    /// Stat `path`, following symlinks.
    pub fn of(path: &Path) -> Result<Etag> {
        let meta = std::fs::metadata(path).map_err(|e| Error::io(path.display(), e))?;
        Ok(Etag::from_meta(&meta))
    }

    /// The etag of a file already open, which a path could have been renamed away from since.
    pub fn from_meta(m: &std::fs::Metadata) -> Etag {
        Etag {
            mtime_ns: m.mtime() * 1_000_000_000 + m.mtime_nsec(),
            size: m.size(),
            ino: m.ino(),
        }
    }
}

/// The bytes of the file at `path` and the etag to hand back to [`write`], both taken through
/// one handle, so they belong to the same inode however the path is renamed meanwhile.
pub fn read(path: &Path) -> Result<(Vec<u8>, Etag)> {
    let failed = |e| Error::io(path.display(), e);
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    if !meta.is_file() {
        return Err(Error::Io(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut bytes = Vec::with_capacity(meta.size() as usize);
    file.read_to_end(&mut bytes).map_err(failed)?;
    Ok((bytes, Etag::from_meta(&meta)))
}

/// Write `bytes` to `path` atomically, refusing with [`Error::ChangedOnDisk`] if the file changed
/// since `expected`, and returning the new file's etag for the next save.
///
/// A temp file beside the target is written, synced, given the target's mode and owner and
/// renamed over it, so a crash leaves the old file or the new one and never half of either.
/// `expected: None` writes whatever is there, and [`write_new`] writes where nothing is. A symlink
/// is written through, its target replaced.
pub fn write(path: &Path, bytes: &[u8], expected: Option<Etag>) -> Result<Etag> {
    stage(path, bytes, expected)?.land()
}

/// Write `bytes` to `path` where nothing is, as a new sidecar or export is, refusing a file made
/// there meanwhile, a dangling link included, as [`Error::Exists`], and returning the new file's
/// etag.
///
/// The temp file beside `path` is synced and renamed into place by `land`, so a refusal keeps
/// what the other file holds.
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<Etag> {
    stage_new(path, bytes)?.land()
}

/// A save's bytes written and synced in a temp file beside the file they are for, and not yet
/// renamed into its place, so a save of two files has both ready, and checks the second, before
/// the first lands. A temp file that does not land is removed as it drops.
pub struct Staged {
    tmp: tempfile::NamedTempFile,
    path: PathBuf,
    canonical: PathBuf,
    /// The etag the file it replaces must still have, any file with `None`.
    expected: Option<Etag>,
    /// Whether it lands only where nothing is, as [`write_new`] writes.
    new: bool,
}

/// `bytes` staged to land over `path` as [`write`] writes them.
pub fn stage(path: &Path, bytes: &[u8], expected: Option<Etag>) -> Result<Staged> {
    staged(path, bytes, expected, false)
}

/// `bytes` staged to land at `path` where nothing is, as [`write_new`] writes them.
pub fn stage_new(path: &Path, bytes: &[u8]) -> Result<Staged> {
    staged(path, bytes, None, true)
}

fn staged(path: &Path, bytes: &[u8], expected: Option<Etag>, new: bool) -> Result<Staged> {
    let failed = |e| Error::io(path.display(), e);
    let (canonical, existing) = match new {
        // A new file's temp file lies beside its name and takes a new file's mode, whatever was
        // made at that name meanwhile.
        true => (path.to_path_buf(), None),
        false => {
            let canonical = canonical_target(path).map_err(failed)?;
            let existing = std::fs::metadata(&canonical).ok();
            (canonical, existing)
        }
    };
    let parent = canonical
        .parent()
        .ok_or_else(|| Error::Io(format!("{} has no parent", path.display())))?;
    let mut tmp = temp_file(parent, existing.as_ref()).map_err(failed)?;
    tmp.as_file_mut().write_all(bytes).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    if let Some(m) = &existing {
        keep_owner(tmp.path(), m, &canonical);
    }
    Ok(Staged {
        tmp,
        path: path.to_path_buf(),
        canonical,
        expected,
        new,
    })
}

impl Staged {
    /// Refuse now what [`Self::land`] would refuse as things stand, a file changed since its
    /// etag or one made where a new file goes.
    pub fn check(&self) -> Result<()> {
        if self.new && self.path.symlink_metadata().is_ok() {
            return Err(Error::Exists(self.path.display().to_string()));
        }
        match self.expected {
            Some(expected) => check(&self.path, expected),
            None => Ok(()),
        }
    }

    /// Rename the temp file into place, refusing as [`write`] or [`write_new`] would, and
    /// return the new file's etag.
    pub fn land(self) -> Result<Etag> {
        let Staged {
            tmp,
            path,
            canonical,
            expected,
            new,
        } = self;
        let failed = |e| Error::io(path.display(), e);
        let file = match new {
            true => {
                let (file, temp) = tmp.into_parts();
                land(temp, &path)?;
                file
            }
            false => {
                let _turn = turn(&canonical);
                // ponytail: no directory fsync after the rename. The rename is atomic, so a crash
                // can only lose the whole save, never half of it.
                if let Some(expected) = expected {
                    unchanged(&canonical, &path, expected)?;
                }
                // A temp file that does not land is removed as it drops.
                tmp.persist(&canonical).map_err(|e| failed(e.error))?
            }
        };
        Ok(Etag::from_meta(&file.metadata().map_err(failed)?))
    }
}

/// Refuse with [`Error::ChangedOnDisk`] unless the file at `path` still has `expected`'s etag,
/// as a save of two files checks the second before the first lands.
pub fn check(path: &Path, expected: Etag) -> Result<()> {
    let canonical = canonical_target(path).map_err(|e| Error::io(path.display(), e))?;
    let _turn = turn(&canonical);
    unchanged(&canonical, path, expected)
}

/// An empty temp file of a save's in the folder `parent`, made where it is missing, for another
/// process to fill. It goes as it drops, or as a day-old leftover where this process is killed.
pub fn empty_in(parent: &Path) -> Result<tempfile::TempPath> {
    std::fs::create_dir_all(parent).map_err(|e| Error::io(parent.display(), e))?;
    let temp = temp_file(parent, None).map_err(|e| Error::io(parent.display(), e))?;
    Ok(temp.into_temp_path())
}

/// Remove the file at `path`, refusing with [`Error::ChangedOnDisk`] if it changed since
/// `expected`, so a file another tool wrote meanwhile stays.
pub fn remove(path: &Path, expected: Etag) -> Result<()> {
    let failed = |e| Error::io(path.display(), e);
    let canonical = canonical_target(path).map_err(failed)?;
    let _turn = turn(&canonical);
    unchanged(&canonical, path, expected)?;
    std::fs::remove_file(path).map_err(failed)
}

/// Rename `from` to `to` unless something holds `to`, refusing a taken name as [`Error::Exists`].
pub fn rename_new(from: &Path, to: &Path) -> Result<()> {
    rename_noreplace(from, to).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => Error::Exists(to.display().to_string()),
        _ => Error::io(from.display(), e),
    })
}

/// Move `from` to `to` where nothing is by a rename, making `to`'s folders as needed, and answer
/// `false` where the two are on different filesystems, which a rename cannot cross.
pub fn move_new(from: &Path, to: &Path) -> Result<bool> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::io(to.display(), e))?;
    }
    match rename_noreplace(from, to) {
        Ok(()) => Ok(true),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(Error::Exists(to.display().to_string()))
        }
        Err(e) => Err(Error::io(from.display(), e)),
    }
}

/// How much [`copy_new`] copies before it tells its caller, a few hundredths of a second from a
/// card that four copies share. Tests copy a few bytes at a time, to stop one part way.
const CHUNK: u64 = if cfg!(test) { 4 } else { 1 << 20 };

/// Copy `from` to `to` where nothing is, making `to`'s folders as needed and keeping `from`'s
/// mtime, refusing a taken name as [`Error::Exists`].
///
/// The copy is written to a temp file beside `to`, synced and renamed into place by `land`, so a
/// crash or a refusal never leaves half a file under `to`'s name. It goes
/// [`CHUNK`] bytes at a time, each a `copy_file_range` that btrfs and XFS answer with a reflink, and
/// `copied` is told each chunk's bytes, its `false` stopping the copy as [`Error::Cancelled`].
pub fn copy_new(from: &Path, to: &Path, mut copied: impl FnMut(u64) -> bool) -> Result<()> {
    let failed = |e| Error::io(to.display(), e);
    let parent = to
        .parent()
        .ok_or_else(|| Error::Io(format!("{} has no parent", to.display())))?;
    std::fs::create_dir_all(parent).map_err(failed)?;
    let source = std::fs::File::open(from).map_err(|e| Error::io(from.display(), e))?;
    let modified =
        (source.metadata().and_then(|m| m.modified())).map_err(|e| Error::io(from.display(), e))?;
    // A new file's mode, never the 0755 a FAT card hands every file.
    let mut tmp = temp_file(parent, None).map_err(failed)?;
    loop {
        let n = io::copy(&mut (&source).take(CHUNK), tmp.as_file_mut()).map_err(failed)?;
        if n == 0 {
            break;
        }
        // A temp file that does not land is removed as it drops.
        if !copied(n) {
            return Err(Error::Cancelled);
        }
    }
    tmp.as_file().set_modified(modified).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    land(tmp.into_parts().1, to)
}

/// Rename the temp file `temp` to `to` unless something holds `to`, refusing a taken name as
/// [`Error::Exists`] and naming `to` in any other error, since the temp file's name means nothing
/// to whoever reads it. A temp file that does not land is removed as it drops.
pub(crate) fn land(temp: tempfile::TempPath, to: &Path) -> Result<()> {
    rename_noreplace(&temp, to).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => Error::Exists(to.display().to_string()),
        _ => Error::io(to.display(), e),
    })?;
    let _ = temp.keep();
    Ok(())
}

/// Rename `from` to `to` unless something holds `to`, a dangling link included, after accent.
///
/// The rename itself refuses a taken name (`renameat2`'s `RENAME_NOREPLACE`), so a file made there
/// a moment before is never written over. Where the filesystem or the kernel cannot refuse it (NFS,
/// a FUSE daemon without the flag), a check goes first instead, which a file made in between still
/// beats.
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes());
        let (c_from, c_to) = (c(from)?, c(to)?);
        // SAFETY: both paths are NUL-terminated and outlive the call. The system call goes direct,
        // since the musl a static `violetear-cli` links has no `renameat2` wrapper.
        let done = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                c_from.as_ptr(),
                libc::AT_FDCWD,
                c_to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if done == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if !matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
            return Err(e);
        }
    }
    if to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

/// Give `tmp` the mode and owner of `existing`, the file it is to replace.
fn keep_owner(tmp: &Path, existing: &std::fs::Metadata, canonical: &Path) {
    // Neither may fail the save: exFAT and SMB have no POSIX mode to set, and chown works only as
    // root or on a file we already own.
    if let Err(e) = std::fs::set_permissions(tmp, existing.permissions()) {
        tracing::debug!("{}: keeping the temp file's mode: {e}", canonical.display());
    }
    let _ = std::os::unix::fs::chown(tmp, Some(existing.uid()), Some(existing.gid()));
}

/// Refuse unless the file at `canonical` still has `expected`'s etag. Called holding [`turn`],
/// which the rename after it needs too.
fn unchanged(canonical: &Path, path: &Path, expected: Etag) -> Result<()> {
    match std::fs::metadata(canonical) {
        Ok(m) if Etag::from_meta(&m) != expected => Err(Error::ChangedOnDisk {
            current: Etag::from_meta(&m),
        }),
        Ok(_) => Ok(()),
        // Gone before the save: nothing is written over a file nobody has seen go.
        Err(_) => Err(Error::NotFound(path.display().to_string())),
    }
}

/// How many random letters and digits follow a save's temp file's `.violetear-`.
const RANDOM: usize = 6;

/// How long a save's temp file lies untouched before a walk takes it for a crash's leftover.
const LEFT: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether `name`, with `meta`, is a save's temp file ([`temp_file`]) or a small copy's copy
/// (`import::SMALL`) that a crash or a kill left behind, untouched for a day before `now`.
///
/// Its ctime is what ages, since every write moves it, while [`copy_new`] gives its temp file the
/// source's old mtime before the sync, so a save still running elsewhere keeps its file. A batch
/// rename's `.violetear-rename-…` holds a photo or its journal, and never matches.
pub(crate) fn left_behind(name: &str, meta: &std::fs::Metadata, now: SystemTime) -> bool {
    let random = name.strip_prefix(".violetear-");
    let ours = random
        .is_some_and(|r| r.len() == RANDOM && r.bytes().all(|b| b.is_ascii_alphanumeric()))
        || name.starts_with(crate::import::SMALL);
    let since = (now.duration_since(SystemTime::UNIX_EPOCH)).unwrap_or_default();
    ours && meta.is_file() && meta.ctime() < since.saturating_sub(LEFT).as_secs() as i64
}

/// A save's temp file in `parent`, with `existing`'s mode or 0666 for a new file, less the umask.
fn temp_file(
    parent: &Path,
    existing: Option<&std::fs::Metadata>,
) -> io::Result<tempfile::NamedTempFile> {
    let mode = existing.map_or(0o666, |m| m.mode() & 0o777);
    tempfile::Builder::new()
        .prefix(".violetear-")
        .rand_bytes(RANDOM)
        .permissions(std::fs::Permissions::from_mode(mode))
        .tempfile_in(parent)
        // `tempfile` puts the temp file's own name after its errors, which tells the user nothing.
        .map_err(|e| match e.to_string().split_once(" at path ") {
            Some((why, _)) => io::Error::new(e.kind(), why),
            None => e,
        })
}

/// Serialise a file's etag check and rename within this process. Fixed lock stripes avoid a
/// registry of paths, and a collision waits only for another check and rename.
fn turn(canonical: &Path) -> MutexGuard<'static, ()> {
    static TURNS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    let mut hash = DefaultHasher::new();
    canonical.hash(&mut hash);
    // The lock guards no data, so a save that panicked holding it left nothing to distrust.
    TURNS[hash.finish() as usize % TURNS.len()]
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// `canonicalize()`, tolerating a file that does not exist yet by resolving its parent.
fn canonical_target(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "path has no file name")
            })?;
            let parent = match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            Ok(parent.canonicalize()?.join(name))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_keeps_the_mode_and_refuses_a_stale_etag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg.xmp");
        let first = write(&path, b"one", None).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let (bytes, read_at) = read(&path).unwrap();
        assert_eq!(bytes, b"one");

        let second = write(&path, b"two", Some(read_at)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);

        assert_eq!(
            write(&path, b"three", Some(first)),
            Err(Error::ChangedOnDisk { current: second })
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_new_file_never_lands_on_a_taken_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg.xmp");
        write_new(&path, b"ours").unwrap();
        assert_eq!(
            write_new(&path, b"again"),
            Err(Error::Exists(path.display().to_string()))
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"ours");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_save_names_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, "jpeg").unwrap();
        let path = file.join("b.jpg");
        assert_eq!(
            write_new(&path, b"b").unwrap_err().to_string(),
            format!("{}: Not a directory (os error 20)", path.display())
        );
        // The rename fails where the temp file was written fine, and names the destination.
        let long = dir.path().join("a".repeat(300));
        let failed = write_new(&long, b"b").unwrap_err().to_string();
        assert!(failed.starts_with(&*long.to_string_lossy()), "{failed}");
        assert!(!failed.contains(".violetear-"), "{failed}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
