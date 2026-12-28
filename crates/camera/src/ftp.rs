//! The FTP server a camera's Auto FTP Transfer uploads each shot to (user decision 2026-12-17), on
//! threads of `std::net`, listening only while a window has it on.
//!
//! It speaks plain FTP in passive mode, as much of RFC 959 and RFC 2428 as a camera needs to log in
//! with the user and the password the window gives, make and enter folders, which exist for
//! it alone, and store photos. A name that leaves the root or names no photo is refused before
//! its data comes, and each upload is written to a hidden file in the folder shots land in and
//! handed over whole, a RAW+JPEG pair as one shot, while the window names and lands it. Every
//! command but the password is logged at debug level, so a run with
//! `RUST_LOG=violetear_camera=debug` shows what a camera asks.
//!
//! The camera counts a photo as sent at the `226`, which it gets only once the file is synced
//! under a name that [`left_in`] finds, so a photo received and not landed as the app ends lands
//! with the next receiver for its folder, or by [`left`] as its library opens. Landing it cannot
//! come first, since the camera sends a RAW only once its JPEG was answered and the two land under
//! one name.

use crate::{Pairs, stem};
use std::collections::{HashSet, VecDeque};
use std::fs::Permissions;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

/// The port a window listens on, the usual one of an FTP server run without root.
pub const PORT: u16 = 2121;
/// How many ports after the control port passive mode takes, 2122 to 2129 after 2121, before it
/// takes any the system gives.
pub const PASSIVE: u16 = 8;
/// The user a camera logs in as.
pub const USER: &str = "violetear";
/// How often a connection looks whether the receiver stopped while it waits.
const TICK: Duration = Duration::from_millis(500);
/// How long a connection may say nothing before it is closed, and a data connection.
const IDLE: Duration = Duration::from_secs(300);
const DATA_IDLE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// The most connections at once, and the longest command line.
const CONNECTIONS: usize = 8;
const LINE: usize = 4096;
/// How often a transfer is told of at most and over how long its rate is taken, since the a7C II
/// sends at about 0.7 MB/s, so it is looked at for minutes, and how long after its last file it is
/// over, as that camera begins its next file within a second and never closes its connections.
const TOLD: Duration = Duration::from_millis(500);
const RATE: Duration = Duration::from_secs(5);
const OVER: Duration = Duration::from_secs(3);
/// The largest upload taken, past any photo a camera makes.
const MAX_FILE: usize = 1 << 30;
/// What the name of a file still coming in starts with, six letters and digits after it, as the
/// core names a save's temp file, so the library's walk passes over one and removes one that a
/// crash left a day ago (`violetear_core::fs`).
const PART: &str = ".violetear-";
/// What the name of a file received starts with until it lands, when it came and the camera's name
/// after it. Hidden as well, and never removed by a walk.
const RECEIVED: &str = ".violetear-ftp-";

/// A receiver listening, which stops as it is dropped.
pub struct Receiver {
    /// The port it listens on.
    pub port: u16,
    stop: Arc<AtomicBool>,
    news: mpsc::Receiver<News>,
    /// The folder uploads are written to, and every one that was and is still there, whose uploads
    /// are all known.
    folder: Arc<Mutex<PathBuf>>,
    folders: Vec<PathBuf>,
    held: Pairs<Upload>,
    /// The connections logged in.
    logins: usize,
    transfer: Option<Running>,
}

/// A photo the camera uploaded, under the name it gave it, and the hidden file that holds it
/// until it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub name: String,
    pub path: PathBuf,
}

/// What a receiver heard.
pub enum Heard {
    /// A JPEG, a RAW or the two, sharing their stem.
    Shot(Vec<Upload>),
    /// What the user should know: a login or an upload refused, with why.
    Note(String),
    /// Where the transfer stands, as that changes.
    Transfer(Transfer),
}

/// Where a transfer stands, from a camera's login until nothing was on its way for [`OVER`] or its
/// last connection closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transfer {
    /// The files on their way, two at once from an a7C II, each in its place until another takes
    /// it, and none before the first.
    pub files: Vec<Sent>,
    /// How many bytes a second came of late, over every connection.
    pub rate: u64,
    /// How many shots came, a RAW+JPEG pair being one.
    pub photos: usize,
    pub over: bool,
}

/// A file of a transfer, by the camera's name for it, with how many of its bytes came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub name: String,
    pub bytes: u64,
    /// Whether it is still on its way.
    pub coming: bool,
}

/// A transfer while it runs.
#[derive(Default)]
struct Running {
    /// Its files, a finished one until another takes its place, and whether each is on its way.
    files: Vec<(Arc<File>, bool)>,
    /// Since when none is, once one was.
    quiet: Option<Instant>,
    /// The stems of the files that came whole, each a shot.
    came: HashSet<String>,
    /// The bytes of the files no longer on their way.
    bytes: u64,
    /// When [`Receiver::stands`] looked at it within [`RATE`], and how many bytes had come by then.
    looks: VecDeque<(Instant, u64)>,
    told: Option<Transfer>,
}

