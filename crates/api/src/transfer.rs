//! The cache of the bytes fetched from a host, photos for the loupe and thumbnails for the grid,
//! which a library over WebDAV (`violetear-dav`) fills through [`Cache::get`] as well.
//!
//! Bytes never travel in the protocol, as in accent, since base64 through a JSON parser is
//! neither fast nor debuggable. They come by `cat` over the master, or a batch of thumbnails by
//! one `tar`, into `~/.cache/violetear/remote/<host>/`, one flat folder a host, each copy named by
//! a hash of its path on the host and the etag it was fetched at. A hit is therefore one `exists`,
//! a file that changed on the host is a new name, and nothing from the wire picks where a copy is
//! written. The folder is bounded in size, and the copies used least recently go first, by their
//! mtime, which a hit sets to now.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::SystemTime;

use violetear_core::fs::Etag;
use violetear_core::paths;

use crate::ssh::{self, Url};
use crate::{Error, Result, locked};

/// What a host's cache holds at most by default, about 200 photos of a 24 MP camera or 60,000
/// thumbnails.
pub const LIMIT: u64 = 2 << 30;

/// What a cache opened from now on holds at most, [`LIMIT`] until the window sets the config's.
static LIMIT_NOW: AtomicU64 = AtomicU64::new(LIMIT);

/// Hold the caches opened from now on to `gib` GiB, as the config's `remote_cache_gib` says, and
/// to one at least, since a smaller one could sweep away a photo fetched for the loupe before it
/// is decoded.
pub fn set_limit_gib(gib: u32) {
    LIMIT_NOW.store(u64::from(gib.max(1)) << 30, Ordering::Relaxed);
}

/// What a cache opened now holds at most ([`set_limit_gib`]).
pub fn limit() -> u64 {
    LIMIT_NOW.load(Ordering::Relaxed)
}

/// The fetches that run at once, the `cat`s well under the 10 sessions sshd's `MaxSessions` lets
/// one master have, of which the server holds one.
pub const SESSIONS: usize = 4;

/// The cache folder of the host behind `url`, shared by its libraries, since each copy is named
/// by its whole path on the host.
pub fn dir_for(url: &Url) -> PathBuf {
    paths::cache_dir()
        .join("remote")
        .join(ssh::hash_of(url.authority().as_bytes()))
}

pub struct Cache {
    dir: PathBuf,
    limit: u64,
    /// What the folder holds, counted once as it opens and kept as copies land.
    used: Mutex<u64>,
    /// The `cat`s running, and their turn.
    sessions: Mutex<usize>,
    free: Condvar,
}

impl Cache {
    /// The cache in `dir`, made where it is missing, holding at most `limit` bytes.
    pub fn open(dir: PathBuf, limit: u64) -> Result<Cache> {
        std::fs::create_dir_all(&dir).map_err(|e| cached(&dir, e))?;
        let used = entries(&dir).iter().map(|(_, size, _)| size).sum();
        Ok(Cache {
            dir,
            limit,
            used: Mutex::new(used),
            sessions: Mutex::new(0),
            free: Condvar::new(),
        })
    }

