//! violetear's core: the library, its photos and their metadata, with no UI types.

pub mod cluster;
pub mod color;
pub mod config;
#[cfg(feature = "content")]
pub mod content;
pub mod decode;
pub mod develop;
pub mod error;
pub mod exif;
pub mod export;
pub mod fs;
pub mod fuzzy;
pub mod geotag;
mod heif;
pub mod import;
pub mod index;
mod jxl;
pub mod library;
pub mod motion;
pub mod order;
pub mod paths;
pub mod photo;
pub mod print;
pub mod quality;
pub mod query;
mod raw;
pub mod rename;
pub mod share;
pub mod sidecar;
pub mod similar;
pub mod stack;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod thumb;
pub mod trash;
pub mod video;
mod walk;
mod watch;
pub mod world;

pub use error::{Error, Result};
pub use library::{Coming, Event, Library};
pub use photo::{Exif, Flag, Gps, Kind, Label, Meta, Photo};
pub use query::Query;
