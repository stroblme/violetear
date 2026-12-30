//! A WebDAV server on a thread, over a folder, for the protocol's paths: `PROPFIND` with
//! Nextcloud's fileids and folder etags that move with anything below them, ranged and conditional
//! `GET`s, conditional `PUT`s, `MKCOL`s, `DELETE`s, Nextcloud's preview endpoint, its capabilities as a
//! server with a trash bin and its Login Flow v2, one request a connection. The tests and the
//! window's drills (the `test-server` feature) run it, so neither reaches the network.
//!
//! Beside the library it serves the folder's files to anyone under `/release/`, each by way of a
//! redirect to `/served/`, as GitHub serves a release's.
//!
//! A plain one sends no fileids, makes no previews, offers no login flow, dates a file by its upload
//! and gives a folder an etag that moves with its own entries alone, as Apache's mod_dav does.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use violetear_core::fs::Etag;

/// `test:secret`, the only login it takes, which its login flow hands out as `test` and the app
/// password `secret`.
const LOGIN: &str = "Basic dGVzdDpzZWNyZXQ=";

/// The same login by the address its login flow names the user by, as Nextcloud takes an app
/// password with the login name it was made for.
const LOGIN_BY_MAIL: &str = "Basic dGVzdEBleGFtcGxlLm9yZzpzZWNyZXQ=";

/// The token its login flow polls with.
const TOKEN: &str = "t0k3n";

/// A request as it came, for the tests to count and look into.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// The path, decoded, and the query.
    pub path: String,
    /// The path as it came, percent-encoded, which may name a file whose name is no UTF-8.
    encoded: String,
    headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        let found = self
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }
}

/// How a server tells its files' versions apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Etags {
    /// As Nextcloud does.
    Strong,
    /// `W/"…"`, which its `If-Match` never matches, as RFC 9110 has it.
    Weak,
    /// Not at all.
    None,
}

pub struct Dav {
    /// The library's root, as a client is given it.
    pub url: String,
    /// `http://127.0.0.1:<port>`, the address a user would type for its login flow.
    pub origin: String,
    shared: Arc<Shared>,
}

struct Shared {
    root: PathBuf,
    /// Where its files are served, `/remote.php/dav/files/test` or a plain `/dav`.
    prefix: &'static str,
    nextcloud: bool,
    requests: Mutex<Vec<Request>>,
    /// A path whose next `GET` is followed by another tool's write to it.
    meddled: Mutex<Option<String>>,
    /// A path whose `GET`s fail with a 500.
    failing: Mutex<Option<String>>,
    /// How often its login flow was polled, the first poll finding nobody signed in yet.
    polls: Mutex<u32>,
    /// How long each answer waits, as a distant server's would.
    slow: Mutex<Duration>,
    /// How much of the next body sent to it is read.
    cut_upload: Mutex<Option<usize>>,
    /// How much of each body is sent, and how long the connection then stays open.
    cut: Mutex<Option<(usize, Duration)>>,
    etags: Mutex<Etags>,
    /// After how many more writes the link is gone, and whether the last of them is carried out.
    severed: Mutex<Option<(usize, bool)>>,
    /// Names another tool takes once so many more writes are carried out.
    planted: Mutex<Option<(usize, Vec<String>)>>,
    /// The path of a file that is locked, whose writes fail with a 423.
    locked: Mutex<Option<String>>,
    /// Whether it goes by a request's `If`.
    heeds_if: Mutex<bool>,
    /// The kind its previews say they are.
    previews: Mutex<&'static str>,
}

