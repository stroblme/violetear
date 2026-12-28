//! The way in to a camera's PTP/IP where there is no `ssh` program, as on Android, through the
//! russh crate. It logs in as `ssh.rs` has the system's ssh do, which the desktop keeps to, so
//! only the feature `login` builds this.
//!
//! A port on 127.0.0.1 is open to every app on a phone, so none listens here. Each connection
//! PTP/IP makes is one end of a socket pair, and a task carries the other end over a channel of
//! the SSH session. russh is async, so a runtime of one thread runs the session, which ends with
//! the link, and nothing outside this file knows of it.

use crate::ptpip::{PORT, TIMEOUT};
use crate::{Error, PtpIp, ssh};
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse as Answer};
use russh::keys::{Algorithm, EcdsaCurve, PublicKeyOrCertificate};
use russh::{MethodKind, cipher, kex};
use std::borrow::Cow;
use std::net::{SocketAddr, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;

/// How long the connection with its key exchange may take, and how often a silent camera is asked
/// whether it is still there, `ConnectTimeout` and `ServerAliveInterval` in `ssh.rs`.
const ANSWER: Duration = Duration::from_secs(10);
/// How often in a row it may leave that unanswered, as ssh's `ServerAliveCountMax` has it.
const MISSES: usize = 3;

/// What the a7C II (firmware 2.00) offers, one algorithm each for the key exchange, its key, and
/// the cipher and the MAC of either way. An ordinary server offers many of each.
const CAMERAS: [&str; 6] = [
    "ecdh-sha2-nistp256",
    "ecdsa-sha2-nistp256",
    "aes128-ctr",
    "aes128-ctr",
    "hmac-sha2-256",
    "hmac-sha2-256",
];
/// How much is read of what a host says first, twice what an SSH packet may hold.
const OFFER: u64 = 70_000;

/// Why there is no session with the camera, read as the end of "Cannot <what>: <why>".
#[derive(Debug, thiserror::Error)]
enum Ended {
    /// It offers this key and not the one trusted.
    #[error("the camera’s key is not the one trusted, its fingerprint is {}", ssh::fingerprint(.0).unwrap_or_default())]
    Key(String),
    #[error("the camera refused the user or the password its Access Authen. Info shows")]
    Refused,
    /// It hung up on the login, as sshd does after its last try.
    #[error("the camera closed the connection at the login, so check the user and the password")]
    HungUp,
    #[error("the camera does not answer")]
    Silent,
    #[error(transparent)]
    Ssh(#[from] russh::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<Ended> for Error {
    fn from(ended: Ended) -> Error {
        Error::Link(ended.to_string())
    }
}

/// Where the SSH server of the camera at `text` listens, a host alone, whose port is then 22, or
/// `host:port`. One with more colons, as a MAC address has, is never looked up as a name.
pub fn address(text: &str) -> crate::Result<SocketAddr> {
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()),
        None => (text, Some(22)),
    };
    (port.filter(|_| !host.contains(':')))
        .and_then(|port: u16| (host, port).to_socket_addrs().ok()?.next())
        .ok_or_else(|| Error::Link("the camera’s address does not read".into()))
}

/// The key the SSH server at `addr` offers, "<type> <base64>" as [`ssh::scan`] answers it, which
/// logs nothing in.
pub fn scan(addr: SocketAddr) -> crate::Result<String> {
    // No key is trusted, so the one offered ends the connection before anything is sent.
    match runtime()?.block_on(reach(addr, "")) {
        Err(Ended::Key(key)) => Ok(key),
        Err(e) => Err(Error::Link(format!(
            "no SSH server answered at {}: {e}",
            addr.ip()
        ))),
        Ok(_) => Err(Error::Garbled("a key")),
    }
}

/// Whether the SSH server at `addr` offers `key` as [`scan`] answers it, found out within `time`,
/// which logs nothing in, for a search of the camera a key was trusted for.
pub fn answers(addr: SocketAddr, key: &str, time: Duration) -> bool {
    runtime().is_ok_and(|runtime| runtime.block_on(within(time, reach(addr, key))).is_ok())
}