impl Running {
    fn coming(&self) -> impl Iterator<Item = &File> {
        (self.files.iter()).filter_map(|(file, coming)| coming.then_some(&**file))
    }
}

/// A file on its way, whose bytes the connection that writes them counts.
struct File {
    name: String,
    bytes: AtomicU64,
}

impl File {
    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

/// What a connection tells its receiver.
enum News {
    LoggedIn,
    LoggedOut,
    Coming(Arc<File>),
    /// The file came, or failed to come.
    Came(Arc<File>, Option<Upload>),
    Note(String),
}

/// A connection's login, which tells that it ended however it does.
struct Login<'a>(&'a mpsc::Sender<News>);

impl<'a> Login<'a> {
    fn new(tell: &'a mpsc::Sender<News>) -> Login<'a> {
        let _ = tell.send(News::LoggedIn);
        Login(tell)
    }
}

impl Drop for Login<'_> {
    fn drop(&mut self) {
        let _ = self.0.send(News::LoggedOut);
    }
}

/// What a connection needs to know of its receiver.
struct Shared {
    password: String,
    photo: fn(&str) -> bool,
    folder: Arc<Mutex<PathBuf>>,
    stop: Arc<AtomicBool>,
    tell: mpsc::Sender<News>,
    open: AtomicUsize,
}

