//! Safe reads and atomic saves, after accent's.
//!
//! A read hands out an etag, and a save gated on it never lands over a change nobody has seen,
//! which keeps a sidecar another tool (digiKam, darktable, Syncthing) wrote meanwhile.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{Error, Result};

/// Cheap identity of a file's content, taken from `stat(2)`.
///
/// `ino` is part of it on purpose: every save replaces the file through a rename, so a save by
/// us or by Syncthing changes the inode even where mtime granularity would hide the write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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
/// `expected: None` writes whatever is there. A symlink is written through, its target replaced.
pub fn write(path: &Path, bytes: &[u8], expected: Option<Etag>) -> Result<Etag> {
    let failed = |e| Error::io(path.display(), e);
    let canonical = canonical_target(path).map_err(failed)?;
    let parent = canonical
        .parent()
        .ok_or_else(|| Error::Io(format!("{} has no parent", path.display())))?;

    let existing = std::fs::metadata(&canonical).ok();
    let mut tmp = temp_file(parent, existing.as_ref()).map_err(failed)?;
    tmp.write_all(bytes).map_err(failed)?;
    tmp.as_file().sync_all().map_err(failed)?;
    if let Some(m) = &existing {
        keep_owner(tmp.path(), m, &canonical);
    }

    let _turn = turn(&canonical);
    // ponytail: no directory fsync after the rename. The rename is atomic, so a crash can only
    // lose the whole save, never half of it.
    if let Some(expected) = expected {
        unchanged(&canonical, path, expected)?;
    }
    // A temp file that does not land is removed as it drops.
    let file = tmp
        .persist(&canonical)
        .map_err(|e| Error::io(path.display(), e.error))?;
    Ok(Etag::from_meta(&file.metadata().map_err(failed)?))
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

/// A save's temp file in `parent`, with `existing`'s mode or 0666 for a new file, less the umask.
fn temp_file(
    parent: &Path,
    existing: Option<&std::fs::Metadata>,
) -> io::Result<tempfile::NamedTempFile> {
    let mode = existing.map_or(0o666, |m| m.mode() & 0o777);
    tempfile::Builder::new()
        .prefix(".colibri-")
        .permissions(std::fs::Permissions::from_mode(mode))
        .tempfile_in(parent)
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
}
