//! A WebDAV server over HTTP/1.1, through ureq and rustls: listings (`PROPFIND`), ranged and whole
//! `GET`s, `PUT`s gated on the server's etags, `MOVE`s that never overwrite, `MKCOL`s, `DELETE`s,
//! and Nextcloud's previews.
//!
//! The login goes as HTTP Basic authentication on every request, so an `http://` address is
//! refused unless it names this machine. TLS trusts the system's root certificates, as GNOME's own
//! apps do, so a server with a certificate of the user's own CA is trusted once the system is.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::IpAddr;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use roxmltree::{Document, Node};
use ureq::http::{self, Method, Response};
use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
use ureq::{AsSendBody, Body, SendBody};
use violetear_api::{Error, Result};
use violetear_core::fs::Etag;

use crate::lock;

/// How long a connection may take to open.
const CONNECT: Duration = Duration::from_secs(10);

/// How long a request waits for its next byte either way, as the ssh remote's calls wait from the
/// last byte read, so a large photo crossing a slow link is a busy link and not a lost one.
const QUIET: Duration = Duration::from_secs(30);

/// The largest listing read, a folder of some 400,000 files.
const LISTING: u64 = 256 << 20;

/// What a listing asks of each entry, `oc:fileid` being Nextcloud's and ownCloud's.
const PROPFIND: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
 <d:prop><d:getetag/><d:getlastmodified/><d:getcontentlength/><d:resourcetype/><oc:fileid/></d:prop>
</d:propfind>
"#;

const DAV: &str = "DAV:";
const OC: &str = "http://owncloud.org/ns";

/// What a path keeps unescaped in a request, RFC 3986's unreserved characters and the slashes
/// between its parts.
const KEPT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// What a 412 says is on the server now, which it does not tell.
const UNKNOWN: Etag = Etag {
    mtime_ns: 0,
    size: 0,
    ino: 0,
};

/// One entry of a listing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entry {
    /// The path relative to the library's root, `""` the root itself, with `/` between folders.
    pub rel: String,
    pub folder: bool,
    /// The server's etag as it sends it, quotes and all, `None` where it sends none.
    pub etag: Option<String>,
    pub size: u64,
    /// `getlastmodified`, which counts whole seconds.
    pub mtime_ns: i64,
    /// Nextcloud's and ownCloud's id of the file, which a preview is asked for by.
    pub fileid: Option<i64>,
}

impl Entry {
    /// What tells the file changed: its etag, or where the server sends none its size and mtime.
    pub fn tag(&self) -> String {
        (self.etag.clone()).unwrap_or_else(|| untagged(self.size, self.mtime_ns))
    }

    /// The last part of the path.
    pub fn name(&self) -> &str {
        self.rel.rsplit('/').next().unwrap_or(&self.rel)
    }
}

/// The [`Entry::tag`] of a file whose server sends no etag.
fn untagged(size: u64, mtime_ns: i64) -> String {
    format!("{size}:{mtime_ns}")
}

/// A path relative to the library's root that is no UTF-8, and whether it is a folder's.
pub(crate) type Unnamed = (PathBuf, bool);

/// Whether `etag` stands for the file's very bytes, the only kind `If-Match` has to match (RFC
/// 9110), where a weak one, `W/"…"`, stands for any bytes the server takes for as good.
fn strong(etag: &str) -> bool {
    etag.starts_with('"')
}

