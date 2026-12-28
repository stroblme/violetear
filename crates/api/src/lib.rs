//! A violetear library on a host over ssh, after accent's remote vaults.
//!
//! The host runs `violetear-cli serve`, uploaded over an ssh ControlMaster, which opens the
//! library there and answers JSON-RPC over the session's stdio (`rpc`). [`RemoteLibrary`] is the
//! window's side, with the reads and writes of `violetear_core::Library`, and the bytes of a photo
//! or a thumbnail come by `cat`, a batch of thumbnails by one `tar`, over the same master into a
//! local cache keyed by etag (`transfer`). `ssh` builds the ssh command lines and makes the host ready.

pub mod remote;
pub mod rpc;
pub mod ssh;
pub mod transfer;

#[cfg(test)]
mod tests;

use std::sync::{Mutex, MutexGuard, PoisonError};

pub use remote::RemoteLibrary;

/// What a remote call fails with: the library's own error, its kind kept across the wire, or
/// what only a link meets. Each message completes "Cannot <what>: <why>", as the core's do.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub enum Error {
    /// What the library on the host answered.
    #[error(transparent)]
    Core(#[from] violetear_core::Error),
    /// The connection to the host closed, or a call went out on one that had.
    #[error("{0}")]
    Lost(String),
    /// The host cannot serve the library: a machine the server is not built for, or a root the
    /// server cannot open.
    #[error("{0}")]
    Refused(String),
    /// The server refused the login, so the window asks for it again.
    #[error("{0}")]
    Login(String),
    /// ssh or a command on the host failed, or a call ran out of time.
    #[error("{0}")]
    Remote(String),
    /// The host's server has no such method, an older build than the window's.
    #[error("the host's violetear-cli has no method {0}")]
    UnknownMethod(String),
    /// A request or an answer that does not read.
    #[error("{0}")]
    Protocol(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// `e` as the core's code takes it: the core's own errors kept, ChangedOnDisk above all, and the
/// others as the I/O they are.
pub fn to_core(e: Error) -> violetear_core::Error {
    match e {
        Error::Core(e) => e,
        e => violetear_core::Error::Io(e.to_string()),
    }
}

/// A lock that a panic on another thread leaves as usable as it was.
pub(crate) fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