    /// The local copy of the file at `path` on the host as it was at `etag`, fetched with
    /// `shell`, the command line that runs a command on the host, where the cache has none.
    pub fn fetch(&self, path: &Path, etag: Etag, shell: &[String]) -> Result<PathBuf> {
        self.get(&name(path, etag), |part| {
            let mut argv = shell.to_vec();
            argv.push(format!("cat {}", ssh::quote(&path.to_string_lossy())));
            let mut cat = ssh::command(&argv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(ssh::no_ssh)?;
            let copied = match cat.stdout.take() {
                Some(mut stdout) => std::io::copy(&mut stdout, part),
                None => Err(std::io::ErrorKind::BrokenPipe.into()),
            };
            let mut said = String::new();
            if let Some(mut stderr) = cat.stderr.take() {
                let _ = stderr.read_to_string(&mut said);
            }
            let status = cat.wait().map_err(ssh::no_ssh)?;
            if !status.success() {
                return Err(Error::Remote(said.trim().to_string()));
            }
            if copied.map_err(|e| cached(path, e))? != etag.size {
                return Err(changed(path));
            }
            Ok(())
        })
    }

    /// The copy called `name`, written by `fill` where the cache has none, at most [`SESSIONS`]
    /// at once. `fill` writes into a temp file of its own, which takes the copy's name only once
    /// `fill` has succeeded, so a cut fetch never stands in for a whole one. `name` is the
    /// caller's hash of what the copy holds, as [`fetch`](Self::fetch) names a host's file.
    pub fn get(
        &self,
        name: &str,
        fill: impl FnOnce(&mut std::fs::File) -> Result<()>,
    ) -> Result<PathBuf> {
        if let Some(copy) = self.hit(name) {
            return Ok(copy);
        }
        let _turn = self.session();
        // Another caller may have fetched it while this one waited for its turn.
        if let Some(copy) = self.hit(name) {
            return Ok(copy);
        }
        self.land(|part| fill(part).map(|()| name.to_string()))
    }

    /// The copy whose name `fill` answers once it has written it, as a server's answer tells what
    /// kind of file it sent, at most [`SESSIONS`] at once. The caller looks for the copy first with
    /// [`hit`](Self::hit) under each name it may have.
    pub fn put(&self, fill: impl FnOnce(&mut std::fs::File) -> Result<String>) -> Result<PathBuf> {
        let _turn = self.session();
        self.land(fill)
    }

    /// The copy called `name` where the cache has it, marked used now for the sweep.
    pub fn hit(&self, name: &str) -> Option<PathBuf> {
        let copy = self.dir.join(name);
        touch(&copy).then_some(copy)
    }

    /// The local copies of the files on the host at `files`, each as it was at its etag, told to
    /// `done` by its place in `files` as each lands. The cache's come at once, and the others
    /// through one `tar` of them all run with `shell`, one session where a `cat` each would take
    /// a round trip each. tar frames each file with its name and size, so a file that changed
    /// since its etag, or went, fails alone.
    pub fn fetch_all(
        &self,
        files: &[(PathBuf, Etag)],
        shell: &[String],
        done: impl Fn(usize, Result<PathBuf>),
    ) {
        // Each file the cache lacks, named from the root as tar names it, and its places.
        let mut missing: HashMap<PathBuf, Vec<usize>> = HashMap::new();
        for (at, (path, etag)) in files.iter().enumerate() {
            match (self.hit(&name(path, *etag)), path.strip_prefix("/")) {
                (Some(copy), _) => done(at, Ok(copy)),
                (None, Ok(from_root)) => {
                    missing.entry(from_root.to_path_buf()).or_default().push(at)
                }
                (None, Err(_)) => done(
                    at,
                    Err(Error::Protocol(format!(
                        "{} is no host path",
                        path.display()
                    ))),
                ),
            }
        }
        if missing.is_empty() {
            return;
        }
        let _turn = self.session();
        let mut argv = shell.to_vec();
        let names: Vec<String> = (missing.keys())
            .map(|p| ssh::quote(&p.to_string_lossy()))
            .collect();
        // `-h` follows a link as `cat` would.
        argv.push(format!("tar -chf - -C / -- {}", names.join(" ")));
        let said = match self.untar(&argv, files, &mut missing, &done) {
            Ok(said) => said,
            Err(e) => e.to_string(),
        };
        for at in missing.into_values().flatten() {
            let why = match said.is_empty() {
                true => format!("{} never came from the host", files[at].0.display()),
                false => said.clone(),
            };
            done(at, Err(Error::Remote(why)));
        }
    }

    /// Run the `tar` in `argv`, landing each file of `missing` it sends that matches its etag in
    /// `files` and taking it out of `missing`, and answer what tar said on stderr.
    fn untar(
        &self,
        argv: &[String],
        files: &[(PathBuf, Etag)],
        missing: &mut HashMap<PathBuf, Vec<usize>>,
        done: &impl Fn(usize, Result<PathBuf>),
    ) -> Result<String> {
        let mut tar = ssh::command(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(ssh::no_ssh)?;
        let stdout = tar.stdout.take();
        let read = stdout
            .ok_or(Error::Remote("tar has no stdout".to_string()))
            .and_then(|stdout| self.land_each(stdout, files, missing, done));
        // tar is ended where its stream broke off, so the wait never hangs on a stuck session.
        if read.is_err() {
            let _ = tar.kill();
        }
        let mut said = String::new();
        if let Some(mut stderr) = tar.stderr.take() {
            let _ = stderr.read_to_string(&mut said);
        }
        let _ = tar.wait();
        read.map(|()| said.trim().to_string())
    }

    /// Land each file of `missing` in the tar stream `stdout` that matches its etag in `files`,
    /// taking it out of `missing`.
    fn land_each(
        &self,
        stdout: impl Read,
        files: &[(PathBuf, Etag)],
        missing: &mut HashMap<PathBuf, Vec<usize>>,
        done: &impl Fn(usize, Result<PathBuf>),
    ) -> Result<()> {
        let mut archive = tar::Archive::new(stdout);
        let entries = (archive.entries()).map_err(|e| Error::Remote(format!("tar: {e}")))?;
        for entry in entries {
            let mut entry = entry.map_err(|e| Error::Remote(format!("tar: {e}")))?;
            let places = entry.path().ok().and_then(|p| missing.remove(p.as_ref()));
            let Some(places) = places else { continue };
            let (path, etag) = &files[places[0]];
            let landed = match entry.size() == etag.size {
                true => self.land(|part| {
                    std::io::copy(&mut entry, part).map_err(|e| cached(path, e))?;
                    Ok(name(path, *etag))
                }),
                false => Err(changed(path)),
            };
            for at in places {
                done(at, landed.clone());
            }
        }
        Ok(())
    }

    /// Write a copy through `fill` into a temp file of its own, which takes the name `fill`
    /// answers only once `fill` has succeeded, so a cut fetch never stands in for a whole one.
    fn land(&self, fill: impl FnOnce(&mut std::fs::File) -> Result<String>) -> Result<PathBuf> {
        let mut part =
            tempfile::NamedTempFile::new_in(&self.dir).map_err(|e| cached(&self.dir, e))?;
        let copy = self.dir.join(fill(part.as_file_mut())?);
        (part.as_file_mut().flush()).map_err(|e| cached(part.path(), e))?;
        let size = (part.as_file().metadata()).map_err(|e| cached(part.path(), e))?;
        let size = size.len();
        part.persist(&copy).map_err(|e| cached(&copy, e.error))?;
        self.landed(size);
        Ok(copy)
    }

    /// Count `size` more bytes, and take the copies used least recently away once the cache
    /// holds more than its limit, down to three quarters of it, so not every fetch sweeps.
    fn landed(&self, size: u64) {
        let mut used = locked(&self.used);
        *used += size;
        if *used > self.limit {
            *used = sweep(&self.dir, self.limit / 4 * 3);
        }
    }

    /// Wait for a turn among the [`SESSIONS`], which the guard gives back as it drops.
    pub(crate) fn session(&self) -> Turn<'_> {
        let mut running = locked(&self.sessions);
        while *running >= SESSIONS {
            running = self
                .free
                .wait(running)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *running += 1;
        Turn(self)
    }
}

pub(crate) struct Turn<'a>(&'a Cache);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *locked(&self.0.sessions) -= 1;
        self.0.free.notify_one();
    }
}