/// The kinds of image a Nextcloud preview comes as, and the extension its copy takes, which the
/// core's decoder goes by.
pub(crate) const PREVIEWS: [(&str, &str); 4] = [
    ("image/jpeg", "jpg"),
    ("image/png", "png"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
];

/// A library's server: the address of its root and the login every request carries.
pub(crate) struct Server {
    agent: ureq::Agent,
    /// `Basic …`.
    auth: String,
    /// The root, ending in `/`, as `https://cloud.example/remote.php/dav/files/me/Photos/`.
    pub base: String,
    /// The root's path, percent-decoded, which a listing's hrefs start with.
    base_path: String,
    /// Nextcloud's preview endpoint, `https://cloud.example/index.php/core/preview`, for a root
    /// under `/remote.php/`, and `None` for a plain WebDAV server.
    previews: Option<String>,
    /// The host, as errors name it.
    host: String,
    /// Set as the library goes, so a walk under way ends at its next request.
    stopped: AtomicBool,
    /// How many batch renames ran, held by the one under way, so no walk lists a library whose
    /// files are on the move.
    pub renames: Mutex<u64>,
    /// The folders an import need not make, as its plan listed them and it made more since.
    pub folders: Mutex<HashSet<String>>,
    /// What uploads that broke off may have left, for [`take_back`](Self::take_back).
    pub left: Mutex<Vec<Left>>,
}

/// An upload that broke off: the hidden file the photo went into and the sidecars that may be in
/// place, each with what was sent.
pub(crate) struct Left {
    pub hidden: String,
    pub sidecars: Vec<(String, Vec<u8>)>,
}

impl Server {
    /// The server of the library at `url`, logging in as `login` with `password`, a Nextcloud
    /// app password. Nothing is asked of it yet.
    pub fn new(url: &str, login: &str, password: &str) -> Result<Server> {
        let bad = |why: &str| Error::Refused(format!("{url} is no WebDAV address: {why}"));
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| bad("it has no scheme"))?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(bad("it is neither https:// nor http://"));
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        if authority.is_empty() || authority.contains('@') {
            return Err(bad("it names no host, or a login in the address"));
        }
        if path.contains(['?', '#']) {
            return Err(bad("it holds a query or a fragment"));
        }
        // A bracketed IPv6 literal holds colons of its own, so its port comes after the bracket.
        let host = match authority.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or(v6),
            None => authority.split(':').next().unwrap_or(authority),
        };
        if scheme == "http" && !is_here(host) {
            return Err(Error::Refused(format!(
                "{url} would send the password unencrypted, so only https:// is taken for another machine"
            )));
        }
        let path = match path.ends_with('/') {
            true => path.to_string(),
            false => format!("{path}/"),
        };
        let base_path = (percent_decode_str(&path).decode_utf8())
            .map_err(|_| bad("its path is no UTF-8"))?
            .into_owned();
        // Escaped part by part, whether it came escaped or as the user typed it.
        let path = escaped(&base_path);
        let previews = (path.find("/remote.php/")).map(|at| {
            format!(
                "{scheme}://{authority}{}/index.php/core/preview",
                &path[..at]
            )
        });
        Ok(Server {
            agent: agent(),
            auth: basic(login, password),
            base: format!("{scheme}://{authority}{path}"),
            base_path,
            previews,
            host: host.to_string(),
            stopped: AtomicBool::new(false),
            renames: Mutex::default(),
            folders: Mutex::default(),
            left: Mutex::default(),
        })
    }

    /// Send nothing from now on, each request failing as on a link that broke off.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// The entries of the folder `dir`, itself among them, and with `depth` 1 those directly in
    /// it. Each entry outside the root, or that is no plain path in UTF-8, is left out.
    pub fn list(&self, dir: &str, depth: u8) -> Result<Vec<Entry>> {
        Ok(self.list_all(Path::new(dir), depth)?.0)
    }

    /// [`list`](Self::list) with the paths it leaves out for being no UTF-8, each with whether it is
    /// a folder's.
    ///
    /// A server shows a link as the file or folder it leads to and names no device or inode, so a
    /// photo shows once more for each link to it, where a walk on the disk shows it once.
    pub fn list_all(&self, dir: &Path, depth: u8) -> Result<(Vec<Entry>, Vec<Unnamed>)> {
        let url = match dir.as_os_str().as_bytes() {
            b"" => self.base.clone(),
            dir => format!("{}{}/", self.base, escaped(dir)),
        };
        let request = self
            .request("PROPFIND", &url)
            .header("Depth", depth.to_string())
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(PROPFIND);
        let mut response = self.send(named(&dir.to_string_lossy()), request)?;
        let body = (response.body_mut().with_config().limit(LISTING))
            .read_to_vec()
            .map_err(|e| self.lost(e))?;
        let text = String::from_utf8(body).map_err(|_| {
            Error::Protocol(format!("{} sent a listing that is no UTF-8", self.host))
        })?;
        listing(&text, &self.base_path)
    }

    /// The `len` bytes from `at` on of the file at `rel`, fewer where it ends before them.
    pub fn part(&self, rel: &str, at: u64, len: u64) -> Result<Vec<u8>> {
        let request = (self.request("GET", &self.url(rel)))
            .header("Range", format!("bytes={at}-{}", at + len - 1))
            .body(());
        let mut response = self.send(rel, request)?;
        let mut part = Vec::new();
        // A server that ignores the range sends all of the file, of which the head is read alone
        // and no part further on.
        if at > 0 && response.status() != 206 {
            return Ok(part);
        }
        (response.body_mut().as_reader().take(len))
            .read_to_end(&mut part)
            .map_err(|e| self.lost(e))?;
        Ok(part)
    }

    /// The file at `rel` and the etag it was sent at, empty where the server sends none, or `None`
    /// where nothing is there.
    pub fn load(&self, rel: &str) -> Result<Option<(Vec<u8>, String)>> {
        let request = self.request("GET", &self.url(rel)).body(());
        let mut response = match self.send(rel, request) {
            Err(Error::Core(violetear_core::Error::NotFound(_))) => return Ok(None),
            sent => sent?,
        };
        let etag = etag_of(&response, "etag").unwrap_or_default();
        let bytes = response
            .body_mut()
            .read_to_vec()
            .map_err(|e| self.lost(e))?;
        Ok(Some((bytes, etag)))
    }

    /// Refuse the file at `rel`, loaded at `etag`, where the server gives nothing a write over it
    /// could be gated on: no etag, or a weak one that `If-Match` never matches there, though some
    /// servers match it.
    pub fn gates(&self, rel: &str, etag: &str) -> Result<()> {
        let kind = match etag {
            "" => "an etag",
            etag if strong(etag) => return Ok(()),
            etag => {
                let asked = (self.request("HEAD", &self.url(rel)))
                    .header("If-Match", etag)
                    .body(());
                match self.send(rel, asked) {
                    Err(Error::Core(violetear_core::Error::ChangedOnDisk { .. })) => {
                        "a strong etag"
                    }
                    asked => return asked.map(|_| ()),
                }
            }
        };
        Err(Error::Remote(format!(
            "{} sends {rel} without {kind}, so it cannot be written over safely",
            self.host
        )))
    }

    /// Write the file at `rel` into `into`, refused where it is no longer the one the walk listed
    /// at `tag` ([`Entry::tag`]), of `size` bytes and last changed at `mtime_ns`.
    ///
    /// Only a strong etag lets the request itself ask for that file. Without one the answer is
    /// held against the listing by its own etag, else by its `Last-Modified`, and by its length,
    /// as far as the server says them. What stays open is a file changed since the listing under
    /// the same weak etag, or within the same second to the same length, which is then kept as the
    /// one listed.
    pub fn download(
        &self,
        rel: &str,
        tag: &str,
        (size, mtime_ns): (u64, i64),
        into: &mut impl Write,
    ) -> Result<()> {
        let changed = || {
            Error::Remote(format!(
                "{rel} changed on the server since the library last looked"
            ))
        };
        let mut request = self.request("GET", &self.url(rel));
        if strong(tag) {
            request = request.header("If-Match", tag);
        }
        let mut response = match self.send(rel, request.body(())) {
            Err(Error::Core(violetear_core::Error::ChangedOnDisk { .. })) => return Err(changed()),
            sent => sent?,
        };
        if !strong(tag) {
            let opaque = |etag: &str| etag.trim_start_matches("W/").trim_matches('"').to_string();
            let listed = Some(tag).filter(|tag| *tag != untagged(size, mtime_ns));
            let modified = (response.headers().get("last-modified"))
                .and_then(|m| Some(seconds(m.to_str().ok()?)).filter(|m| *m != 0));
            let same = match listed.zip(etag_of(&response, "etag")) {
                Some((listed, sent)) => opaque(listed) == opaque(&sent),
                None => mtime_ns == 0 || modified.is_none_or(|m| m == mtime_ns),
            };
            if !same {
                return Err(changed());
            }
        }
        let read = std::io::copy(&mut response.body_mut().as_reader(), into);
        let read = read.map_err(|e| self.lost(e))?;
        // A listing that leaves the length out reads as 0.
        if !strong(tag) && size != 0 && read != size {
            return Err(changed());
        }
        Ok(())
    }

    /// Write `bytes` to the file at `rel`, where it is still at `etag`, or with `None` where
    /// nothing is there yet, and answer its new etag where the server says it. A change made
    /// meanwhile is refused as [`violetear_core::Error::ChangedOnDisk`].
    pub fn put(&self, rel: &str, bytes: &[u8], etag: Option<&str>) -> Result<Option<String>> {
        let request = self.request("PUT", &self.url(rel));
        let request = match etag {
            Some(etag) => request.header("If-Match", etag),
            None => request.header("If-None-Match", "*"),
        };
        let response = self.send(rel, request.body(bytes))?;
        Ok(etag_of(&response, "etag").or_else(|| etag_of(&response, "oc-etag")))
    }

    /// Send the `size` bytes `from` reads as a new file at `rel`, last changed at `mtime_ns`, which
    /// Nextcloud keeps in whole seconds and another server may not.
    pub fn upload(&self, rel: &str, from: &mut dyn Read, size: u64, mtime_ns: i64) -> Result<()> {
        let request = (self.request("PUT", &self.url(rel)))
            .header("Content-Length", size)
            .header("If-None-Match", "*")
            .header("X-OC-Mtime", mtime_ns.div_euclid(1_000_000_000))
            .body(SendBody::from_reader(from));
        self.send(rel, request).map(drop)
    }

    /// Make the folder `dir` and those above it where they are missing, one at a time for all the
    /// uploads under way, each asked for once until [`folders`](Self::folders) is listed again.
    pub fn make_folder(&self, dir: &str) -> Result<()> {
        let mut there = lock(&self.folders);
        let ends = dir.match_indices('/').map(|(at, _)| at);
        for end in ends.chain([dir.len()]) {
            let part = &dir[..end];
            if part.is_empty() || there.contains(part) {
                continue;
            }
            let url = format!("{}/", self.url(part));
            let made = self.send(part, self.request("MKCOL", &url).body(()));
            if let Err(e) = made {
                // A server answers for a folder that is there with a 405, or as it likes.
                let folder = |entry: &Entry| entry.rel == part && entry.folder;
                let there = matches!(e, Error::Core(_))
                    && (self.list(part, 0)).is_ok_and(|listed| listed.iter().any(folder));
                if !there {
                    return Err(e);
                }
            }
            there.insert(part.to_string());
        }
        Ok(())
    }

    /// Take back what uploads that broke off left ([`left`](Self::left)). One whose hidden file is
    /// there never landed, so its sidecars go too where they read as they were sent, while one whose
    /// hidden file is gone landed, or never came. What a link still down keeps stays for the next walk.
    pub fn take_back(&self) {
        let left = std::mem::take(&mut *lock(&self.left));
        for upload in left {
            match self.forget(&upload.hidden) {
                Ok(()) => {
                    for (sidecar, sent) in &upload.sidecars {
                        if let Ok(Some((held, etag))) = self.load(sidecar)
                            && held == *sent
                        {
                            let _ = self.forget_at(sidecar, &etag);
                        }
                    }
                }
                Err(Error::Core(violetear_core::Error::NotFound(_))) => {}
                Err(_) => lock(&self.left).push(upload),
            }
        }
    }

    /// Delete the file at `rel`, into the trash bin where the server keeps one
    /// ([`keeps_deleted`](Self::keeps_deleted)).
    pub fn delete(&self, rel: &str) -> Result<()> {
        self.send(rel, self.request("DELETE", &self.url(rel)).body(()))?;
        Ok(())
    }

    /// Rename the file at `from` to `to`, refused as [`violetear_core::Error::Exists`] where
    /// something holds `to`, or where the file a `gate` names is not at its etag any more.
    pub fn rename(&self, from: &str, to: &str, gate: Option<&(String, String)>) -> Result<()> {
        let request = match gate {
            Some(gate) => self.gated("MOVE", from, gate),
            None => self.request("MOVE", &self.url(from)),
        };
        let request = request
            .header("Destination", self.url(to))
            .header("Overwrite", "F")
            .body(());
        match self.send(from, request) {
            Err(Error::Core(violetear_core::Error::ChangedOnDisk { .. })) => {
                Err(violetear_core::Error::Exists(to.to_string()).into())
            }
            sent => sent.map(drop),
        }
    }

    /// Fail unless the server goes by an `If`, asked with a write of `bytes`, which the file at
    /// `rel` holds already, on the condition of an etag it is not at.
    pub fn heeds_if(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        let other = (rel.to_string(), "\"another\"".to_string());
        match self.send(rel, self.gated("PUT", rel, &other).body(bytes)) {
            Err(Error::Core(violetear_core::Error::ChangedOnDisk { .. })) => Ok(()),
            Err(e) => Err(e),
            Ok(_) => Err(Error::Remote(format!(
                "{} ignores the If header, without which a rename cut short cannot be put back safely",
                self.host
            ))),
        }
    }

    /// Delete the file at `rel`, one of violetear's own, for good, which Nextcloud's trash bin
    /// would keep otherwise.
    pub fn forget(&self, rel: &str) -> Result<()> {
        self.forget_at(rel, "")
    }

    /// [`forget`](Self::forget) of a file only while it is at `etag`, where a request can go by it.
    fn forget_at(&self, rel: &str, etag: &str) -> Result<()> {
        let mut request =
            (self.request("DELETE", &self.url(rel))).header("X-NC-Skip-Trashbin", "true");
        if strong(etag) {
            request = request.header("If-Match", etag);
        }
        self.send(rel, request.body(())).map(drop)
    }

    /// A request for the file at `rel` that goes by the etag of the file `gate` names, RFC 4918's
    /// `If` with that file's path as its tag.
    fn gated(&self, method: &str, rel: &str, gate: &(String, String)) -> http::request::Builder {
        let (path, etag) = (format!("{}{}", self.base_path, gate.0), &gate.1);
        self.request(method, &self.url(rel))
            .header("If", format!("<{}> ([{etag}])", escaped(&path)))
    }

    /// Whether a delete goes into a trash bin it can be restored from, as Nextcloud's does while
    /// its files_trashbin app is on, which its capabilities say as `files.undelete`. A plain
    /// WebDAV server, or one whose answer does not say so, deletes for good.
    pub fn keeps_deleted(&self) -> bool {
        let origin = (self.previews.as_deref())
            .and_then(|previews| previews.strip_suffix("/index.php/core/preview"));
        let Some(origin) = origin else {
            return false;
        };
        let url = format!("{origin}/ocs/v2.php/cloud/capabilities?format=json");
        let request = (self.request("GET", &url))
            .header("OCS-APIRequest", "true")
            .body(());
        let body = (self.send("the server's capabilities", request))
            .and_then(|mut response| (response.body_mut().read_to_vec()).map_err(|e| self.lost(e)));
        let said = body.ok().and_then(|body| {
            let capabilities: serde_json::Value = serde_json::from_slice(&body).ok()?;
            capabilities
                .pointer("/ocs/data/capabilities/files/undelete")?
                .as_bool()
        });
        said.unwrap_or(false)
    }

    /// Write Nextcloud's preview of the file `fileid`, `edge` pixels at most either way, into
    /// `into`, and answer the extension of its kind among [`PREVIEWS`], or `None` where the server
    /// says with a 404 that it makes none, as for a format it has no provider for, or sends an
    /// image of a kind violetear does not decode. A plain WebDAV server, which has no previews, and
    /// an answer that is no image, as a login page some proxy sends, are refused as
    /// [`violetear_core::Error::NotFound`].
    pub fn preview(
        &self,
        fileid: i64,
        edge: u32,
        into: &mut impl Write,
    ) -> Result<Option<&'static str>> {
        let none = || {
            Error::Core(violetear_core::Error::NotFound(format!(
                "a preview of {fileid}"
            )))
        };
        let Some(previews) = &self.previews else {
            return Err(none());
        };
        let url = format!("{previews}?fileId={fileid}&x={edge}&y={edge}&a=1");
        let mut response = match self.send("a preview", self.request("GET", &url).body(())) {
            Err(Error::Core(violetear_core::Error::NotFound(_))) => return Ok(None),
            response => response?,
        };
        let kind = (response.headers().get("content-type"))
            .and_then(|k| k.to_str().ok())
            .and_then(|k| k.split(';').next());
        let Some((_, ext)) = PREVIEWS.iter().find(|(of, _)| Some(*of) == kind) else {
            return match kind {
                Some(kind) if kind.starts_with("image/") => Ok(None),
                _ => Err(none()),
            };
        };
        std::io::copy(&mut response.body_mut().as_reader(), into).map_err(|e| self.lost(e))?;
        Ok(Some(ext))
    }

    /// The address of the file at `rel`.
    fn url(&self, rel: &str) -> String {
        format!("{}{}", self.base, escaped(rel))
    }

    fn request(&self, method: &str, url: &str) -> http::request::Builder {
        http::Request::builder()
            .method(Method::from_bytes(method.as_bytes()).expect("a method is a token"))
            .uri(url)
            .header("Authorization", &self.auth)
    }

    /// Send `request` about `what`, and answer its response where its status says it succeeded,
    /// else the error that status stands for.
    fn send(
        &self,
        what: &str,
        request: http::Result<http::Request<impl AsSendBody>>,
    ) -> Result<Response<Body>> {
        let request = request.map_err(|e| Error::Protocol(format!("a request for {what}: {e}")))?;
        if self.stopped() {
            return Err(self.lost("the library was closed"));
        }
        let response = self.agent.run(request).map_err(|e| self.lost(e))?;
        match response.status().as_u16() {
            200..=299 => Ok(response),
            401 => Err(Error::Login(format!("{} refused the login", self.host))),
            404 => Err(Error::Core(violetear_core::Error::NotFound(
                what.to_string(),
            ))),
            412 => Err(Error::Core(violetear_core::Error::ChangedOnDisk {
                current: UNKNOWN,
            })),
            status => {
                let said = format!("{} answered {status} for {what}", self.host);
                Err(match status {
                    // Refused as asked, as a locked file's 423, so nothing was done.
                    400..=499 => Error::Core(violetear_core::Error::Io(said)),
                    _ => Error::Remote(said),
                })
            }
        }
    }

    /// What a request that did not get through, or whose answer broke off, fails with, apart
    /// from a status the server answered, which concerns the one file asked for.
    fn lost(&self, e: impl std::fmt::Display) -> Error {
        Error::Lost(format!("{}: {e}", self.host))
    }
}