impl Dav {
    /// Serve `root`, as Nextcloud does or as a plain WebDAV server.
    pub fn start(root: &Path, nextcloud: bool) -> Dav {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let prefix = if nextcloud {
            "/remote.php/dav/files/test"
        } else {
            "/dav"
        };
        let shared = Arc::new(Shared {
            root: root.to_path_buf(),
            prefix,
            nextcloud,
            requests: Mutex::default(),
            meddled: Mutex::default(),
            failing: Mutex::default(),
            polls: Mutex::default(),
            slow: Mutex::default(),
            cut_upload: Mutex::default(),
            cut: Mutex::default(),
            etags: Mutex::new(Etags::Strong),
            severed: Mutex::default(),
            planted: Mutex::default(),
            locked: Mutex::default(),
            heeds_if: Mutex::new(true),
            previews: Mutex::new("image/jpeg"),
        });
        let serving = shared.clone();
        // It ends with the test's process.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = serving.clone();
                std::thread::spawn(move || {
                    let _ = serve(stream, &shared);
                });
            }
        });
        Dav {
            url: format!("http://127.0.0.1:{port}{prefix}/"),
            origin: format!("http://127.0.0.1:{port}"),
            shared,
        }
    }

    /// The requests since the last [`forget`](Self::forget).
    pub fn requests(&self) -> Vec<Request> {
        self.shared.requests.lock().unwrap().clone()
    }

    pub fn forget(&self) {
        self.shared.requests.lock().unwrap().clear();
    }

    /// Answer each `GET` of the file at `rel` with a 500, or with `None` none.
    pub fn fail(&self, rel: Option<&str>) {
        *self.shared.failing.lock().unwrap() = rel.map(String::from);
    }

    /// Hold each answer back by `wait`, as a distant server's comes late.
    pub fn slow(&self, wait: Duration) {
        *self.shared.slow.lock().unwrap() = wait;
    }

    /// Put `bytes` into the folder as `name`, for `/release/`, and answer their blake3 hash.
    pub fn release(&self, name: &str, bytes: &[u8]) -> String {
        std::fs::write(self.shared.root.join(name), bytes).unwrap();
        blake3::hash(bytes).to_hex().to_string()
    }

    /// Send only the first bytes of each longer body and close the connection after a while, as a
    /// link that breaks off or falls silent does, or with `None` whole ones again.
    pub fn cut(&self, after: Option<(usize, Duration)>) {
        *self.shared.cut.lock().unwrap() = after;
    }

    /// Close the connection once the first bytes of the next longer body sent to it are read, as a
    /// link that breaks off does, which leaves them under the file's name on a plain server, where
    /// Nextcloud lets go of them.
    pub fn cut_upload(&self, after: usize) {
        *self.shared.cut_upload.lock().unwrap() = Some(after);
    }

    /// Tell the files' versions apart by `etags` from now on.
    pub fn etags(&self, etags: Etags) {
        *self.shared.etags.lock().unwrap() = etags;
    }

    /// Have the link break off at the `n`th write from now, `PUT`, `MOVE`, `MKCOL` or `DELETE`, which gets no
    /// answer and is carried out where it `lands`, and take nothing after it, or with `None` have
    /// the link back.
    pub fn sever(&self, at: Option<(usize, bool)>) {
        *self.shared.severed.lock().unwrap() = at;
    }

    /// Put a file at each of `rels` once the `n`th write from now is carried out, as another tool
    /// would.
    pub fn plant(&self, n: usize, rels: &[&str]) {
        let rels = rels.iter().map(|rel| rel.to_string()).collect();
        *self.shared.planted.lock().unwrap() = Some((n, rels));
    }

    /// Refuse each write to the file at `rel` with a 423, as Nextcloud does while another holds it
    /// locked, or with `None` none.
    pub fn lock(&self, rel: Option<&str>) {
        *self.shared.locked.lock().unwrap() = rel.map(String::from);
    }

    /// Go by the `If` of a request from now on, as RFC 4918 has it, or by none.
    pub fn heed_if(&self, heeds: bool) {
        *self.shared.heeds_if.lock().unwrap() = heeds;
    }

    /// Say from now on that its previews are of `kind`, as `image/avif`.
    pub fn preview_as(&self, kind: &'static str) {
        *self.shared.previews.lock().unwrap() = kind;
    }

    /// Change the file at `rel` right after its next `GET`, as another tool would.
    pub fn meddle(&self, rel: &str) {
        *self.shared.meddled.lock().unwrap() = Some(rel.to_string());
    }
}