impl Receiver {
    /// Listen on `port` of every IPv4 address, any free one for 0, for uploads by [`USER`] with
    /// `password` of the files whose name `photo` takes, written to `folder` until they land,
    /// those a receiver before left there among them.
    pub fn start(
        port: u16,
        password: &str,
        photo: fn(&str) -> bool,
        folder: &Path,
    ) -> std::io::Result<Receiver> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, news) = mpsc::channel();
        let mut receiver = Receiver {
            port,
            stop: stop.clone(),
            news,
            folder: Arc::default(),
            folders: Vec::new(),
            held: Pairs(Vec::new()),
            logins: 0,
            transfer: None,
        };
        // Before the first connection, whose uploads are told of.
        receiver.move_to(folder);
        let shared = Arc::new(Shared {
            password: password.to_string(),
            photo,
            folder: receiver.folder.clone(),
            stop,
            tell,
            open: AtomicUsize::new(0),
        });
        std::thread::Builder::new()
            .name("ftp".into())
            .spawn(move || listen(&listener, &shared))?;
        Ok(receiver)
    }

    /// Write uploads to `folder` from now on, and hand over those a receiver left there, or this one
    /// where the folder was gone as this was last asked, as on a drive unplugged and plugged in
    /// again.
    pub fn move_to(&mut self, folder: &Path) {
        self.folders.retain(|f| f.is_dir());
        if folder.is_dir() && !self.folders.iter().any(|f| f == folder) {
            self.folders.push(folder.to_path_buf());
            for upload in left_in(folder) {
                self.held.push(upload.name.clone(), upload);
            }
        }
        *self.folder.lock().unwrap_or_else(PoisonError::into_inner) = folder.to_path_buf();
    }

    /// Wait up to `wait` for news, and answer what came meanwhile, where the transfer stands and the
    /// shots complete by now: the files sharing a stem, or one that waited a second for a partner
    /// with none on its way.
    pub fn poll(&mut self, wait: Duration) -> Vec<Heard> {
        let mut heard = Vec::new();
        let mut next = match self.news.recv_timeout(wait) {
            Ok(news) => Some(news),
            // Only where the listener died, which it tells.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(wait);
                None
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
        };
        while let Some(news) = next {
            match news {
                News::LoggedIn => {
                    self.logins += 1;
                    self.transfer.get_or_insert_default();
                }
                News::LoggedOut => self.logins -= 1,
                News::Coming(file) => {
                    let transfer = self.transfer.get_or_insert_default();
                    transfer.quiet = None;
                    if transfer.files.is_empty() {
                        // The rate leaves out the camera's pause after its login.
                        transfer.looks.clear();
                    }
                    match transfer.files.iter_mut().find(|(_, coming)| !coming) {
                        Some(place) => *place = (file, true),
                        None => transfer.files.push((file, true)),
                    }
                }
                News::Came(file, upload) => {
                    let transfer = self.transfer.get_or_insert_default();
                    let place = (transfer.files.iter_mut()).find(|(f, _)| Arc::ptr_eq(f, &file));
                    if let Some((_, coming)) = place {
                        *coming = false;
                    }
                    transfer.bytes += file.bytes();
                    let none = transfer.coming().next().is_none();
                    transfer.quiet = none.then(Instant::now);
                    if let Some(upload) = upload {
                        transfer.came.insert(stem(&upload.name));
                        self.held.push(upload.name.clone(), upload);
                    }
                }
                News::Note(note) => heard.push(Heard::Note(note)),
            }
            next = self.news.try_recv().ok();
        }
        heard.extend(self.stands().map(Heard::Transfer));
        let coming: Vec<String> = (self.transfer.iter().flat_map(Running::coming))
            .map(|file| stem(&file.name))
            .collect();
        let shots = self.held.complete(Instant::now(), &coming);
        heard.extend(shots.into_iter().map(Heard::Shot));
        heard
    }

    /// Where the transfer stands, once it changed and [`TOLD`] after it was looked at last, and at
    /// its end how many shots came.
    fn stands(&mut self) -> Option<Transfer> {
        let (running, now) = (self.transfer.as_mut()?, Instant::now());
        if self.logins == 0 || running.quiet.is_some_and(|since| now - since >= OVER) {
            let photos = running.came.len();
            self.transfer = None;
            return Some(Transfer {
                photos,
                over: true,
                ..Transfer::default()
            });
        }
        if (running.looks.back()).is_some_and(|(at, _)| now - *at < TOLD) {
            return None;
        }
        let bytes = running.bytes + running.coming().map(File::bytes).sum::<u64>();
        running.looks.push_back((now, bytes));
        running.looks.retain(|(at, _)| now - *at <= RATE);
        let (since, before) = running.looks[0];
        let sent = |(file, coming): &(Arc<File>, bool)| Sent {
            name: file.name.clone(),
            bytes: file.bytes(),
            coming: *coming,
        };
        let stands = Transfer {
            files: running.files.iter().map(sent).collect(),
            // Nothing over no time is no number, and so 0.
            rate: ((bytes - before) as f64 / (now - since).as_secs_f64()) as u64,
            photos: running.came.len(),
            over: false,
        };
        let changed = running.told.replace(stands.clone()).as_ref() != Some(&stands);
        changed.then_some(stands)
    }

    /// Every file that came and was not handed over yet, as shots, whether its partner came or
    /// not, for a receiver that stops.
    pub fn rest(&mut self) -> Vec<Vec<Upload>> {
        while let Ok(news) = self.news.try_recv() {
            if let News::Came(_, Some(file)) = news {
                self.held.push(file.name.clone(), file);
            }
        }
        self.held.rest()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A new password from the system's randomness: six lower-case letters, few as it is typed on the
/// camera's keyboard. They are enough here, since each wrong one waits a second over
/// [`CONNECTIONS`] at most and only while a receiver runs, so trying half of the 309 million takes
/// seven months.
pub fn password() -> std::io::Result<String> {
    Ok((crate::random::<6>()?.iter())
        .map(|b| char::from(b'a' + b % 26))
        .collect())
}

/// The addresses a camera can reach this machine at, its own on each network it is on over Ethernet
/// or Wi-Fi, the default route's first. A VPN's is left out, unless the machine is on no such
/// network and its default route's is all there is to say.
pub fn addresses() -> Vec<Ipv4Addr> {
    let own = crate::mac::networks().into_iter().map(|(own, _)| own);
    in_order(own.collect(), default_address())
}

/// The addresses `own` once each, `default` first where it is among them or there are none.
fn in_order(own: Vec<Ipv4Addr>, default: Option<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let first = default.filter(|ip| own.is_empty() || own.contains(ip));
    let mut all: Vec<Ipv4Addr> = Vec::new();
    for ip in first.into_iter().chain(own) {
        if !all.contains(&ip) {
            all.push(ip);
        }
    }
    all
}

/// This machine's address on the network its default route leaves by, found without sending
/// anything.
fn default_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // TEST-NET-1, which only picks the route.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip).filter(|ip| !ip.is_unspecified()),
        IpAddr::V6(_) => None,
    }
}

/// Take connections until the receiver stops, each on a thread of its own.
fn listen(listener: &TcpListener, shared: &Arc<Shared>) {
    while !shared.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) if shared.open.load(Ordering::Relaxed) >= CONNECTIONS => {
                let _ = stream.write_all(b"421 Too many connections\r\n");
            }
            Ok((stream, peer)) => {
                shared.open.fetch_add(1, Ordering::Relaxed);
                let shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name("ftp".into())
                    .spawn(move || {
                        if let Err(e) = serve(stream, &shared) {
                            tracing::debug!("ftp {peer}: {e}");
                        }
                        shared.open.fetch_sub(1, Ordering::Relaxed);
                    });
                if let Err(e) = spawned {
                    tracing::warn!("cannot serve an FTP connection: {e}");
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = (shared.tell).send(News::Note(format!("Cannot take a connection: {e}")));
                std::thread::sleep(TICK);
            }
        }
    }
}

