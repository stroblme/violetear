//! A batch rename on the server, the core's (`violetear_core::rename`) over `MOVE`s that never
//! overwrite.
//!
//! The run's journal lies in the library's root on the server, so whichever machine opens or walks
//! the library next puts back what a run stopped on its way left. Every `MOVE` carries an `If` that
//! names the journal at the etag its run wrote it at, so one held up on the way, which a lost link
//! may still deliver, is refused once another has taken the journal over to play it back. A server
//! that ignores the header is refused before anything moves.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use chrono::NaiveDateTime;
use violetear_api::{Error, to_core};
use violetear_core::fs::Etag;
use violetear_core::index::Index;
use violetear_core::rename::{self, Files};
use violetear_core::{Result, sidecar};

use crate::http::{Entry, Server};
use crate::lock;
use crate::walk::{Sidecars, rel};

/// The files of one plan, run or playing back.
pub(crate) struct Moves<'a> {
    server: &'a Server,
    /// Where the photos' capture times are read, for a plan.
    index: Option<&'a Mutex<Index>>,
    /// Each folder looked into, listed once and kept in step with the renames, by its names.
    folders: Mutex<HashMap<PathBuf, HashMap<String, Entry>>>,
    /// The journal the renames go by, and the etag it was last read or written at.
    gate: Mutex<(String, String)>,
    /// Set by an answer that never came or says too little, after which nothing more is asked, so
    /// no file is taken for gone that the server did not say is.
    lost: AtomicBool,
    /// Set by a rename or the journal's end that the server refused, as of a locked file.
    refused: AtomicBool,
}

impl<'a> Moves<'a> {
    pub fn new(server: &'a Server, index: Option<&'a Mutex<Index>>) -> Moves<'a> {
        Moves {
            server,
            index,
            folders: Mutex::default(),
            gate: Mutex::default(),
            lost: AtomicBool::new(false),
            refused: AtomicBool::new(false),
        }
    }

    /// What `read` makes of what the folder `dir` holds.
    fn folder<T>(
        &self,
        dir: &Path,
        read: impl FnOnce(&mut HashMap<String, Entry>) -> T,
    ) -> Result<T> {
        let mut folders = lock(&self.folders);
        if !folders.contains_key(dir) {
            self.linked()?;
            let listed = match self.server.list(&rel(dir), 1) {
                Err(Error::Core(violetear_core::Error::NotFound(_))) => Vec::new(),
                listed => listed.map_err(|e| self.lose(e))?,
            };
            let inside = listed.into_iter().filter(|e| e.rel != rel(dir));
            let named = inside.map(|e| (e.name().to_string(), e)).collect();
            folders.insert(dir.to_path_buf(), named);
        }
        Ok(read(folders.get_mut(dir).expect("it is listed")))
    }

    /// What is at `path`, `None` where nothing is.
    fn entry(&self, path: &Path) -> Result<Option<Entry>> {
        let (dir, name) = split(path);
        self.folder(dir, |held| held.get(&name).cloned())
    }

    fn linked(&self) -> Result<()> {
        match self.lost.load(Ordering::Relaxed) {
            true => Err(violetear_core::Error::Io("the link broke off".to_string())),
            false => Ok(()),
        }
    }

    /// `e` as the core's, after which nothing more is asked.
    fn lose(&self, e: Error) -> violetear_core::Error {
        self.lost.store(true, Ordering::Relaxed);
        to_core(e)
    }

    /// The core's error where `e` is an answer that refused what was asked, which leaves the files
    /// as they were, and else as [`lose`](Self::lose) has it, as whether it was done the server did
    /// not say.
    fn refuse(&self, e: Error) -> violetear_core::Error {
        match e {
            Error::Core(e) => {
                self.refused.store(true, Ordering::Relaxed);
                e
            }
            e => self.lose(e),
        }
    }

    /// Have the renames go by the journal at `path` as it was written, at `etag` where the server
    /// said it.
    fn go_by(&self, path: String, etag: Option<String>) -> violetear_api::Result<()> {
        let etag = match etag {
            Some(etag) => etag,
            None => self.server.load(&path)?.unwrap_or_default().1,
        };
        self.server.gates(&path, &etag)?;
        *lock(&self.gate) = (path, etag);
        Ok(())
    }
}

/// The folder of `path` and its name there.
fn split(path: &Path) -> (&Path, String) {
    let name = path.file_name().unwrap_or_default();
    (
        path.parent().unwrap_or(Path::new("")),
        name.to_string_lossy().into_owned(),
    )
}