/// A copy's name, the hash of the host's path and the etag.
fn name(path: &Path, etag: Etag) -> String {
    let mut key = path.as_os_str().as_encoded_bytes().to_vec();
    key.extend(format!("\0{}\0{}\0{}", etag.mtime_ns, etag.size, etag.ino).bytes());
    named(&key, path)
}

/// The name of a copy of the file at `path`, the hash of `key` with the file's extension, which a
/// decoder may go by.
pub fn named(key: &[u8], path: &Path) -> String {
    let hash = ssh::hash_of(key);
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{hash}.{ext}"),
        None => hash,
    }
}

/// Whether `copy` is there, marking it used now for the sweep where it is.
fn touch(copy: &Path) -> bool {
    std::fs::File::options()
        .write(true)
        .open(copy)
        .and_then(|file| file.set_modified(SystemTime::now()))
        .is_ok()
}

/// The copies in `dir`, by when they were last used, their sizes and paths, leaving out the
/// hidden temp files of fetches still running.
fn entries(dir: &Path) -> Vec<(SystemTime, u64, PathBuf)> {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    listing
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let meta = entry.metadata().ok()?;
            let hidden = entry.file_name().as_encoded_bytes().starts_with(b".");
            if !meta.is_file() || hidden {
                return None;
            }
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect()
}

