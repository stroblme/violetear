//! An import's photos on their way to the server.
//!
//! A photo goes up under a hidden name in the folder it is for and takes its own by a `MOVE` that
//! never overwrites, its sidecars in place before it, so a listing never shows half a photo or one
//! without its rating. An upload that fails is taken back at once, and one whose link broke off as
//! the next walk finds the server again.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use violetear_api::{Error, Result};
use violetear_core::fs::Etag;
use violetear_core::import::{Item, Scan, There};
use violetear_core::{Kind, Photo, Query};

use crate::http::Left;
use crate::walk::{embedded, parallel, rel};
use crate::{DavLibrary, lock};

/// What the hidden name of a photo on its way starts with, before the second its upload began, as
/// its mtime on the server is the photo's.
const HIDDEN: &str = ".violetear-import-";

/// How long an upload may take before a walk removes what is left of it, as the core's walk of a
/// disk gives its own temp files.
const LEFT: Duration = Duration::from_secs(24 * 3600);

/// A new hidden name for the photo at `to`, in its folder and with its extension, by which
/// Nextcloud tells its kind as it arrives.
fn hidden(to: &str) -> String {
    let dir = to
        .rsplit_once('/')
        .map_or(String::new(), |(dir, _)| format!("{dir}/"));
    let ext = Path::new(to)
        .extension()
        .unwrap_or_default()
        .to_string_lossy();
    let random = RandomState::new().hash_one(0);
    format!("{dir}{HIDDEN}{}-{random:016x}.{ext}", now().as_secs())
}

/// Whether `name` is the hidden one of an upload that began longer than [`LEFT`] ago.
pub(crate) fn left_behind(name: &str) -> bool {
    let began = (name.strip_prefix(HIDDEN))
        .and_then(|rest| rest.split_once('-')?.0.parse().ok())
        .map(Duration::from_secs);
    began.is_some_and(|began| now().saturating_sub(began) > LEFT)
}

fn now() -> Duration {
    (SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)).unwrap_or_default()
}

/// A photo as an upload reads it, telling its bytes as they go.
struct Counted<'a> {
    photo: std::fs::File,
    left: u64,
    copied: &'a mut dyn FnMut(u64) -> bool,
    /// Why the reading ended before the photo did, which the request says as a broken link.
    ended: Option<violetear_core::Error>,
}

impl Read for Counted<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let most = into.len().min(self.left.try_into().unwrap_or(usize::MAX));
        if most == 0 {
            return Ok(0);
        }
        let read = match self.photo.read(&mut into[..most]) {
            Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()),
            read => read,
        };
        let ended = match read {
            Ok(n) => {
                self.left -= n as u64;
                if (self.copied)(n as u64) {
                    return Ok(n);
                }
                violetear_core::Error::Cancelled
            }
            Err(e) => violetear_core::Error::Io(e.to_string()),
        };
        self.ended = Some(ended);
        Err(std::io::Error::other("the photo was not read to its end"))
    }
}

impl DavLibrary {
    /// The files on the server now in the folders `template` files the photos of `scan` in, as the
    /// import's plan looks at them (`import::Scan::plan_elsewhere`). One the walk has not read yet
    /// is read where a photo of the source has its size, as no other can be the same.
    pub fn import_list(&self, scan: &Scan, template: &str) -> Result<Vec<There>> {
        let folders = &scan.folders(template)?;
        // A sidecar of an upload that broke off would hold its photo's name.
        self.server.take_back();
        let lists = parallel(folders, |dir| match self.server.list(dir, 1) {
            Err(Error::Core(violetear_core::Error::NotFound(_))) => Ok(None),
            listed => listed.map(Some),
        });
        let mut there = Vec::new();
        lock(&self.server.folders).clear();
        for (dir, listed) in folders.iter().zip(lists) {
            let Some(mut entries) = listed? else { continue };
            entries.retain(|entry| entry.rel != *dir);
            lock(&self.server.folders).insert(dir.clone());
            let rows = self.photos(dir, &Query::default())?;
            let rows: HashMap<&str, &Photo> = rows.iter().map(|r| (r.rel.as_str(), r)).collect();
            there.extend(parallel(&entries, |entry| {
                let (rel, size) = (entry.rel.clone(), entry.size);
                let row = rows.get(rel.as_str()).copied();
                There::new(rel, size, entry.mtime_ns, row, |rel| {
                    match Kind::of(Path::new(rel)).filter(|_| scan.has_size(size)) {
                        Some(kind) => embedded(&self.server, rel, kind, size),
                        None => Ok(None),
                    }
                })
            }));
        }
        there.into_iter().collect()
    }

    /// Send the photo `item` copies and its sidecars to the server, where they take their names
    /// where nothing holds them, telling `copied` the photo's bytes as they go, which stops it by
    /// answering `false`. The library finds it at its next walk ([`walk_soon`](Self::walk_soon)).
    pub fn import(&self, item: &Item, copied: &mut dyn FnMut(u64) -> bool) -> Result<()> {
        let failed = |e| Error::from(violetear_core::Error::io(item.source.display(), e));
        let photo = std::fs::File::open(&item.source).map_err(failed)?;
        let etag = Etag::from_meta(&photo.metadata().map_err(failed)?);
        let sidecars = (item.sidecars().into_iter())
            .map(|(from, to)| Ok((rel(&to), std::fs::read(from).map_err(failed)?)))
            .collect::<Result<Vec<_>>>()?;
        let to = rel(&item.dest);
        let server = &self.server;
        server.make_folder(to.rsplit_once('/').map_or("", |(dir, _)| dir))?;

        let mut left = Left {
            hidden: hidden(&to),
            sidecars: Vec::new(),
        };
        let mut from = Counted {
            photo,
            left: etag.size,
            copied,
            ended: None,
        };
        let sent = server.upload(&left.hidden, &mut from, etag.size, etag.mtime_ns);
        let sent = match from.ended {
            Some(ended) => Err(ended.into()),
            None => sent,
        };
        let landed = sent.and_then(|()| {
            for (to, bytes) in &sidecars {
                // Noted before it goes, as it may land with its answer lost.
                left.sidecars.push((to.clone(), bytes.clone()));
                server.put(to, bytes, None).map_err(|e| {
                    if matches!(e, Error::Core(_)) {
                        left.sidecars.pop();
                    }
                    match e {
                        Error::Core(violetear_core::Error::ChangedOnDisk { .. }) => {
                            violetear_core::Error::Exists(to.clone()).into()
                        }
                        e => e,
                    }
                })?;
            }
            server.rename(&left.hidden, &to, None)
        });
        // The hidden name means nothing to whoever reads why.
        let shown = |said: String| said.replace(&left.hidden, &to);
        let landed = landed.map_err(|e| match e {
            Error::Core(violetear_core::Error::Io(said)) => {
                violetear_core::Error::Io(shown(said)).into()
            }
            Error::Remote(said) => Error::Remote(shown(said)),
            e => e,
        });
        if let Err(e) = &landed {
            lock(&server.left).push(left);
            // A link that broke off would only make each photo wait for it again.
            if !matches!(e, Error::Lost(_)) {
                server.take_back();
            }
        }
        landed
    }
}