/// One camera's connection: its commands, a line each, answered until it quits, says nothing for
/// [`IDLE`] or the receiver stops.
fn serve(stream: TcpStream, shared: &Shared) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TICK))?;
    let (local, peer) = (stream.local_addr()?, stream.peer_addr()?.ip());
    let mut out = stream.try_clone()?;
    let mut lines = BufReader::new(stream);
    reply(&mut out, "220 violetear takes photos")?;
    let (mut user, mut login) = (None, None);
    // The directory it is in, from the root, and the passive listener for its next transfer.
    let mut cwd: Vec<String> = Vec::new();
    let mut passive: Option<TcpListener> = None;
    let (mut line, mut heard) = (String::new(), Instant::now());
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return reply(&mut out, "421 violetear stopped taking photos");
        }
        let room = LINE.saturating_sub(line.len()) as u64;
        match (&mut lines).take(room).read_line(&mut line) {
            Ok(_) if line.ends_with('\n') => {}
            // The end of the connection, or a line longer than any command.
            Ok(_) => return Ok(()),
            Err(e) if timed_out(&e) && heard.elapsed() > IDLE => {
                return reply(&mut out, "421 Closing an idle connection");
            }
            Err(e) if timed_out(&e) => continue,
            Err(e) => return Err(e),
        }
        heard = Instant::now();
        let text = std::mem::take(&mut line);
        let text = text.trim_end_matches(['\r', '\n']);
        let (verb, arg) = text.split_once(' ').unwrap_or((text, ""));
        let verb = verb.to_ascii_uppercase();
        match verb.as_str() {
            "PASS" => tracing::debug!("ftp {peer}: PASS …"),
            _ => tracing::debug!("ftp {peer}: {text}"),
        }
        let answer = match verb.as_str() {
            "USER" => {
                (user, login) = (Some(arg.to_string()), None);
                "331 Password, please".to_string()
            }
            "PASS" if user.as_deref() == Some(USER) && arg == shared.password => {
                login = Some(Login::new(&shared.tell));
                "230 Logged in".to_string()
            }
            "PASS" => {
                // Slows a guess down.
                std::thread::sleep(Duration::from_secs(1));
                let note = format!(
                    "A camera at {peer} logged in with a user or password violetear did not make"
                );
                let _ = shared.tell.send(News::Note(note));
                "530 Wrong user or password".to_string()
            }
            "QUIT" => return reply(&mut out, "221 Goodbye"),
            "NOOP" => "200 OK".to_string(),
            "SYST" => "215 UNIX Type: L8".to_string(),
            "FEAT" => "211-Features\r\n EPSV\r\n PASV\r\n UTF8\r\n211 End".to_string(),
            "OPTS" => "200 OK".to_string(),
            // ponytail: FTPES needs a certificate the camera trusts, which comes later.
            "AUTH" => "502 violetear speaks plain FTP only".to_string(),
            _ if login.is_none() => "530 Log in first".to_string(),
            "PWD" | "XPWD" => format!("257 \"/{}\" is the current directory", cwd.join("/")),
            "CWD" | "XCWD" | "CDUP" | "XCUP" => {
                let to = if verb.contains("UP") { ".." } else { arg };
                match resolve(&cwd, to) {
                    Some(to) => {
                        cwd = to;
                        "250 OK".to_string()
                    }
                    None => "550 That leaves the folder".to_string(),
                }
            }
            // Every folder exists, as the shots land under the import's template anyway.
            "MKD" | "XMKD" => match resolve(&cwd, arg) {
                Some(made) => format!("257 \"/{}\" made", made.join("/")),
                None => "550 That leaves the folder".to_string(),
            },
            "TYPE" | "MODE" | "STRU" => "200 OK".to_string(),
            "PASV" | "EPSV" => match (open_passive(local), local.ip()) {
                (Ok((listener, port)), IpAddr::V4(ip)) => {
                    passive = Some(listener);
                    let [a, b, c, d] = ip.octets();
                    match verb.as_str() {
                        "PASV" => format!(
                            "227 Entering Passive Mode ({a},{b},{c},{d},{},{})",
                            port >> 8,
                            port & 0xff
                        ),
                        _ => format!("229 Entering Extended Passive Mode (|||{port}|)"),
                    }
                }
                (Ok(_), IpAddr::V6(_)) => "425 Passive mode over IPv4 only".to_string(),
                (Err(e), _) => format!("425 Cannot listen: {e}"),
            },
            "PORT" | "EPRT" => {
                "502 Set Passive Mode to On for this server on the camera".to_string()
            }
            // Nothing is listed, so the camera never finds a name taken.
            "SIZE" | "MDTM" => "550 No such file".to_string(),
            "LIST" | "NLST" | "MLSD" => match passive.take() {
                Some(listener) => {
                    reply(&mut out, "150 Listing")?;
                    match accept(&listener, peer, &shared.stop) {
                        Ok(_) => "226 Listed".to_string(),
                        Err(e) => format!("425 {e}"),
                    }
                }
                None => "425 Use PASV first".to_string(),
            },
            "STOR" => store(&mut out, shared, &cwd, arg, passive.take(), peer)?,
            "ALLO" => "202 OK".to_string(),
            "ABOR" => "226 OK".to_string(),
            _ => "502 Not implemented".to_string(),
        };
        reply(&mut out, &answer)?;
    }
}