/// Remove the copies in `dir` used least recently until it holds at most `keep` bytes, and
/// answer what it holds then.
fn sweep(dir: &Path, keep: u64) -> u64 {
    let mut entries = entries(dir);
    entries.sort();
    let mut used: u64 = entries.iter().map(|(_, size, _)| size).sum();
    for (_, size, path) in entries {
        if used <= keep {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            used -= size;
        }
    }
    used
}

/// The file at `path` on the host, which no longer has the etag it was asked for at.
fn changed(path: &Path) -> Error {
    Error::Remote(format!(
        "{} changed on the host while it was fetched",
        path.display()
    ))
}

/// A file of the cache that could not be read or written, by its path.
fn cached(path: &Path, e: std::io::Error) -> Error {
    Error::Remote(format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three photos of 30 bytes in a cache of 80, fetched by a local `sh`: the third sweeps the
    /// cache down to 60 bytes by taking the copy used least recently. That is the second one,
    /// although the first was fetched before it, since the first was asked for again since.
    /// A copy's name stays as existing caches know it.
    #[test]
    fn a_copy_is_named_by_a_hash_of_its_path_and_etag() {
        let etag = Etag {
            mtime_ns: 1,
            size: 2,
            ino: 3,
        };
        let key = ssh::hash_of(b"/srv/a.JPG\x001\x002\x003");
        assert_eq!(name(Path::new("/srv/a.JPG"), etag), format!("{key}.JPG"));
        let bare = ssh::hash_of(b"/srv/a\x001\x002\x003");
        assert_eq!(name(Path::new("/srv/a"), etag), bare);
    }

    #[test]
    fn the_copies_used_least_recently_go_first() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path().join("cache"), 80).unwrap();
        let shell = ["sh".to_string(), "-c".to_string()];
        let photo = |n: u8| {
            let path = dir.path().join(format!("{n}.jpg"));
            std::fs::write(&path, [n; 30]).unwrap();
            (path.clone(), Etag::of(&path).unwrap())
        };
        let (a, b, c) = (photo(1), photo(2), photo(3));
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        let a_copy = cache.fetch(&a.0, a.1, &shell).unwrap();
        let b_copy = cache.fetch(&b.0, b.1, &shell).unwrap();
        let set = |path: &Path, at| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(at)
                .unwrap()
        };
        set(&a_copy, old);
        set(&b_copy, old + std::time::Duration::from_secs(1));
        assert_eq!(cache.fetch(&a.0, a.1, &shell).unwrap(), a_copy);
        let c_copy = cache.fetch(&c.0, c.1, &shell).unwrap();
        assert_eq!(std::fs::read(&c_copy).unwrap(), [3; 30]);
        assert!(a_copy.exists() && !b_copy.exists());
        assert_eq!(*locked(&cache.used), 60);
    }

    /// One `tar` brings every copy the cache lacks, each checked against its etag, so a file that
    /// changed since and one that went fail alone, and a second batch is the cache's.
    #[test]
    fn a_batch_comes_in_one_stream() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path().join("cache"), LIMIT).unwrap();
        let sessions = dir.path().join("sessions");
        let count = format!(
            "echo >> {}; eval \"$0\"",
            ssh::quote(&sessions.to_string_lossy())
        );
        let shell = ["sh", "-c", &count].map(String::from);
        let files: Vec<(PathBuf, Etag)> = (1..=3u8)
            .map(|n| {
                let path = dir.path().join(format!("{n}.png"));
                std::fs::write(&path, [n; 30]).unwrap();
                (path.clone(), Etag::of(&path).unwrap())
            })
            .collect();
        std::fs::write(&files[1].0, [2; 31]).unwrap();
        std::fs::remove_file(&files[2].0).unwrap();
        let made = Mutex::new(Vec::new());
        cache.fetch_all(&files, &shell, |at, copy| locked(&made).push((at, copy)));
        let mut made = made.into_inner().unwrap();
        made.sort_by_key(|(at, _)| *at);
        assert_eq!(std::fs::read(made[0].1.as_ref().unwrap()).unwrap(), [1; 30]);
        assert!(made[1].1.is_err() && made[2].1.is_err());
        cache.fetch_all(&files[..1], &shell, |_, copy| assert!(copy.is_ok()));
        let sessions = std::fs::read_to_string(&sessions).unwrap();
        assert_eq!(sessions.lines().count(), 1);
    }
}
