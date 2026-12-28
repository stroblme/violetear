//! One file of a release into a path, known beforehand by its size and its blake3 hash, as the
//! model of content search is fetched.
//!
//! No login goes with the request, and it names ureq as its client and nothing of the user or
//! the machine. GitHub redirects a release's file to the host that serves it, which is followed
//! to `https://` alone.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use ureq::http::Uri;
use violetear_api::{Error, Result};

use crate::http::{agent, is_here};

/// How often a download that waits for bytes looks whether it is to stop.
const LOOK: Duration = Duration::from_millis(200);

/// How many redirects are followed, where GitHub makes one.
const REDIRECTS: usize = 5;

/// How much is read at once.
const PIECE: usize = 128 << 10;

/// A file to fetch, and what it has to be.
#[derive(Debug, Clone, Copy)]
pub struct File<'a> {
    /// Its address, `https://`, or `http://` on this machine for the tests.
    pub url: &'a str,
    pub size: u64,
    /// Its blake3 hash in lowercase hex.
    pub blake3: &'a str,
}

/// Fetch `file` to `to`, making its folder as needed and telling `done` the bytes of each piece as
/// it lands, all at once where the file is there already.
///
/// It is written beside `to` and takes its name only once its hash fits, so nothing stays of one
/// that broke off, was stopped or is another than it should be. `stop` ends it as
/// [`violetear_core::Error::Cancelled`] within a second, whatever the server does. Each error
/// completes "Cannot download <what>: <why>" in plain words, a link that fails as
/// [`Error::Lost`] and a wrong file as [`Error::Protocol`].
// ponytail: a file broken off starts again from its first byte, a ranged request once the files
// grow or links prove that bad.
pub fn download(
    file: &File,
    to: &Path,
    stop: &AtomicBool,
    mut done: impl FnMut(u64),
) -> Result<()> {
    if is_there(file, to, stop)? {
        done(file.size);
        return Ok(());
    }
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir).map_err(|e| disk(dir, e))?;
    }
    // One name for the file's temp file, so what a killed process left is written over.
    let part = to.with_added_extension("part");
    let fetched = fetch(file, &part, stop, &mut done)
        .and_then(|()| fs::rename(&part, to).map_err(|e| disk(to, e)));
    if fetched.is_err() {
        let _ = fs::remove_file(&part);
    }
    fetched
}

/// Whether `file` lies at `to` already.
fn is_there(file: &File, to: &Path, stop: &AtomicBool) -> Result<bool> {
    let Ok(mut there) = fs::File::open(to) else {
        return Ok(false);
    };
    if !there.metadata().is_ok_and(|m| m.len() == file.size) {
        return Ok(false);
    }
    let (mut hasher, mut piece) = (blake3::Hasher::new(), vec![0; PIECE]);
    loop {
        go_on(stop)?;
        match there.read(&mut piece) {
            Ok(0) => return Ok(hasher.finalize().to_hex().as_str() == file.blake3),
            Ok(n) => hasher.update(&piece[..n]),
            Err(_) => return Ok(false),
        };
    }
}

