//! The FTP server a camera's Auto FTP Transfer uploads each shot to (user decision 2026-12-17), on
//! threads of `std::net`, listening only while a window has it on.
//!
//! It speaks plain FTP in passive mode, as much of RFC 959 and RFC 2428 as a camera needs to log in
//! with the user and the password made for the session, make and enter folders, which exist for
//! it alone, and store photos. A name that leaves the root or names no photo is refused before
//! its data comes, and each upload is handed over whole, a RAW+JPEG pair as one shot, while the
//! window names and lands it. Every command but the password is logged at debug level, so a run
//! with `RUST_LOG=colibri_camera=debug` shows what a camera asks.

use crate::{File, Pairs, Shot, stem};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// The port a window listens on, the usual one of an FTP server run without root.
pub const PORT: u16 = 2121;
/// How many ports after the control port passive mode takes, 2122 to 2129 after 2121, before it
/// takes any the system gives.
pub const PASSIVE: u16 = 8;
/// The user a camera logs in as.
pub const USER: &str = "colibri";
/// How often a connection looks whether the receiver stopped while it waits.
const TICK: Duration = Duration::from_millis(500);
/// How long a connection may say nothing before it is closed, and a data connection.
const IDLE: Duration = Duration::from_secs(300);
const DATA_IDLE: Duration = Duration::from_secs(30);
/// The most connections at once, and the longest command line.
const CONNECTIONS: usize = 8;
const LINE: usize = 4096;
/// The largest upload taken, past any photo a camera makes.
const MAX_FILE: usize = 1 << 30;

/// A receiver listening, which stops as it is dropped.
pub struct Receiver {
    /// The port it listens on.
    pub port: u16,
    stop: Arc<AtomicBool>,
    news: mpsc::Receiver<News>,
    held: Pairs,
    /// The stems of the files on their way, once for each.
    coming: Vec<String>,
}

/// What a receiver heard.
pub enum Heard {
    Shot(Shot),
    /// What the user should know: a login or an upload refused, with why.
    Note(String),
}

/// What a connection tells its receiver.
enum News {
    Coming(String),
    /// A file of this stem came, or failed to come.
    Came(String, Option<File>),
    Note(String),
}

/// What a connection needs to know of its receiver.
struct Shared {
    password: String,
    photo: fn(&str) -> bool,
    stop: Arc<AtomicBool>,
    tell: mpsc::Sender<News>,
    open: AtomicUsize,
}