/// Read one request from `stream` and answer it.
fn serve(stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        match line.trim_end().split_once(':') {
            Some((name, value)) => headers.push((name.to_string(), value.trim().to_string())),
            None => break,
        }
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let request = Request {
        method: method.to_string(),
        path: percent_decode_str(path).decode_utf8_lossy().into_owned() + "?" + query,
        encoded: path.to_string(),
        headers,
    };
    let length = request
        .header("content-length")
        .and_then(|l| l.parse().ok());
    let mut body = vec![0; length.unwrap_or(0)];
    let cut = (shared.cut_upload.lock().unwrap()).take_if(|after| *after < body.len());
    body.truncate(cut.unwrap_or(body.len()));
    reader.read_exact(&mut body)?;
    if cut.is_some() {
        if !shared.nextcloud {
            put(shared, &local(shared, path), &request, &body);
        }
        return Ok(());
    }
    shared.requests.lock().unwrap().push(request.clone());
    let slow = *shared.slow.lock().unwrap();
    std::thread::sleep(slow);
    let writes = matches!(method, "PUT" | "MOVE" | "DELETE" | "MKCOL");
    if let Some((left, lands)) = shared.severed.lock().unwrap().as_mut() {
        *left -= usize::from(writes && *left > 0);
        if *left == 0 {
            // The one it broke off at alone, and nothing after it.
            if std::mem::take(lands) && writes {
                respond(shared, &request, &body);
            }
            return Ok(());
        }
    }

    let (status, headers, body) = respond(shared, &request, &body);
    let mut planted = shared.planted.lock().unwrap();
    if let Some((left, rels)) = planted.as_mut().filter(|_| writes) {
        *left -= 1;
        if *left == 0 {
            for rel in rels {
                std::fs::write(shared.root.join(rel), "another's")?;
            }
            *planted = None;
        }
    }
    drop(planted);
    let mut out = stream;
    write!(out, "HTTP/1.1 {status} {}\r\n", reason(status))?;
    for (name, value) in headers {
        write!(out, "{name}: {value}\r\n")?;
    }
    write!(
        out,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    let cut = *shared.cut.lock().unwrap();
    if let Some((sent, open)) = cut.filter(|(sent, _)| *sent < body.len()) {
        out.write_all(&body[..sent])?;
        std::thread::sleep(open);
        return Ok(());
    }
    out.write_all(&body)?;
    out.flush()
}

type Answer = (u16, Vec<(&'static str, String)>, Vec<u8>);

fn respond(shared: &Shared, request: &Request, body: &[u8]) -> Answer {
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    if shared.nextcloud && request.method == "POST" {
        return login_flow(shared, path, request, body);
    }
    if let Some(name) = path.strip_prefix("/release/") {
        // One name leads to another machine unencrypted, an address no machine has.
        let to = match (name, request.header("host")) {
            ("elsewhere", _) | (_, None) => "http://192.0.2.1/".to_string(),
            (name, Some(host)) => format!("http://{host}/served/{name}"),
        };
        return (302, vec![("Location", to)], Vec::new());
    }
    if let Some(name) = path.strip_prefix("/served/") {
        return get(shared, name, &shared.root.join(name), request);
    }
    if !matches!(request.header("authorization"), Some(LOGIN | LOGIN_BY_MAIL)) {
        return (401, Vec::new(), Vec::new());
    }
    if path == "/index.php/core/preview" && shared.nextcloud {
        return preview(shared, query);
    }
    if path == "/ocs/v2.php/cloud/capabilities" && shared.nextcloud {
        let said = r#"{"ocs":{"meta":{"status":"ok"},"data":{"capabilities":{"files":{"undelete":true}}}}}"#;
        return (200, vec![json()], said.as_bytes().to_vec());
    }
    if path == "/ocs/v2.php/cloud/user" && shared.nextcloud {
        let user = r#"{"ocs":{"meta":{"status":"ok"},"data":{"id":"test","display-name":"Test"}}}"#;
        return (200, vec![json()], user.as_bytes().to_vec());
    }
    let Some(rel) = path.strip_prefix(shared.prefix) else {
        return (404, Vec::new(), Vec::new());
    };
    let rel = rel.trim_matches('/');
    let file = local(shared, &request.encoded);
    if let Some(held) = (request.header("if")).filter(|_| *shared.heeds_if.lock().unwrap()) {
        let held = (held.strip_prefix('<')).and_then(|held| held.split_once("> (["));
        let (path, asked) = held.expect("an If names a file by its path and etag");
        let file = local(shared, path);
        if !file.is_file() {
            return (404, Vec::new(), Vec::new());
        }
        if !matches(shared, &file, asked.trim_end_matches("])")) {
            return (412, Vec::new(), Vec::new());
        }
    }
    let writes = matches!(request.method.as_str(), "PUT" | "DELETE" | "MOVE");
    if writes && shared.locked.lock().unwrap().as_deref() == Some(rel) {
        return (423, Vec::new(), Vec::new());
    }
    match request.method.as_str() {
        "PROPFIND" => propfind(shared, &file, request.header("depth") == Some("1")),
        "GET" => get(shared, rel, &file, request),
        "HEAD" => {
            let (status, headers, _) = get(shared, rel, &file, request);
            (status, headers, Vec::new())
        }
        "PUT" => put(shared, &file, request, body),
        "DELETE" if file.is_file() => {
            std::fs::remove_file(&file).unwrap();
            (204, Vec::new(), Vec::new())
        }
        "DELETE" => (404, Vec::new(), Vec::new()),
        "MOVE" => rename(shared, &file, request),
        "MKCOL" if file.exists() => (405, Vec::new(), Vec::new()),
        "MKCOL" => match std::fs::create_dir(&file) {
            Ok(()) => (201, Vec::new(), Vec::new()),
            Err(_) => (409, Vec::new(), Vec::new()),
        },
        _ => (405, Vec::new(), Vec::new()),
    }
}

/// A file's etag, quoted as Nextcloud sends it.
fn etag(path: &Path) -> String {
    let Etag {
        mtime_ns,
        size,
        ino,
    } = Etag::of(path).unwrap();
    format!("\"{mtime_ns:x}-{size:x}-{ino:x}\"")
}

/// The etag `strong` as the server sends it.
fn sent(shared: &Shared, strong: String) -> Option<String> {
    match *shared.etags.lock().unwrap() {
        Etags::Strong => Some(strong),
        Etags::Weak => Some(format!("W/{strong}")),
        Etags::None => None,
    }
}

/// Whether an `If-Match` of `asked` lets the request at the file `path` through.
fn matches(shared: &Shared, path: &Path, asked: &str) -> bool {
    *shared.etags.lock().unwrap() == Etags::Strong && etag(path) == asked
}

/// When a file was last changed, as HTTP dates it.
fn modified(path: &Path) -> String {
    let at = std::fs::metadata(path).unwrap().modified().unwrap();
    let at = chrono::DateTime::<chrono::Utc>::from(at);
    at.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// A folder's etag: Nextcloud's moves with anything below it, a plain server's with the folder's
/// own entries.
fn folder_etag(shared: &Shared, dir: &Path) -> String {
    if !shared.nextcloud {
        return etag(dir);
    }
    let mut all = String::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let tag = match path.is_dir() {
            true => folder_etag(shared, &path),
            false => etag(&path),
        };
        all += &format!("{}={tag};", entry.file_name().to_string_lossy());
    }
    format!("\"{}\"", &blake3::hash(all.as_bytes()).to_hex()[..16])
}

fn propfind(shared: &Shared, dir: &Path, children: bool) -> Answer {
    if !dir.exists() {
        return (404, Vec::new(), Vec::new());
    }
    let mut paths = vec![dir.to_path_buf()];
    if children && dir.is_dir() {
        paths.extend((std::fs::read_dir(dir).unwrap().flatten()).map(|e| e.path()));
        paths[1..].sort();
    }
    let mut xml = String::from(
        r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">"#,
    );
    for path in paths {
        let meta = std::fs::metadata(&path).unwrap();
        let encoded: Vec<String> = (path.strip_prefix(&shared.root).unwrap().iter())
            .map(|p| percent_encode(p.as_bytes(), NON_ALPHANUMERIC).to_string())
            .collect();
        let mut href = format!("{}/{}", shared.prefix, encoded.join("/"));
        let (tag, kind) = match meta.is_dir() {
            true => {
                if !href.ends_with('/') {
                    href.push('/');
                }
                (folder_etag(shared, &path), "<d:collection/>")
            }
            false => (etag(&path), ""),
        };
        let tag = sent(shared, tag).map(|tag| format!("<d:getetag>{tag}</d:getetag>"));
        let (tag, modified) = (tag.unwrap_or_default(), modified(&path));
        let length = match meta.is_dir() {
            true => String::new(),
            false => format!("<d:getcontentlength>{}</d:getcontentlength>", meta.len()),
        };
        let fileid = match shared.nextcloud {
            true => format!("<oc:fileid>{}</oc:fileid>", meta.ino()),
            false => String::new(),
        };
        xml += &format!(
            "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{tag}\
             <d:getlastmodified>{modified}</d:getlastmodified>{length}<d:resourcetype>{kind}</d:resourcetype>\
             {fileid}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>"
        );
        if !shared.nextcloud {
            xml += "<d:propstat><d:prop><oc:fileid/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>";
        }
        xml += "</d:response>";
    }
    xml += "</d:multistatus>";
    let kind = ("Content-Type", "application/xml; charset=utf-8".to_string());
    (207, vec![kind], xml.into_bytes())
}

fn get(shared: &Shared, rel: &str, file: &Path, request: &Request) -> Answer {
    if shared.failing.lock().unwrap().as_deref() == Some(rel) {
        return (500, Vec::new(), Vec::new());
    }
    if !file.is_file() {
        return (404, Vec::new(), Vec::new());
    }
    if (request.header("if-match")).is_some_and(|asked| !matches(shared, file, asked)) {
        return (412, Vec::new(), Vec::new());
    }
    let mut headers = vec![("Last-Modified", modified(file))];
    headers.extend(sent(shared, etag(file)).map(|tag| ("ETag", tag)));
    let bytes = std::fs::read(file).unwrap();
    let mut meddled = shared.meddled.lock().unwrap();
    if meddled.as_deref() == Some(rel) {
        *meddled = None;
        let mut changed = bytes.clone();
        changed.extend_from_slice(b"<!-- meddled -->\n");
        std::fs::write(file, changed).unwrap();
    }
    let range = (request.header("range"))
        .and_then(|r| r.strip_prefix("bytes=")?.split_once('-'))
        .and_then(|(at, last)| Some((at.parse::<usize>().ok()?, last.parse::<usize>().ok()?)));
    match range {
        Some((at, last)) => {
            let end = (last + 1).min(bytes.len());
            let range = format!("bytes {at}-{}/{}", end - 1, bytes.len());
            headers.push(("Content-Range", range));
            (206, headers, bytes[at..end].to_vec())
        }
        None => (200, headers, bytes),
    }
}

fn put(shared: &Shared, file: &Path, request: &Request, body: &[u8]) -> Answer {
    let there = file.is_file();
    let refused = match (request.header("if-match"), request.header("if-none-match")) {
        (Some(asked), _) => !there || !matches(shared, file, asked),
        (None, Some("*")) => there,
        _ => false,
    };
    if refused {
        return (412, Vec::new(), Vec::new());
    }
    if !file.parent().is_some_and(Path::is_dir) {
        return (409, Vec::new(), Vec::new());
    }
    // In place, so the file keeps its inode and its fileid, as Nextcloud keeps a file's id.
    std::fs::write(file, body).unwrap();
    // A plain server knows nothing of ownCloud's header.
    let mtime = request.header("x-oc-mtime").filter(|_| shared.nextcloud);
    if let Some(mtime) = mtime.and_then(|mtime| mtime.parse().ok()) {
        let file = std::fs::File::options().write(true).open(file).unwrap();
        let mtime = std::time::UNIX_EPOCH + Duration::from_secs(mtime);
        file.set_modified(mtime).unwrap();
    }
    let status = if there { 204 } else { 201 };
    let tag = sent(shared, etag(file)).map(|tag| ("ETag", tag));
    (status, tag.into_iter().collect(), Vec::new())
}

/// The file `path` of a request names, `path` being percent-encoded.
fn local(shared: &Shared, path: &str) -> PathBuf {
    let path: Vec<u8> = percent_decode_str(path).collect();
    let rel = path.strip_prefix(shared.prefix.as_bytes()).unwrap();
    let rel = rel.strip_prefix(b"/").unwrap_or(rel);
    shared
        .root
        .join(OsStr::from_bytes(rel.strip_suffix(b"/").unwrap_or(rel)))
}

/// A `MOVE`, which keeps the file on a Nextcloud, its id and etag with it, and on a plain server
/// makes a copy of the same mtime, as one over an object store does, whose etag is another.
fn rename(shared: &Shared, file: &Path, request: &Request) -> Answer {
    let to = request.header("destination").unwrap();
    let to = local(shared, &to[to.find(shared.prefix).unwrap()..]);
    if !file.is_file() {
        return (404, Vec::new(), Vec::new());
    }
    if to.exists() && request.header("overwrite") == Some("F") {
        return (412, Vec::new(), Vec::new());
    }
    match shared.nextcloud {
        true => std::fs::rename(file, to).unwrap(),
        false => {
            let mtime = std::fs::metadata(file).unwrap().modified().unwrap();
            std::fs::copy(file, &to).unwrap();
            (std::fs::File::open(to).unwrap().set_modified(mtime)).unwrap();
            std::fs::remove_file(file).unwrap();
        }
    }
    (201, Vec::new(), Vec::new())
}

/// The photo itself as its preview, for a JPEG, and none of any other file, as Nextcloud without
/// a provider for its format answers.
fn preview(shared: &Shared, query: &str) -> Answer {
    let fileid = (query.split('&'))
        .find_map(|pair| pair.strip_prefix("fileId="))
        .and_then(|id| id.parse::<u64>().ok());
    let found = fileid.and_then(|id| find(&shared.root, id));
    match found {
        Some(path)
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jpg")) =>
        {
            let kind = shared.previews.lock().unwrap().to_string();
            let kind = ("Content-Type", kind);
            (200, vec![kind], std::fs::read(path).unwrap())
        }
        _ => (404, Vec::new(), Vec::new()),
    }
}

/// Nextcloud's Login Flow v2: the flow's start, which answers where to sign in and where to
/// poll, and the poll, which finds nobody signed in the first time and the app password after.
fn login_flow(shared: &Shared, path: &str, request: &Request, body: &[u8]) -> Answer {
    let origin = format!("http://{}", request.header("host").unwrap_or("127.0.0.1"));
    match path {
        "/index.php/login/v2" => {
            let started = format!(
                r#"{{"poll":{{"token":"{TOKEN}","endpoint":"{origin}/login/v2/poll"}},"login":"{origin}/login/v2/flow/abc"}}"#
            );
            (200, vec![json()], started.into_bytes())
        }
        "/login/v2/poll" if body == format!("token={TOKEN}").as_bytes() => {
            let mut polls = shared.polls.lock().unwrap();
            *polls += 1;
            if *polls == 1 {
                return (404, Vec::new(), Vec::new());
            }
            let granted = format!(
                r#"{{"server":"{origin}","loginName":"test@example.org","appPassword":"secret"}}"#
            );
            (200, vec![json()], granted.into_bytes())
        }
        _ => (404, Vec::new(), Vec::new()),
    }
}

fn json() -> (&'static str, String) {
    (
        "Content-Type",
        "application/json; charset=utf-8".to_string(),
    )
}

/// The file below `dir` whose inode is `ino`.
fn find(dir: &Path, ino: u64) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let found = match path.is_dir() {
            true => find(&path, ino),
            false => (entry.metadata().ok()?.ino() == ino).then_some(path),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        302 => "Found",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        412 => "Precondition Failed",
        423 => "Locked",
        500 => "Internal Server Error",
        _ => "Other",
    }
}