/// Write `file` to `part`, failing unless it is what it should be.
fn fetch(file: &File, part: &Path, stop: &AtomicBool, done: &mut impl FnMut(u64)) -> Result<()> {
    let mut out = fs::File::create(part).map_err(|e| disk(part, e))?;
    // The request runs on a thread of its own, as nothing interrupts one that waits to connect or
    // for a byte. Once stopped nobody listens to it, so it ends at its next byte, or at its own
    // timeout.
    let (tx, rx) = mpsc::sync_channel(4);
    let url = file.url.to_string();
    std::thread::spawn(move || {
        if let Err(e) = request(&url, &tx) {
            let _ = tx.send(Err(e));
        }
    });
    let (mut hasher, mut left) = (blake3::Hasher::new(), file.size);
    let wrong = || Error::Protocol("the file that came is not the one expected".to_string());
    loop {
        go_on(stop)?;
        let piece: Vec<u8> = match rx.recv_timeout(LOOK) {
            Ok(piece) => piece?,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let n = piece.len() as u64;
        left = left.checked_sub(n).ok_or_else(wrong)?;
        hasher.update(&piece);
        out.write_all(&piece).map_err(|e| disk(part, e))?;
        done(n);
    }
    if left > 0 || hasher.finalize().to_hex().as_str() != file.blake3 {
        return Err(wrong());
    }
    out.sync_all().map_err(|e| disk(part, e))
}

/// Send `tx` the file at `url` piece by piece, following its redirects, until it ends or nobody
/// listens.
fn request(url: &str, tx: &SyncSender<Result<Vec<u8>>>) -> Result<()> {
    let no_address = |e| Error::Protocol(format!("{url} is no address: {e}"));
    let mut at: Uri = url.parse().map_err(no_address)?;
    let agent = agent();
    // Only an address on this machine may lead to another there without TLS.
    let here = at.host().is_some_and(is_here);
    for _ in 0..=REDIRECTS {
        let host = at.host().unwrap_or_default().to_string();
        let encrypted = at.scheme_str() == Some("https");
        if !encrypted && !(here && is_here(&host)) {
            return Err(Error::Refused(format!(
                "it would come from {host} unencrypted"
            )));
        }
        let lost = |why: String, e: &dyn std::fmt::Display| {
            tracing::warn!("{why}: {e}");
            Error::Lost(why)
        };
        // The redirects are followed here, so that none leaves `https://`.
        let request = agent.get(&at).config().max_redirects(0).build();
        let response = request.call();
        let mut response =
            response.map_err(|e| lost(format!("there is no connection to {host}"), &e))?;
        match response.status().as_u16() {
            200 => {
                let mut body = response.body_mut().as_reader();
                let mut piece = vec![0; PIECE];
                loop {
                    let read = body.read(&mut piece);
                    let n =
                        read.map_err(|e| lost(format!("the connection to {host} broke off"), &e))?;
                    if n == 0 || tx.send(Ok(piece[..n].to_vec())).is_err() {
                        return Ok(());
                    }
                }
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = response.headers().get("location");
                let to = to.and_then(|to| to.to_str().ok()).unwrap_or_default();
                at = to.parse().map_err(no_address)?;
            }
            status => return Err(Error::Remote(format!("{host} answered {status}"))),
        }
    }
    Err(Error::Protocol(format!("{url} redirects without end")))
}

/// Fail as cancelled once `stop` is set.
fn go_on(stop: &AtomicBool) -> Result<()> {
    match stop.load(Ordering::Relaxed) {
        true => Err(violetear_core::Error::Cancelled.into()),
        false => Ok(()),
    }
}

/// What a write of `path` failed with, a full disk in plain words.
fn disk(path: &Path, e: std::io::Error) -> Error {
    Error::Core(match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            violetear_core::Error::Io("there is not enough space on the disk".to_string())
        }
        _ => violetear_core::Error::io(path.display(), e),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::test_server::Dav;

    /// A server with one file, a folder to fetch it into and what the file is.
    struct Release {
        dav: Dav,
        served: tempfile::TempDir,
        into: tempfile::TempDir,
        bytes: Vec<u8>,
    }

    impl Release {
        fn new() -> Release {
            let served = tempfile::tempdir().unwrap();
            let bytes: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
            std::fs::write(served.path().join("model"), &bytes).unwrap();
            Release {
                dav: Dav::start(served.path(), true),
                served,
                into: tempfile::tempdir().unwrap(),
                bytes,
            }
        }

        /// Fetch `name` as the file the release was made with, answering how many bytes it told.
        fn fetch(&self, name: &str, stop: &AtomicBool) -> Result<u64> {
            let file = File {
                url: &format!("{}/release/{name}", self.dav.origin),
                size: self.bytes.len() as u64,
                blake3: &blake3::hash(&self.bytes).to_hex(),
            };
            let mut told = 0;
            let into = self.into.path().join("model");
            download(&file, &into, stop, |n| told += n).map(|()| told)
        }

        /// The names in the folder fetched into.
        fn there(&self) -> Vec<String> {
            let there = std::fs::read_dir(self.into.path()).unwrap().flatten();
            there
                .map(|e| e.file_name().into_string().unwrap())
                .collect()
        }
    }

    #[test]
    fn a_file_comes_whole_through_its_redirect_and_is_not_fetched_twice() {
        let release = Release::new();
        let go = AtomicBool::new(false);
        let size = release.bytes.len() as u64;
        assert_eq!(release.fetch("model", &go), Ok(size));
        assert_eq!(release.there(), ["model"]);
        let landed = std::fs::read(release.into.path().join("model")).unwrap();
        assert!(landed == release.bytes);

        let requests = release.dav.requests();
        assert_eq!(requests.len(), 2, "the redirect was followed");
        for request in requests {
            assert_eq!(request.header("authorization"), None);
            assert!(request.header("user-agent").unwrap().starts_with("ureq/"));
        }

        release.dav.forget();
        assert_eq!(release.fetch("model", &go), Ok(size), "told as done");
        assert!(release.dav.requests().is_empty());
        // One of the same size and another content is no such file, so it is fetched again.
        std::fs::write(release.into.path().join("model"), vec![0; size as usize]).unwrap();
        assert_eq!(release.fetch("model", &go), Ok(size));
        let landed = std::fs::read(release.into.path().join("model")).unwrap();
        assert!(landed == release.bytes);
    }

    #[test]
    fn a_file_that_is_not_what_it_should_be_leaves_nothing() {
        let release = Release::new();
        let mut wrong = release.bytes.clone();
        wrong[7] ^= 1;
        let mut longer = release.bytes.clone();
        longer.push(0);
        for served in [&wrong[..], &longer, &release.bytes[1..]] {
            std::fs::write(release.served.path().join("model"), served).unwrap();
            let fetched = release.fetch("model", &AtomicBool::new(false));
            assert!(matches!(fetched, Err(Error::Protocol(_))), "{fetched:?}");
            assert!(release.there().is_empty());
        }
    }

    #[test]
    fn a_link_that_breaks_off_or_is_not_there_leaves_nothing() {
        let mut release = Release::new();
        release.dav.cut(Some((500_000, Duration::ZERO)));
        let fetched = release.fetch("model", &AtomicBool::new(false));
        let why = "the connection to 127.0.0.1 broke off".to_string();
        assert_eq!(fetched, Err(Error::Lost(why)));
        assert!(release.there().is_empty());

        // A port nothing listens on any more.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        release.dav.origin = format!("http://{}", gone.local_addr().unwrap());
        drop(gone);
        let fetched = release.fetch("model", &AtomicBool::new(false));
        let why = "there is no connection to 127.0.0.1".to_string();
        assert_eq!(fetched, Err(Error::Lost(why)));
        assert!(release.there().is_empty());
    }

    #[test]
    fn a_full_disk_is_said_in_plain_words_and_leaves_nothing() {
        let release = Release::new();
        let part = release.into.path().join("model.part");
        std::os::unix::fs::symlink("/dev/full", part).unwrap();
        let fetched = release.fetch("model", &AtomicBool::new(false));
        let why = "there is not enough space on the disk".to_string();
        assert_eq!(fetched, Err(Error::Core(violetear_core::Error::Io(why))));
        assert!(release.there().is_empty());
    }

    /// Before the answer has come and in the middle of the file, while no byte comes.
    #[test]
    fn a_stop_ends_it_within_a_second_and_leaves_nothing() {
        const LONG: Duration = Duration::from_secs(60);
        let release = Release::new();
        for silent in [true, false] {
            let stop = AtomicBool::new(false);
            if silent {
                release.dav.slow(LONG);
            } else {
                release.dav.cut(Some((500_000, LONG)));
            }
            let (fetched, took) = std::thread::scope(|scope| {
                let fetching = scope.spawn(|| release.fetch("model", &stop));
                std::thread::sleep(Duration::from_millis(300));
                assert!(!fetching.is_finished());
                let stopped = Instant::now();
                stop.store(true, Ordering::Relaxed);
                (fetching.join().unwrap(), stopped.elapsed())
            });
            let cancelled = Error::Core(violetear_core::Error::Cancelled);
            assert_eq!(fetched, Err(cancelled));
            assert!(took < Duration::from_secs(1), "{took:?}");
            assert!(release.there().is_empty());
            release.dav.slow(Duration::ZERO);
            release.dav.cut(None);
        }
        assert!(release.fetch("model", &AtomicBool::new(false)).is_ok());
    }

    #[test]
    fn neither_an_address_nor_a_redirect_leaves_https_for_another_machine() {
        let release = Release::new();
        let go = AtomicBool::new(false);
        let fetched = release.fetch("elsewhere", &go);
        assert!(matches!(fetched, Err(Error::Refused(_))), "{fetched:?}");
        assert_eq!(release.dav.requests().len(), 1);
        let file = File {
            url: "http://192.0.2.1/model",
            size: 1,
            blake3: "",
        };
        let fetched = download(&file, &release.into.path().join("model"), &go, |_| {});
        assert!(matches!(fetched, Err(Error::Refused(_))), "{fetched:?}");
        assert!(release.there().is_empty());
    }
}