impl Receiver {
    /// Listen on `port` of every IPv4 address, any free one for 0, for uploads by [`USER`] with
    /// `password` of the files whose name `photo` takes.
    pub fn start(port: u16, password: &str, photo: fn(&str) -> bool) -> std::io::Result<Receiver> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, news) = mpsc::channel();
        let shared = Arc::new(Shared {
            password: password.to_string(),
            photo,
            stop: stop.clone(),
            tell,
            open: AtomicUsize::new(0),
        });
        std::thread::Builder::new()
            .name("ftp".into())
            .spawn(move || listen(&listener, &shared))?;
        Ok(Receiver {
            port,
            stop,
            news,
            held: Pairs::default(),
            coming: Vec::new(),
        })
    }

    /// Wait up to `wait` for news, and answer what came meanwhile and the shots complete by now:
    /// the files sharing a stem, or one that waited a second for a partner with none on its way.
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
                News::Coming(stem) => self.coming.push(stem),
                News::Came(stem, file) => {
                    if let Some(at) = self.coming.iter().position(|s| *s == stem) {
                        self.coming.remove(at);
                    }
                    if let Some(file) = file {
                        self.held.push(file);
                    }
                }
                News::Note(note) => heard.push(Heard::Note(note)),
            }
            next = self.news.try_recv().ok();
        }
        let shots = self.held.complete(Instant::now(), &self.coming);
        heard.extend(shots.into_iter().map(Heard::Shot));
        heard
    }

    /// Every file that came and was not handed over yet, as shots, whether its partner came or
    /// not, for a receiver that stops.
    pub fn rest(&mut self) -> Vec<Shot> {
        self.held.rest()
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A password for a session: ten letters and digits from the system's randomness, leaving out
/// those alike on a camera's keyboard, as `l` and `1`.
pub fn password() -> std::io::Result<String> {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut bytes = [0; 10];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok((bytes.iter())
        .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
        .collect())
}

/// This machine's address on the network its default route leaves by, which a camera on that
/// network reaches it at, found without sending anything.
// ponytail: the default route's address alone, which on a machine in several networks, as one
// with a VPN up, may not be the camera's; listing every interface's (getifaddrs) would cover it.
pub fn address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // TEST-NET-1, which only picks the route.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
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
    reply(&mut out, "220 colibri takes photos")?;
    let (mut user, mut logged_in) = (None, false);
    // The directory it is in, from the root, and the passive listener for its next transfer.
    let mut cwd: Vec<String> = Vec::new();
    let mut passive: Option<TcpListener> = None;
    let (mut line, mut heard) = (String::new(), Instant::now());
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return reply(&mut out, "421 colibri stopped taking photos");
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
                (user, logged_in) = (Some(arg.to_string()), false);
                "331 Password, please".to_string()
            }
            "PASS" if user.as_deref() == Some(USER) && arg == shared.password => {
                logged_in = true;
                "230 Logged in".to_string()
            }
            "PASS" => {
                // Slows a guess down.
                std::thread::sleep(Duration::from_secs(1));
                let note = format!(
                    "A camera at {peer} logged in with a user or password colibri did not make"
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
            "AUTH" => "502 colibri speaks plain FTP only".to_string(),
            _ if !logged_in => "530 Log in first".to_string(),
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

/// Take the upload of `path` from the directory `cwd` over the data connection `passive` listens
/// for, from `peer` alone, and answer the reply that closes it.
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
        return Ok("553 colibri takes photos only".to_string());
    }
    let Some(listener) = passive else {
        return Ok("425 Use PASV first".to_string());
    };
    reply(out, "150 Ready for the photo")?;
    let stem = stem(name);
    let _ = shared.tell.send(News::Coming(stem.clone()));
    let came = accept(&listener, peer, &shared.stop).and_then(|data| read_all(data, &shared.stop));
    let (file, answer) = match came {
        Ok(bytes) => {
            let name = name.to_string();
            (Some(File { name, bytes }), "226 Received".to_string())
        }
        Err(e) => (None, format!("426 {e}")),
    };
    let _ = shared.tell.send(News::Came(stem, file));
    Ok(answer)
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

/// What comes over `data` until the camera closes it, refused where it stalls for [`DATA_IDLE`],
/// grows past [`MAX_FILE`] or the receiver stops.
fn read_all(mut data: TcpStream, stop: &AtomicBool) -> std::io::Result<Vec<u8>> {
    let (mut bytes, mut chunk, mut heard) = (Vec::new(), vec![0; 1 << 16], Instant::now());
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("colibri stopped taking photos"));
        }
        match data.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(n) if bytes.len() + n > MAX_FILE => {
                return Err(std::io::Error::other("larger than any photo"));
            }
            Ok(n) => {
                bytes.extend_from_slice(&chunk[..n]);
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
    fn next_shot(receiver: &mut Receiver) -> (Shot, Vec<String>) {
        let (start, mut notes) = (Instant::now(), Vec::new());
        while start.elapsed() < Duration::from_secs(5) {
            for heard in receiver.poll(Duration::from_millis(20)) {
                match heard {
                    Heard::Shot(shot) => return (shot, notes),
                    Heard::Note(note) => notes.push(note),
                }
            }
        }
        panic!("no shot came");
    }

    #[test]
    fn a_camera_uploads_a_pair_as_one_shot_and_nothing_else() {
        let mut receiver = Receiver::start(0, "k3m9xq2p7w", photo).unwrap();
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
                    Heard::Shot(_) => None,
                }),
        );
        let codes: Vec<&str> = ended.iter().map(|e| &e[..3]).collect();
        assert_eq!(codes, ["226", "226", "553", "553"], "{ended:?}");
        let names: Vec<&str> = shot.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["DSC00001.JPG", "DSC00001.ARW"]);
        assert!(shot[0].bytes == PHOTO && shot[1].bytes == RAW);
        assert_eq!(notes.len(), 2, "the wrong login and the movie: {notes:?}");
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