/// Whether `host`, an IPv6 address without its brackets, names this machine.
pub(crate) fn is_here(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// What errors call the folder `dir`.
fn named(dir: &str) -> &str {
    match dir {
        "" => "the library's root",
        dir => dir,
    }
}

/// `path` with each part between its slashes escaped.
fn escaped(path: impl AsRef<[u8]>) -> String {
    percent_encode(path.as_ref(), KEPT).to_string()
}

/// The `Authorization` header that logs in as `login` with `password`.
pub(crate) fn basic(login: &str, password: &str) -> String {
    let login = base64::engine::general_purpose::STANDARD.encode(format!("{login}:{password}"));
    format!("Basic {login}")
}

/// The client every server shares the setup of: TLS through rustls and aws-lc-rs with the
/// system's roots, the statuses read here and not as errors, and WebDAV's methods allowed.
pub(crate) fn agent() -> ureq::Agent {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::Specific(roots()))
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .timeout_connect(Some(CONNECT))
        .timeout_per_read(Some(QUIET))
        .timeout_per_write(Some(QUIET))
        // The walk's four requests and the window's thumbnails at once.
        .max_idle_connections_per_host(8)
        .build()
        .new_agent()
}

/// The system's root certificates, read once.
fn roots() -> Arc<Vec<Certificate<'static>>> {
    static ROOTS: OnceLock<Arc<Vec<Certificate<'static>>>> = OnceLock::new();
    let roots = ROOTS.get_or_init(|| {
        let found = rustls_native_certs::load_native_certs();
        for e in &found.errors {
            tracing::warn!("a root certificate does not read: {e}");
        }
        let certs = found.certs.iter();
        Arc::new(certs.map(|c| Certificate::from_der(c).to_owned()).collect())
    });
    roots.clone()
}