/// Whether the SSH server at `addr` offers exactly the algorithms a camera does, found out within
/// `time`, by which a search tells a camera from other hosts. The host hears the line every SSH
/// connection starts with and nothing more.
pub fn is_camera(addr: SocketAddr, time: Duration) -> bool {
    runtime().is_ok_and(|runtime| {
        let offer = runtime.block_on(within(time, offer(addr)));
        offer.is_ok_and(|offer| is_a_cameras(&offer))
    })
}

/// Log in to the camera's SSH server at `addr` as `user` with `password`, trusting only `key` as
/// [`scan`] answers it, and connect to its PTP/IP as `name`. The session ends as the link is
/// dropped.
pub fn connect(
    addr: SocketAddr,
    user: &str,
    key: &str,
    password: &str,
    name: &str,
) -> crate::Result<PtpIp> {
    let runtime = runtime()?;
    let session = runtime.block_on(async {
        let mut session = reach(addr, key).await?;
        match within(ANSWER * MISSES as u32, log_in(&mut session, user, password)).await {
            Ok(()) => Ok(session),
            Err(Ended::Ssh(_)) => Err(Ended::HungUp),
            Err(e) => Err(e),
        }
    })?;
    let open = || Ok(runtime.block_on(within(TIMEOUT, channel(&session)))?);
    Ok(PtpIp::over(open, name)?.holding((session, runtime)))
}

/// A runtime whose one thread ends as it is dropped.
fn runtime() -> Result<Runtime, Ended> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?)
}

/// What `work` answers, given `time` for it.
async fn within<T>(
    time: Duration,
    work: impl Future<Output = Result<T, Ended>>,
) -> Result<T, Ended> {
    (tokio::time::timeout(time, work).await).unwrap_or(Err(Ended::Silent))
}

/// An SSH session with the server at `addr`, nobody logged in yet, whose key was `trusted`.
async fn reach(addr: SocketAddr, trusted: &str) -> Result<Handle<Trusted>, Ended> {
    let mut config = client::Config::default();
    // The a7C II's first, as `ssh.rs` takes them, and none is RSA, which needs a crate of its own.
    config.preferred.key = Cow::Borrowed(&[
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
        Algorithm::Ed25519,
    ]);
    // After russh's own curve25519 the a7C II's only one, which russh leaves out unless asked.
    config.preferred.kex.to_mut().push(kex::ECDH_SHA2_NISTP256);
    // As the FX30 and the a7C II took it.
    config.preferred.cipher = Cow::Borrowed(&[cipher::AES_128_CTR]);
    config.keepalive_interval = Some(ANSWER);
    config.keepalive_max = MISSES;
    config.nodelay = true;
    let trusted = Trusted(trusted.to_string());
    let connecting = client::connect(Arc::new(config), addr, trusted);
    within(ANSWER, connecting).await
}

/// The first packet of the SSH server at `addr` behind its length, or what came of it, which names
/// the algorithms the server offers.
async fn offer(addr: SocketAddr) -> Result<Vec<u8>, Ended> {
    let mut stream = TcpStream::connect(addr).await?;
    stream.write_all(b"SSH-2.0-violetear\r\n").await?;
    let mut stream = BufReader::new(stream).take(OFFER);
    // A server may say other lines before the one of its version.
    let mut line = Vec::new();
    while !line.starts_with(b"SSH-") {
        line.clear();
        if stream.read_until(b'\n', &mut line).await? == 0 {
            return Err(Ended::Silent);
        }
    }
    let len = stream.read_u32().await?;
    let mut packet = Vec::new();
    stream.take(len.into()).read_to_end(&mut packet).await?;
    Ok(packet)
}