/// The shots a receiver left in `folder`, whether their partner came or not, for a folder none is
/// on for.
pub fn left(folder: &Path) -> Vec<Vec<Upload>> {
    let mut held = Pairs(Vec::new());
    for upload in left_in(folder) {
        held.push(upload.name.clone(), upload);
    }
    held.rest()
}

/// The uploads in `folder` that were received and have not landed, in the order they came.
fn left_in(folder: &Path) -> Vec<Upload> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut left: Vec<(u128, Upload)> = entries
        .filter_map(|entry| {
            let file = entry.file_name();
            let (at, name) = file.to_str()?.strip_prefix(RECEIVED)?.split_once('-')?;
            let (name, path) = (name.to_string(), entry.path());
            Some((at.parse().ok()?, Upload { name, path }))
        })
        .collect();
    left.sort_by_key(|(at, _)| *at);
    left.into_iter().map(|(_, upload)| upload).collect()
}

/// Take the upload of `path` from the directory `cwd` over the data connection `passive` listens
/// for, from `peer` alone, into the folder shots land in, and answer the reply that closes it. A
/// file the disk does not take is answered as not sent, and told of.
fn store(
    out: &mut TcpStream,
    shared: &Shared,
    cwd: &[String],
    path: &str,
    passive: Option<TcpListener>,
    peer: IpAddr,
) -> std::io::Result<String> {
    let name = path.rsplit('/').next().unwrap_or_default();
    if resolve(cwd, path).is_none() || matches!(name, "" | "." | "..") {
        return Ok("553 That leaves the folder".to_string());
    }
    if !(shared.photo)(name) {
        let note = format!("The camera sent {name}, which is no photo, so it was refused");
        let _ = shared.tell.send(News::Note(note));
        return Ok("553 violetear takes photos only".to_string());
    }
    let Some(listener) = passive else {
        return Ok("425 Use PASV first".to_string());
    };
    let unsaved = |code, e: std::io::Error| {
        // The kind alone, as `tempfile` puts the temp file's name after its errors.
        let why = format!("Cannot save {name}: {}", e.kind());
        let note = format!("{why}, so the camera counts it as not sent");
        let _ = shared.tell.send(News::Note(note));
        format!("{code} {why}")
    };
    let folder = (shared.folder.lock())
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let part = tempfile::Builder::new()
        .prefix(PART)
        .rand_bytes(6)
        .permissions(Permissions::from_mode(0o666))
        .tempfile_in(&folder);
    let mut part = match part {
        Ok(part) => part,
        Err(e) => return Ok(unsaved(452, e)),
    };
    reply(out, "150 Ready for the photo")?;
    let file = Arc::new(File {
        name: name.to_string(),
        bytes: AtomicU64::new(0),
    });
    let _ = shared.tell.send(News::Coming(file.clone()));
    let came = accept(&listener, peer, &shared.stop)
        .and_then(|data| receive(data, part.as_file_mut(), &file.bytes, &shared.stop));
    // A part that is not kept is removed as it drops, before the answer.
    let (upload, answer) = match came.map(|saved| saved.and_then(|()| keep(part, &folder, name))) {
        Ok(Ok(upload)) => (Some(upload), "226 Received".to_string()),
        Ok(Err(e)) => (None, unsaved(451, e)),
        Err(e) => (None, format!("426 {e}")),
    };
    let _ = shared.tell.send(News::Came(file, upload));
    Ok(answer)
}

/// Sync `part`, the whole of the camera's `name`, and give it the name in `folder` that
/// [`left_in`] finds.
fn keep(part: tempfile::NamedTempFile, folder: &Path, name: &str) -> std::io::Result<Upload> {
    part.as_file().sync_all()?;
    let came = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let at = came.unwrap_or_default().as_nanos();
    let path = folder.join(format!("{RECEIVED}{at}-{name}"));
    part.persist(&path).map_err(|e| e.error)?;
    // The name as well, where the filesystem syncs a folder at all.
    let _ = std::fs::File::open(folder).and_then(|folder| folder.sync_all());
    let name = name.to_string();
    Ok(Upload { name, path })
}

/// `path` from the directory `cwd`, its parts from the root, or `None` where it leaves the root
/// or holds a control character.
fn resolve(cwd: &[String], path: &str) -> Option<Vec<String>> {
    if path.chars().any(char::is_control) {
        return None;
    }
    let mut parts = match path.starts_with('/') {
        true => Vec::new(),
        false => cwd.to_vec(),
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            part => parts.push(part.to_string()),
        }
    }
    Some(parts)
}