/// The value of the response's `header`, an etag, where it holds one.
fn etag_of(response: &Response<Body>, header: &str) -> Option<String> {
    let value = response.headers().get(header)?.to_str().ok()?;
    Some(value.to_string()).filter(|v| !v.is_empty())
}

/// The time an HTTP date names, in whole seconds counted as nanoseconds, or 0 for none.
fn seconds(date: &str) -> i64 {
    chrono::DateTime::parse_from_rfc2822(date)
        .map_or(0, |t| t.timestamp().saturating_mul(1_000_000_000))
}

/// The entries of a `multistatus` listing whose hrefs lie under `base_path`, each property read
/// from a `propstat` whose status is 200, since a server answers one it does not know as 404, with
/// the paths that are no UTF-8.
fn listing(text: &str, base_path: &str) -> Result<(Vec<Entry>, Vec<Unnamed>)> {
    let doc = Document::parse(text)
        .map_err(|e| Error::Protocol(format!("a listing that does not read: {e}")))?;
    let (mut entries, mut unnamed) = (Vec::new(), Vec::new());
    for response in doc
        .descendants()
        .filter(|n| n.has_tag_name((DAV, "response")))
    {
        let href = child(response, "href").and_then(|n| n.text()).unwrap_or("");
        let Some(rel) = rel_of(href, base_path) else {
            tracing::warn!("{href} is no path in the library, so it is left out");
            continue;
        };
        let mut entry = Entry {
            rel: String::new(),
            folder: false,
            etag: None,
            size: 0,
            mtime_ns: 0,
            fileid: None,
        };
        for propstat in response
            .children()
            .filter(|n| n.has_tag_name((DAV, "propstat")))
        {
            let status = child(propstat, "status")
                .and_then(|n| n.text())
                .unwrap_or("");
            if status.split_whitespace().nth(1) != Some("200") {
                continue;
            }
            let props = child(propstat, "prop")
                .into_iter()
                .flat_map(|p| p.children());
            for prop in props.filter(Node::is_element) {
                let text = prop.text().unwrap_or("").trim();
                match (prop.tag_name().namespace(), prop.tag_name().name()) {
                    (Some(DAV), "getetag") => entry.etag = Some(text.to_string()),
                    (Some(DAV), "getlastmodified") => {
                        entry.mtime_ns = seconds(text);
                    }
                    (Some(DAV), "getcontentlength") => entry.size = text.parse().unwrap_or(0),
                    (Some(DAV), "resourcetype") => {
                        entry.folder = child(prop, "collection").is_some()
                    }
                    (Some(OC), "fileid") => entry.fileid = text.parse().ok(),
                    _ => {}
                }
            }
        }
        entry.etag = entry.etag.filter(|e| !e.is_empty());
        match String::from_utf8(rel) {
            Ok(rel) => entries.push(Entry { rel, ..entry }),
            Err(e) => unnamed.push((OsString::from_vec(e.into_bytes()).into(), entry.folder)),
        }
    }
    Ok((entries, unnamed))
}