/// Whether `packet` ([`offer`]) names a camera's algorithms and no others. Any host may have sent
/// it, so nothing in it is taken for granted.
fn is_a_cameras(packet: &[u8]) -> bool {
    // The names follow the padding's length, the packet's kind, which is 20, and 16 random bytes.
    let Some((20, mut rest)) = packet.get(1).copied().zip(packet.get(18..)) else {
        return false;
    };
    let mut names = || {
        let (len, after) = rest.split_first_chunk()?;
        let (names, after) = after.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        rest = after;
        Some(names)
    };
    // Markers that a server knows an extension stand among the key exchanges.
    let marker = |name: &&[u8]| name.starts_with(b"kex-strict-") || name.starts_with(b"ext-info-");
    CAMERAS.iter().all(|only| {
        names().is_some_and(|names| {
            (names
                .split(|&byte| byte == b',')
                .filter(|name| !marker(name)))
            .eq([only.as_bytes()])
        })
    })
}

/// The one key trusted, checked before a user is named.
struct Trusted(String);

impl client::Handler for Trusted {
    type Error = Ended;

    async fn check_server_key(&mut self, offered: &PublicKeyOrCertificate) -> Result<bool, Ended> {
        // A certificate is never asked for.
        let PublicKeyOrCertificate::PublicKey { key, .. } = offered else {
            return Ok(false);
        };
        let key = key.to_openssh().map_err(russh::Error::from)?;
        if key == self.0 {
            Ok(true)
        } else {
            Err(Ended::Key(key))
        }
    }
}

/// Log in by keyboard-interactive login, or by password where the camera takes only that. The
/// password goes out once, so a wrong one is not tried again.
async fn log_in(session: &mut Handle<Trusted>, user: &str, password: &str) -> Result<(), Ended> {
    let mut answer = (session.authenticate_keyboard_interactive_start(user, None)).await?;
    let mut sent = false;
    loop {
        let answers = match answer {
            Answer::Success => return Ok(()),
            // sshd asks for nothing once more after the password.
            Answer::InfoRequest { prompts, .. } if prompts.is_empty() => Vec::new(),
            Answer::InfoRequest { prompts, .. } if !sent => {
                sent = true;
                vec![password.to_string(); prompts.len()]
            }
            Answer::Failure {
                remaining_methods, ..
            } if !sent && remaining_methods.contains(&MethodKind::Password) => {
                return match session.authenticate_password(user, password).await? {
                    AuthResult::Success => Ok(()),
                    AuthResult::Failure { .. } => Err(Ended::Refused),
                };
            }
            _ => return Err(Ended::Refused),
        };
        answer = (session.authenticate_keyboard_interactive_respond(answers)).await?;
    }
}

