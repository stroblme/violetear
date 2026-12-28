//! The core's one error type.
//!
//! Callers match the kind, and each message completes "Cannot <what>: <why>", its context
//! formatted where the error is made.

use std::fmt::Display;

use crate::fs::Etag;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
pub enum Error {
    /// The requested file or folder does not exist.
    #[error("{0} does not exist")]
    NotFound(String),
    /// A save refused because the file changed since it was read; `current` is what is there now.
    #[error("the file changed on disk since it was read")]
    ChangedOnDisk { current: Etag },
    #[error("{0}")]
    Io(String),
    /// A sidecar that does not read as XMP, or Lightroom's that changed on disk once violetear's
    /// own was written.
    #[error("{0}")]
    Sidecar(String),
    /// A photo's embedded metadata that does not read.
    #[error("{0}")]
    Exif(String),
    /// Pixels that do not decode.
    #[error("{0}")]
    Decode(String),
    /// A thumbnail that cannot be made or cached.
    #[error("{0}")]
    Thumb(String),
    /// The index or its worker.
    #[error("{0}")]
    Library(String),
    /// A `config.toml` that does not read.
    #[error("{0}")]
    Config(String),
    /// A save refused because its destination exists and writing over it was not asked for.
    #[error("{0} already exists")]
    Exists(String),
    /// A save refused because it would write a photo over itself, which only Overwrite Original
    /// does.
    #[error("{0} would be saved over itself")]
    Itself(String),
    /// Pixels that do not encode into the format asked for.
    #[error("{0}")]
    Encode(String),
    /// A name template that does not parse or makes no usable name.
    #[error("{0}")]
    Template(String),
    /// A GPX track that does not read.
    #[error("{0}")]
    Gpx(String),
    /// A search by content (`shows:`) in a library whose content search is off.
    #[error("content search is off for this library")]
    ContentOff,
    /// Work stopped part way because its caller asked it to.
    #[error("it was cancelled")]
    Cancelled,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// Convert an I/O error for `what`, keeping a missing file as [`Error::NotFound`].
    pub fn io(what: impl Display, e: std::io::Error) -> Error {
        match e.kind() {
            std::io::ErrorKind::NotFound => Error::NotFound(what.to_string()),
            _ => Error::Io(format!("{what}: {e}")),
        }
    }
}