/// The element of DAV's `name` in `node`.
fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name((DAV, name)))
}

/// The path relative to the root that `href` names, `None` for one outside the root or one with
/// an empty, `.` or `..` part, which a server's answer never picks.
fn rel_of(href: &str, base_path: &str) -> Option<Vec<u8>> {
    // An href may be a whole address, its path starting at the first `/` after the host.
    let path = match href.split_once("://") {
        Some((_, rest)) => &rest[rest.find('/')?..],
        None => href,
    };
    let mut path: Vec<u8> = percent_decode_str(path).collect();
    // The root may come without its slash.
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    let rel = path.strip_prefix(base_path.as_bytes())?;
    let rel = rel.strip_suffix(b"/").unwrap_or(rel);
    let mut parts = rel.split(|b| *b == b'/');
    let plain = parts.all(|part| !matches!(part, b"" | b"." | b".."));
    (rel.is_empty() || plain).then(|| rel.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_names_its_root_and_its_previews_and_keeps_the_password_off_the_wire() {
        let server = Server::new(
            "https://cloud.example/nc/remote.php/dav/files/me/My Photos",
            "me",
            "pw",
        )
        .unwrap();
        assert_eq!(
            server.base,
            "https://cloud.example/nc/remote.php/dav/files/me/My%20Photos/"
        );
        assert_eq!(server.base_path, "/nc/remote.php/dav/files/me/My Photos/");
        let escaped = "https://cloud.example/nc/remote.php/dav/files/me/My%20Photos/";
        assert_eq!(Server::new(escaped, "me", "pw").unwrap().base, server.base);
        assert_eq!(
            server.previews.as_deref(),
            Some("https://cloud.example/nc/index.php/core/preview")
        );
        assert_eq!(
            server.url("2025/Alps 1/a#b.jpg"),
            "https://cloud.example/nc/remote.php/dav/files/me/My%20Photos/2025/Alps%201/a%23b.jpg"
        );
        assert!(
            Server::new("https://[::1]:8443/dav/", "me", "pw")
                .unwrap()
                .previews
                .is_none()
        );
        assert!(Server::new("http://127.0.0.1:8080/dav/", "me", "pw").is_ok());
        for refused in [
            "http://cloud.example/dav/",
            "ftp://cloud.example/",
            "https://me@cloud.example/",
        ] {
            assert!(
                matches!(Server::new(refused, "me", "pw"), Err(Error::Refused(_))),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_listing_reads_each_entry_and_leaves_out_what_is_not_the_librarys() {
        let base = "/remote.php/dav/files/me/";
        let text = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns" xmlns:s="http://sabredav.org/ns">
 <d:response><d:href>/remote.php/dav/files/me/</d:href>
  <d:propstat><d:prop><d:getetag>"root"</d:getetag><d:resourcetype><d:collection/></d:resourcetype><oc:fileid>7</oc:fileid></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>https://cloud.example/remote.php/dav/files/me/Alps%201/IMG_1.JPG</d:href>
  <d:propstat><d:prop><d:getetag>&quot;a1&quot;</d:getetag><d:getlastmodified>Mon, 14 Dec 2026 10:00:00 GMT</d:getlastmodified><d:getcontentlength>1234</d:getcontentlength><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  <d:propstat><d:prop><oc:fileid>9</oc:fileid></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
 <d:response><d:href>/remote.php/dav/files/me/../other/</d:href></d:response>
 <d:response><d:href>/remote.php/dav/files/you/</d:href></d:response>
</d:multistatus>"#;
        let (entries, unnamed) = listing(text, base).unwrap();
        assert!(unnamed.is_empty());
        assert_eq!(
            entries,
            [
                Entry {
                    rel: String::new(),
                    folder: true,
                    etag: Some("\"root\"".to_string()),
                    size: 0,
                    mtime_ns: 0,
                    fileid: Some(7),
                },
                Entry {
                    rel: "Alps 1/IMG_1.JPG".to_string(),
                    folder: false,
                    etag: Some("\"a1\"".to_string()),
                    size: 1234,
                    mtime_ns: 1_797_242_400_000_000_000,
                    fileid: None,
                },
            ]
        );
    }
}