/// A connection to the camera's PTP/IP over a channel of `session`, which times out as one over
/// TCP does.
async fn channel(session: &Handle<Trusted>) -> Result<UnixStream, Ended> {
    let channel = session
        .channel_open_direct_tcpip("localhost", PORT.into(), "127.0.0.1", 0)
        .await?;
    let (ours, carried) = UnixStream::pair()?;
    ours.set_read_timeout(Some(TIMEOUT))?;
    ours.set_write_timeout(Some(TIMEOUT))?;
    carried.set_nonblocking(true)?;
    let mut carried = tokio::net::UnixStream::from_std(carried)?;
    tokio::spawn(async move {
        let mut channel = channel.into_stream();
        if let Err(e) = tokio::io::copy_bidirectional(&mut channel, &mut carried).await {
            tracing::debug!("a channel to the camera's PTP/IP ended: {e}");
        }
    });
    Ok(ours)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{PASSWORD, StandIn, Takes, USER};
    use crate::{Camera, Fake};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::JoinHandle;
    use std::time::Instant;

    fn start(fake: Fake, takes: Takes) -> StandIn {
        let server = StandIn::start(fake, 0).unwrap();
        server.takes(takes);
        server
    }

    fn enter(server: &StandIn, password: &str) -> crate::Result<PtpIp> {
        connect(server.addr, USER, &server.key(), password, "violetear")
    }

    #[test]
    fn a_session_shoots_and_gets_its_photo_through_the_login() {
        // Larger than a channel's packet.
        let photo: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let server = start(Fake::new(photo.clone()), Takes::Answers);
        assert_eq!(scan(server.addr).unwrap(), server.key());
        let link = enter(&server, PASSWORD).unwrap();
        let mut camera = Camera::connect(Box::new(link)).unwrap();
        assert!(camera.shoot().unwrap());
        let start = Instant::now();
        let shot = loop {
            if let Some(shot) = camera.poll(Duration::from_millis(20)).unwrap().pop() {
                break shot;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no shot came");
        };
        assert!(shot[0].name == "DSC00001.JPG" && shot[0].bytes == photo);
        // Dropping the camera ends the SSH session with it.
        camera.close().unwrap();
        let start = Instant::now();
        while server.seen().last().unwrap() != "gone" {
            assert!(start.elapsed() < Duration::from_secs(5), "it stayed");
            std::thread::sleep(Duration::from_millis(10));
        }
        let ptpip = "localhost:15740";
        let expected = [
            "gone",
            "user tester",
            "answer hunter2",
            ptpip,
            ptpip,
            "gone",
        ];
        assert_eq!(server.seen(), expected);
    }

    /// What a server says first that offers these for the key exchange, its key, the cipher and the
    /// MAC.
    fn offering([kex, key, cipher, mac]: [&str; 4]) -> Vec<u8> {
        let mut packet = vec![20];
        packet.extend([7; 16]);
        for names in [kex, key, cipher, cipher, mac, mac, "none", "none", "", ""] {
            packet.extend((names.len() as u32).to_be_bytes());
            packet.extend(names.as_bytes());
        }
        packet.extend([0; 5]);
        let padding = 16 - (packet.len() + 5) % 8;
        let mut said = b"SSH-2.0-OpenSSH_9.9\r\n".to_vec();
        said.extend((1 + packet.len() as u32 + padding as u32).to_be_bytes());
        said.push(padding as u8);
        said.extend(packet);
        said.extend(vec![0; padding]);
        said
    }

    /// A host that says `said` to whoever connects first, and what it hears until they leave.
    fn host(said: Vec<u8>) -> (SocketAddr, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hears = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut heard = Vec::new();
            // They may leave before all of it was said.
            let _ = (stream.write_all(&said)).and_then(|()| stream.read_to_end(&mut heard));
            heard
        });
        (addr, hears)
    }

    /// As the a7C II (firmware 2.00) answered on 2026-12-24.
    const CAMERAS_OFFER: [&str; 4] = [
        "ecdh-sha2-nistp256,kex-strict-s-v00@openssh.com",
        "ecdsa-sha2-nistp256",
        "aes128-ctr",
        "hmac-sha2-256",
    ];

    #[test]
    fn a_camera_is_told_by_its_offer_and_hears_one_line() {
        let time = Duration::from_secs(5);
        let server = start(Fake::new(Vec::new()), Takes::Answers);
        assert!(is_camera(server.addr, time));
        assert!(server.seen().iter().all(|s| s == "gone"));
        let (addr, hears) = host(offering(CAMERAS_OFFER));
        assert!(is_camera(addr, time));
        assert_eq!(hears.join().unwrap(), b"SSH-2.0-violetear\r\n");
    }

    #[test]
    fn no_other_host_is_a_camera_whatever_it_says() {
        // OpenSSH 9.9's own.
        let openssh = offering([
            "sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com,mlkem768x25519-sha256,curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,ext-info-s,kex-strict-s-v00@openssh.com",
            "rsa-sha2-512,rsa-sha2-256,ecdsa-sha2-nistp256,ssh-ed25519",
            "chacha20-poly1305@openssh.com,aes128-gcm@openssh.com,aes256-gcm@openssh.com,aes128-ctr,aes192-ctr,aes256-ctr",
            "umac-64-etm@openssh.com,umac-128-etm@openssh.com,hmac-sha2-256-etm@openssh.com,hmac-sha2-512-etm@openssh.com,hmac-sha1-etm@openssh.com,umac-64@openssh.com,umac-128@openssh.com,hmac-sha2-256,hmac-sha2-512,hmac-sha1",
        ]);
        let camera = offering(CAMERAS_OFFER);
        let mut endless = b"SSH-2.0-x\r\n\xff\xff\xff\xff\x04\x14".to_vec();
        endless.extend([0xff; 100_000]);
        let cases = [
            openssh,
            camera[..60].to_vec(),
            endless,
            vec![b'x'; 100_000],
            b"SSH-2.0-x\r\n\0\0\0\0".to_vec(),
            b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(),
            Vec::new(),
        ];
        for (nth, said) in cases.into_iter().enumerate() {
            let begun = Instant::now();
            let (addr, _) = host(said);
            assert!(!is_camera(addr, Duration::from_millis(300)), "case {nth}");
            assert!(begun.elapsed() < Duration::from_secs(2), "case {nth}");
        }
    }

    #[test]
    fn an_address_takes_a_port_and_no_mac_address() {
        let read = |text| address(text).map(|addr| addr.to_string()).ok();
        assert_eq!(read("192.168.1.20").as_deref(), Some("192.168.1.20:22"));
        assert_eq!(read("127.0.0.1:2222").as_deref(), Some("127.0.0.1:2222"));
        for text in ["", "127.0.0.1:", "127.0.0.1:x", "d0:c5:d3:00:00:22"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn a_camera_that_takes_only_a_password_gets_it_once() {
        let server = start(Fake::new(Vec::new()), Takes::Password);
        drop(enter(&server, PASSWORD).unwrap());
        assert!(enter(&server, "wrong").is_err());
        let seen = server.seen();
        let sent: Vec<&String> = seen.iter().filter(|s| s.starts_with("password")).collect();
        assert_eq!(sent, ["password tester hunter2", "password tester wrong"]);
    }

    #[test]
    fn a_wrong_password_is_sent_once_and_refused() {
        let refused = "the camera refused the user or the password its Access Authen. Info shows";
        let hung_up =
            "the camera closed the connection at the login, so check the user and the password";
        let cases = [
            (Takes::Answers, refused),
            (Takes::AnswersAgain, refused),
            (Takes::AnswersOnce, hung_up),
        ];
        for (takes, said) in cases {
            let server = start(Fake::new(Vec::new()), takes);
            assert_eq!(enter(&server, "wrong").err().unwrap().to_string(), said);
            assert_eq!(server.seen()[..2], ["user tester", "answer wrong"]);
            assert!(server.seen()[2..].iter().all(|s| s == "gone"));
        }
    }

    #[test]
    fn a_key_that_changed_ends_the_attempt_before_a_user_is_named() {
        let server = start(Fake::new(Vec::new()), Takes::Answers);
        let other = start(Fake::new(Vec::new()), Takes::Answers);
        let refused = connect(server.addr, USER, &other.key(), PASSWORD, "violetear");
        let refused = refused.err().unwrap().to_string();
        let offered = ssh::fingerprint(&server.key()).unwrap();
        assert!(
            refused.contains("not the one trusted") && refused.contains(&offered),
            "{refused}"
        );
        assert!(server.seen().iter().all(|s| s == "gone"));
    }

    #[test]
    fn a_server_that_goes_away_ends_the_session_with_an_error() {
        let server = start(Fake::new(Vec::new()), Takes::Answers);
        let link = enter(&server, PASSWORD).unwrap();
        let mut camera = Camera::connect(Box::new(link)).unwrap();
        camera.poll(Duration::ZERO).unwrap();
        server.hang_up();
        let start = Instant::now();
        let gone = camera.poll(Duration::ZERO).unwrap_err().to_string();
        assert_eq!(gone, "the camera closed the connection");
        drop(camera);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