/// A passive listener on the control connection's address, at the first of the [`PASSIVE`] ports
/// after its port that is free, else at any.
fn open_passive(local: SocketAddr) -> std::io::Result<(TcpListener, u16)> {
    let mut ports = (1..=PASSIVE).filter_map(|i| local.port().checked_add(i));
    let listener = match ports.find_map(|p| TcpListener::bind((local.ip(), p)).ok()) {
        Some(listener) => listener,
        None => TcpListener::bind((local.ip(), 0))?,
    };
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

/// The data connection `peer` opens to `listener`, waited for [`DATA_IDLE`] at most. Another
/// host's is closed, so nobody else can send in the camera's place.
fn accept(listener: &TcpListener, peer: IpAddr, stop: &AtomicBool) -> std::io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    while start.elapsed() < DATA_IDLE && !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((data, from)) if from.ip() == peer => {
                data.set_nonblocking(false)?;
                data.set_read_timeout(Some(TICK))?;
                return Ok(data);
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(
        "the camera never opened the data connection",
    ))
}

/// Write what comes over `data` to `part`, counted in `bytes`, until the camera closes it, refused
/// where it stalls for [`DATA_IDLE`], grows past [`MAX_FILE`] or the receiver stops. Within is how
/// the disk took it.
fn receive(
    mut data: TcpStream,
    part: &mut std::fs::File,
    bytes: &AtomicU64,
    stop: &AtomicBool,
) -> std::io::Result<std::io::Result<()>> {
    let (mut size, mut chunk, mut heard) = (0, vec![0; 1 << 16], Instant::now());
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("violetear stopped taking photos"));
        }
        match data.read(&mut chunk) {
            Ok(0) => return Ok(Ok(())),
            Ok(n) if size + n > MAX_FILE => {
                return Err(std::io::Error::other("larger than any photo"));
            }
            Ok(n) => {
                if let Err(e) = part.write_all(&chunk[..n]) {
                    return Ok(Err(e));
                }
                size += n;
                bytes.store(size as u64, Ordering::Relaxed);
                heard = Instant::now();
            }
            Err(e) if timed_out(&e) && heard.elapsed() < DATA_IDLE => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn reply(out: &mut TcpStream, answer: &str) -> std::io::Result<()> {
    out.write_all(format!("{answer}\r\n").as_bytes())
}

/// Upload `files` to the receiver at `addr` as a camera's Auto FTP Transfer does, for the tests
/// and the drills: log in, make and enter a folder, then send each file over a passive data
/// connection, pausing `pause` halfway through each, as a large file over Wi-Fi takes a while.
/// Answers the reply that ended the login where it failed, else the one that ended each upload.
#[cfg(any(test, feature = "fake"))]
pub fn upload(
    addr: SocketAddr,
    password: &str,
    files: &[(&str, &[u8])],
    pause: Duration,
) -> std::io::Result<Vec<String>> {
    let control = TcpStream::connect(addr)?;
    let mut out = control.try_clone()?;
    let mut answers = BufReader::new(control);
    let mut ask = |line: &str| -> std::io::Result<String> {
        if !line.is_empty() {
            out.write_all(format!("{line}\r\n").as_bytes())?;
        }
        let mut answer = String::new();
        answers.read_line(&mut answer)?;
        Ok(answer.trim_end().to_string())
    };
    ask("")?;
    ask(&format!("USER {USER}"))?;
    let logged_in = ask(&format!("PASS {password}"))?;
    if !logged_in.starts_with("230") {
        return Ok(vec![logged_in]);
    }
    for line in ["TYPE I", "MKD A", "CWD A"] {
        ask(line)?;
    }
    let mut ended = Vec::new();
    for (name, bytes) in files {
        let entered = ask("PASV")?;
        let numbers: Vec<u16> = (entered.split(['(', ')']).nth(1).unwrap_or_default())
            .split(',')
            .filter_map(|n| n.parse().ok())
            .collect();
        let port = numbers[4] << 8 | numbers[5];
        let mut data = TcpStream::connect((addr.ip(), port))?;
        let ready = ask(&format!("STOR {name}"))?;
        if !ready.starts_with("150") {
            ended.push(ready);
            continue;
        }
        let (first, second) = bytes.split_at(bytes.len() / 2);
        data.write_all(first)?;
        std::thread::sleep(pause);
        data.write_all(second)?;
        drop(data);
        ended.push(ask("")?);
    }
    ask("QUIT")?;
    Ok(ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: &[u8] = include_bytes!("../../core/tests/fixtures/IMG_0104.JPG");
    const RAW: &[u8] = &[0x49; 3000];

    fn photo(name: &str) -> bool {
        name.ends_with(".JPG") || name.ends_with(".ARW")
    }

    /// Poll `receiver` until it hears a shot, for five seconds at most, with every note heard.
    fn next_shot(receiver: &mut Receiver) -> (Vec<Upload>, Vec<String>) {
        let (start, mut notes) = (Instant::now(), Vec::new());
        while start.elapsed() < Duration::from_secs(5) {
            for heard in receiver.poll(Duration::from_millis(20)) {
                match heard {
                    Heard::Shot(shot) => return (shot, notes),
                    Heard::Note(note) => notes.push(note),
                    Heard::Transfer(_) => {}
                }
            }
        }
        panic!("no shot came");
    }

    #[test]
    fn a_camera_uploads_a_pair_as_one_shot_and_nothing_else() {
        let folder = tempfile::tempdir().unwrap();
        let mut receiver = Receiver::start(0, "k3m9xq2p7w", photo, folder.path()).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
        let refused = upload(addr, "guessed", &[], Duration::ZERO).unwrap();
        assert!(refused[0].starts_with("530"), "{refused:?}");
        let files: [(&str, &[u8]); 4] = [
            ("DSC00001.JPG", PHOTO),
            ("DSC00001.ARW", RAW),
            ("../../DSC00002.JPG", PHOTO),
            ("C0001.MP4", b"movie"),
        ];
        // The RAW takes longer than a file waits for its partner, as over Wi-Fi, while the
        // receiver is polled.
        let pause = Duration::from_millis(1500);
        let uploading = std::thread::spawn(move || upload(addr, "k3m9xq2p7w", &files, pause));
        let (shot, mut notes) = next_shot(&mut receiver);
        let ended = uploading.join().unwrap().unwrap();
        notes.extend(
            receiver
                .poll(Duration::ZERO)
                .into_iter()
                .filter_map(|heard| match heard {
                    Heard::Note(note) => Some(note),
                    _ => None,
                }),
        );
        let codes: Vec<&str> = ended.iter().map(|e| &e[..3]).collect();
        assert_eq!(codes, ["226", "226", "553", "553"], "{ended:?}");
        let names: Vec<&str> = shot.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["DSC00001.JPG", "DSC00001.ARW"]);
        let bytes = |upload: &Upload| std::fs::read(&upload.path).unwrap();
        assert!(bytes(&shot[0]) == PHOTO && bytes(&shot[1]) == RAW);
        assert_eq!(notes.len(), 2, "the wrong login and the movie: {notes:?}");
    }

    /// An a7C II sends two photos at once over two connections, which it never closes.
    #[test]
    fn a_transfer_over_two_connections_is_told_of_as_it_comes() {
        let folder = tempfile::tempdir().unwrap();
        let mut receiver = Receiver::start(0, "k3m9xq2p7w", photo, folder.path()).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
        upload(addr, "guessed", &[], Duration::ZERO).unwrap();
        let refused = receiver.poll(Duration::ZERO);
        assert!(refused.iter().all(|heard| matches!(heard, Heard::Note(_))));

        let send = move |files: &'static [(&str, &[u8])]| {
            let pause = Duration::from_millis(1200);
            std::thread::spawn(move || upload(addr, "k3m9xq2p7w", files, pause).unwrap())
        };
        let told = |receiver: &mut Receiver| {
            let (start, mut told) = (Instant::now(), Vec::<Transfer>::new());
            while !told.last().is_some_and(|now| now.over) {
                assert!(start.elapsed() < Duration::from_secs(9), "{told:?}");
                for heard in receiver.poll(Duration::from_millis(20)) {
                    if let Heard::Transfer(now) = heard {
                        told.push(now);
                    }
                }
            }
            (told, start.elapsed())
        };
        // One connection stands from before the files until after them.
        let mut standing = TcpStream::connect(addr).unwrap();
        (standing.write_all(b"USER violetear\r\nPASS k3m9xq2p7w\r\n")).unwrap();
        while receiver.logins == 0 {
            let heard = receiver.poll(Duration::from_millis(20));
            let connected = |heard: &Heard| matches!(heard, Heard::Transfer(now) if *now == Transfer::default());
            assert!(heard.iter().all(connected));
        }
        let sending = [
            send(&[("DSC00001.JPG", PHOTO), ("DSC00003.JPG", b"a third photo")]),
            send(&[("DSC00002.JPG", RAW), ("DSC00002.ARW", RAW)]),
        ];
        let (transfer, took) = told(&mut receiver);
        for sent in sending {
            assert!(sent.join().unwrap().iter().all(|e| e.starts_with("226")));
        }
        for (name, size) in [
            ("DSC00001.JPG", PHOTO.len() as u64),
            ("DSC00002.JPG", 3000),
            ("DSC00002.ARW", 3000),
            ("DSC00003.JPG", 13),
        ] {
            let files = transfer.iter().flat_map(|now| &now.files);
            let bytes: Vec<u64> = (files.filter(|f| f.name == name))
                .map(|f| f.bytes)
                .collect();
            let part = |bytes: &u64| [0, size / 2, size].contains(bytes);
            assert!(bytes.is_sorted() && bytes.iter().all(part), "{bytes:?}");
            assert!(bytes.contains(&(size / 2)), "{name} was never on its way");
        }
        let coming = |now: &Transfer| now.files.iter().filter(|f| f.coming).count();
        assert_eq!(transfer.iter().map(coming).max(), Some(2));
        assert!(transfer.iter().all(|now| now.files.len() <= 2));
        assert_eq!(transfer.last().unwrap().photos, 3, "the pair is one shot");
        assert!(took >= OVER, "over though the camera may go on");
        // Beside the first and the end.
        assert!(transfer.len() as u128 <= took.as_millis() / TOLD.as_millis() + 2);

        // The next one counts afresh and ends at once where the last connection closes.
        drop(standing);
        assert_eq!(send(&[("DSC00004.JPG", PHOTO)]).join().unwrap().len(), 1);
        let (next, took) = told(&mut receiver);
        assert!(next.last().unwrap().photos == 1 && took < OVER, "{took:?}");
    }

    #[test]
    fn an_upload_that_breaks_off_or_cannot_be_saved_leaves_nothing_and_is_not_received() {
        let folder = tempfile::tempdir().unwrap();
        let mut receiver = Receiver::start(0, "k3m9xq2p7w", photo, folder.path()).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
        // Silent halfway for longer than a data connection may be, as a camera out of reach is.
        let send = move |pause| {
            let files: [(&str, &[u8]); 1] = [("DSC00001.JPG", PHOTO)];
            upload(addr, "k3m9xq2p7w", &files, pause)
        };
        let sending = std::thread::spawn(move || send(DATA_IDLE + TICK * 3));
        let start = Instant::now();
        let entries = || std::fs::read_dir(folder.path()).unwrap().count();
        while entries() == 0 {
            assert!(
                start.elapsed() < DATA_IDLE,
                "nothing is written as it comes"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Its second half meets a closed connection or its answer the refusal.
        let broken = sending.join().unwrap();
        assert!(broken.is_err() || broken.is_ok_and(|ended| ended[0].starts_with("426")));
        assert_eq!(entries(), 0);

        std::fs::remove_dir(folder.path()).unwrap();
        let refused = send(Duration::ZERO).unwrap();
        assert!(refused[0].starts_with("452"), "{refused:?}");
        let mut heard = receiver.poll(Duration::ZERO);
        heard.retain(|heard| !matches!(heard, Heard::Transfer(_)));
        let [Heard::Note(note)] = &heard[..] else {
            panic!("the user is not told, or a shot came");
        };
        assert!(note.contains("DSC00001.JPG"), "{note}");
        assert!(receiver.rest().is_empty());
    }

    #[test]
    fn the_addresses_told_are_the_physical_networks_the_default_routes_first() {
        let [wired, wifi, vpn] = [[192, 168, 1, 20], [10, 0, 0, 5], [10, 200, 0, 2]];
        let [wired, wifi, vpn] = [wired, wifi, vpn].map(Ipv4Addr::from);
        assert_eq!(in_order(vec![wired], Some(wired)), [wired]);
        assert_eq!(in_order(vec![wired], Some(vpn)), [wired]);
        // Two routes of one network name one address.
        let both = vec![wired, wired, wifi];
        assert_eq!(in_order(both.clone(), Some(wifi)), [wifi, wired]);
        assert_eq!(in_order(both.clone(), Some(vpn)), [wired, wifi]);
        assert_eq!(in_order(both, None), [wired, wifi]);
        assert_eq!(in_order(vec![], Some(vpn)), [vpn]);
        assert!(in_order(vec![], None).is_empty());
    }

    #[test]
    fn an_upload_on_a_drive_that_comes_back_is_handed_over_again() {
        let drive = tempfile::tempdir().unwrap();
        let (folder, away) = (drive.path().join("shots"), drive.path().join("away"));
        std::fs::create_dir(&folder).unwrap();
        let mut receiver = Receiver::start(0, "k3m9xq2p7w", photo, &folder).unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
        upload(
            addr,
            "k3m9xq2p7w",
            &[("DSC00001.JPG", PHOTO)],
            Duration::ZERO,
        )
        .unwrap();
        // It could not land, and whoever holds it tries again.
        let (shot, _) = next_shot(&mut receiver);
        receiver.move_to(&folder);
        assert!(receiver.rest().is_empty(), "a shot was handed over twice");
        // Whoever holds it lets go of it while the drive is away.
        std::fs::rename(&folder, &away).unwrap();
        receiver.move_to(&folder);
        assert!(receiver.rest().is_empty());
        std::fs::rename(&away, &folder).unwrap();
        receiver.move_to(&folder);
        assert_eq!(receiver.rest(), [shot]);
    }

    #[test]
    fn a_path_leaving_the_root_is_refused() {
        let cwd = ["A".to_string()];
        assert_eq!(
            resolve(&cwd, "DCIM/./100MSDCF"),
            Some(vec!["A".into(), "DCIM".into(), "100MSDCF".into()])
        );
        assert_eq!(resolve(&cwd, "/B/../C"), Some(vec!["C".into()]));
        assert_eq!(resolve(&cwd, ".."), Some(vec![]));
        assert_eq!(resolve(&cwd, "../.."), None);
        assert_eq!(resolve(&cwd, "x\0y"), None);
    }
}