impl Files for Moves<'_> {
    const JOURNAL: &str = ".dav-journal";

    fn sizes(&self, dir: &Path) -> Result<HashMap<String, u64>> {
        self.folder(dir, |held| {
            held.iter()
                .map(|(name, e)| (name.clone(), e.size))
                .collect()
        })
    }

    fn taken(&self, photo: &Path) -> Option<(NaiveDateTime, String)> {
        let exif = lock(self.index?).photo_at(&rel(photo)).ok()??.exif;
        Some((exif.taken?, exif.model))
    }

    fn mtime(&self, photo: &Path) -> Result<SystemTime> {
        let entry = self.entry(photo)?;
        let entry = entry.ok_or_else(|| violetear_core::Error::NotFound(rel(photo)))?;
        Ok(SystemTime::UNIX_EPOCH + Duration::from_nanos(entry.mtime_ns.max(0) as u64))
    }

    fn lightroom(&self, photo: &Path) -> Result<Option<PathBuf>> {
        let names = self.folder(split(photo).0, |held| {
            held.keys().map(|name| name.into()).collect()
        })?;
        sidecar::lightroom_in(photo, &Sidecars::new(self.server, Some(names)))
    }

    /// Its id, which a server that has one keeps through every rename and write, or else its size
    /// and mtime, which a rename leaves as they are.
    fn etag(&self, path: &Path) -> Result<Etag> {
        let entry = self.entry(path)?;
        let entry = entry.ok_or_else(|| violetear_core::Error::NotFound(rel(path)))?;
        Ok(match entry.fileid {
            Some(id) => Etag {
                mtime_ns: 0,
                size: 0,
                ino: id as u64,
            },
            None => Etag {
                mtime_ns: entry.mtime_ns,
                size: entry.size,
                ino: 0,
            },
        })
    }

    fn holds(&self, path: &Path) -> bool {
        matches!(self.entry(path), Ok(Some(_)))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        // Refused from the listing first, as a server looks and moves in two steps too.
        if self.entry(to)?.is_some() {
            return Err(violetear_core::Error::Exists(rel(to)));
        }
        self.linked()?;
        let gate = lock(&self.gate).clone();
        match self.server.rename(&rel(from), &rel(to), Some(&gate)) {
            Ok(()) => {
                let ((dir, name), (new, called)) = (split(from), split(to));
                if let Some(entry) = self.folder(dir, |held| held.remove(&name))? {
                    self.folder(new, |held| held.insert(called, entry))?;
                }
                Ok(())
            }
            Err(Error::Core(
                e @ (violetear_core::Error::Exists(_) | violetear_core::Error::NotFound(_)),
            )) => {
                lock(&self.folders).clear();
                Err(e)
            }
            Err(e) => Err(self.refuse(e)),
        }
    }

    fn stayed(&self) -> bool {
        self.linked().is_ok()
    }

    fn again(&self) -> bool {
        !self.stayed() || self.refused.load(Ordering::Relaxed)
    }

    fn journals(&self, root: &Path) -> Vec<(String, Duration)> {
        let now = SystemTime::now();
        let held = self.folder(root, |held| {
            let journals = held.values().filter(|e| rename::is_journal::<Self>(&e.rel));
            // One the server gives no time counts as just written.
            let age = |e: &Entry| match e.mtime_ns {
                ..=0 => Duration::ZERO,
                ns => (now
                    .duration_since(SystemTime::UNIX_EPOCH + Duration::from_nanos(ns as u64)))
                .unwrap_or_default(),
            };
            journals.map(|e| (e.rel.clone(), age(e))).collect()
        });
        held.unwrap_or_default()
    }

    fn keep(&self, journal: &Path, text: &str) -> Result<()> {
        let path = rel(journal);
        let etag = (self.server.put(&path, text.as_bytes(), None)).map_err(to_core)?;
        let gates = (self.go_by(path.clone(), etag))
            .and_then(|()| self.server.heeds_if(&path, text.as_bytes()));
        gates.map_err(|e| {
            // Nothing has moved, so where it does not go the next walk removes it.
            let _ = self.server.forget(&path);
            to_core(e)
        })
    }

    fn load(&self, journal: &Path) -> Result<String> {
        let loaded = self.server.load(&rel(journal)).map_err(|e| self.lose(e))?;
        let (bytes, etag) = loaded.ok_or_else(|| violetear_core::Error::NotFound(rel(journal)))?;
        *lock(&self.gate) = (rel(journal), etag);
        String::from_utf8(bytes).map_err(|e| violetear_core::Error::Io(e.to_string()))
    }

    fn take_over(&self, journal: &Path, text: &str) -> Result<()> {
        let (path, held) = lock(&self.gate).clone();
        let taken = (self.server.gates(&path, &held))
            .and_then(|()| self.server.put(&path, text.as_bytes(), Some(&held)))
            .and_then(|etag| self.go_by(path, etag));
        taken.map_err(|e| self.lose(e))?;
        // One that the server cannot tell from the one before gates nothing yet.
        if lock(&self.gate).1 == held {
            return Err(violetear_core::Error::Io(format!(
                "{} is at the etag it was",
                rel(journal)
            )));
        }
        // What was listed before may have moved since.
        lock(&self.folders).clear();
        Ok(())
    }

    fn remove(&self, journal: &Path) -> Result<()> {
        self.linked()?;
        (self.server.forget(&rel(journal))).map_err(|e| self.refuse(e))
    }
}
