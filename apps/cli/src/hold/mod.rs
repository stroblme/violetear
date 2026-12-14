//! Shells that outlive the window, after accent's holder. One holder a user and machine owns each
//! shell's pty and a model of its screen, and `attach` relays a terminal tab to it, so closing the
//! tab's window only detaches and the next attach replays the screen. Its socket and lock live in
//! `$TMPDIR/colibri-<uid>/`, so a run on a scratch `TMPDIR` never reaches the user's shells.

pub mod client;
pub mod daemon;
mod protocol;
mod screen;

use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// What `attach` exits with when it fails on its own account, so its tab stays to say why.
pub const FAILED: i32 = 254;

/// Bumped only for a change of the wire that an older holder cannot read.
const SOCKET: &str = "hold-1.sock";
const LOCK: &str = "hold-1.lock";

/// Make the private `$TMPDIR/colibri-<uid>`, refusing one that others can reach.
fn dir() -> io::Result<PathBuf> {
    // SAFETY: `getuid` takes nothing and cannot fail.
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir().join(format!("colibri-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    // `symlink_metadata`: a symlink planted under our name is not our directory.
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        let why = format!("{} is not a private directory of this user", dir.display());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    Ok(dir)
}

/// Take a lock whatever a panicking connection left it as, so one panic cannot end every shell.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
