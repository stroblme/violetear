//! Shells that outlive the window, after accent's holder. One holder a user and machine owns each
//! shell's pty and a model of its screen, and `attach` relays a terminal tab to it, so closing the
//! tab's window only detaches and the next attach replays the screen. Its socket and lock live in
//! `/tmp/violetear-<uid>/`, whatever `TMPDIR` the app or a shell runs with. `$VIOLETEAR_HOLD_DIR`
//! names another folder, as `build-aux/headless.sh` does, so a run there never reaches the user's
//! shells.

pub mod client;
pub mod daemon;
mod protocol;
mod screen;

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// What `attach` exits with when it fails on its own account, so its tab stays to say why.
pub const FAILED: i32 = 254;

/// What `attach` exits with where another terminal shows the shell or takes it over, so its tab
/// goes without forgetting the shell.
pub const TAKEN: i32 = 253;

/// Bumped only for a change of the wire that an older holder cannot read.
const SOCKET: &str = "hold-1.sock";
const LOCK: &str = "hold-1.lock";

/// The holder's folder, made private to this user.
fn dir() -> io::Result<PathBuf> {
    // SAFETY: `getuid` takes nothing and cannot fail.
    let uid = unsafe { libc::getuid() };
    let chosen = std::env::var_os("VIOLETEAR_HOLD_DIR");
    // ponytail: up to 0.2 the folder followed `TMPDIR`, so a holder still running there keeps its
    // shells until the last one ends. This goes once no such holder can be left.
    if chosen.is_none() {
        let before = std::env::temp_dir().join(format!("violetear-{uid}"));
        if private(&before, uid).is_ok() && UnixStream::connect(before.join(SOCKET)).is_ok() {
            return Ok(before);
        }
    }
    let dir = place(chosen, uid);
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    private(&dir, uid)?;
    Ok(dir)
}

/// The folder `chosen` by `$VIOLETEAR_HOLD_DIR`, else the user's own. One set but empty is no
/// folder and fails, since a script that lost its scratch directory must not reach the user's
/// shells.
fn place(chosen: Option<OsString>, uid: u32) -> PathBuf {
    chosen.map_or_else(|| format!("/tmp/violetear-{uid}").into(), PathBuf::from)
}

/// Refuse a folder that others can reach.
fn private(dir: &Path, uid: u32) -> io::Result<()> {
    // `symlink_metadata`: a symlink planted under our name is not our directory.
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        let why = format!("{} is not a private directory of this user", dir.display());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    Ok(())
}

/// Take a lock whatever a panicking connection left it as, so one panic cannot end every shell.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_users_own_or_the_one_named_and_fits_a_socket() {
        let own = place(None, u32::MAX);
        assert_eq!(own, Path::new("/tmp/violetear-4294967295"));
        // `sun_path` holds 108 bytes, the closing NUL among them.
        assert!(own.join(SOCKET).as_os_str().len() < 108);
        assert_eq!(
            place(Some("/tmp/x/hold".into()), 1),
            Path::new("/tmp/x/hold")
        );
        assert_eq!(place(Some("".into()), 1), Path::new(""));
    }
}
