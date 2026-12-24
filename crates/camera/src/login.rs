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
use russh::{MethodKind, cipher};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long the connection with its key exchange may take, and how often a silent camera is asked
/// whether it is still there, `ConnectTimeout` and `ServerAliveInterval` in `ssh.rs`.
const ANSWER: Duration = Duration::from_secs(10);
/// How often in a row it may leave that unanswered, as ssh's `ServerAliveCountMax` has it.
const MISSES: usize = 3;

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
    // As the FX30 and the a7C II took it.
    config.preferred.cipher = Cow::Borrowed(&[cipher::AES_128_CTR]);
    config.keepalive_interval = Some(ANSWER);
    config.keepalive_max = MISSES;
    config.nodelay = true;
    let trusted = Trusted(trusted.to_string());
    let connecting = client::connect(Arc::new(config), addr, trusted);
    within(ANSWER, connecting).await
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
    use crate::{Camera, Fake};
    use russh::Channel;
    use russh::keys::PrivateKey;
    use russh::server::{self, Auth};
    use std::net::Ipv4Addr;
    use std::sync::Mutex;
    use std::time::Instant;

    const USER: &str = "tester";
    const PASSWORD: &str = "hunter2";

    /// How a server takes a login, always naming the password method beside.
    #[derive(Clone, Copy, PartialEq)]
    enum Takes {
        /// Keyboard-interactive login, refusing a wrong password.
        Answers,
        /// The same, asking again after a wrong password.
        AnswersAgain,
        /// The same, hanging up on a wrong password.
        AnswersOnce,
        /// The password method alone.
        Password,
    }

    /// A camera's SSH server on localhost, in front of the fake camera's PTP/IP.
    struct Server {
        runtime: Runtime,
        addr: SocketAddr,
        /// Its key as a known_hosts line has it.
        key: String,
        seen: Seen,
    }

    /// What the server saw of whoever connected, in turn.
    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Vec<String>>>);

    impl Seen {
        fn note(&self, what: impl Into<String>) {
            self.0.lock().unwrap().push(what.into());
        }

        fn all(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Server {
        fn start(fake: Fake, takes: Takes) -> Server {
            let runtime = super::runtime().unwrap();
            let algorithm = Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            };
            let key = PrivateKey::random(&mut russh::keys::key::safe_rng(), algorithm).unwrap();
            let public = key.public_key().to_openssh().unwrap();
            let mut config = server::Config::default();
            config.auth_rejection_time = Duration::ZERO;
            config.keys = vec![key];
            let config = Arc::new(config);
            let ptpip = crate::serve_ptpip(fake).unwrap();
            let listening = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
            let listener = runtime.block_on(listening).unwrap();
            let addr = listener.local_addr().unwrap();
            let seen = Seen::default();
            let noting = seen.clone();
            runtime.spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let guest = Guest {
                        ptpip,
                        takes,
                        right: false,
                        seen: noting.clone(),
                    };
                    tokio::spawn(server::run_stream(config.clone(), stream, guest));
                }
            });
            Server {
                runtime,
                addr,
                key: public,
                seen,
            }
        }

        fn connect(&self, password: &str) -> crate::Result<PtpIp> {
            connect(self.addr, USER, &self.key, password, "colibri")
        }
    }

    /// Whoever connected to the server.
    struct Guest {
        ptpip: SocketAddr,
        takes: Takes,
        /// Whether it gave the right password.
        right: bool,
        seen: Seen,
    }

    impl Drop for Guest {
        fn drop(&mut self) {
            self.seen.note("gone");
        }
    }

    impl server::Handler for Guest {
        type Error = russh::Error;

        async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
            self.seen.note(format!("password {user} {password}"));
            Ok(if password == PASSWORD {
                Auth::Accept
            } else {
                Auth::reject()
            })
        }

        async fn auth_keyboard_interactive<'a>(
            &'a mut self,
            user: &str,
            _: &str,
            answers: Option<server::Response<'a>>,
        ) -> Result<Auth, Self::Error> {
            let ask = |prompts| Auth::Partial {
                name: "".into(),
                instructions: "".into(),
                prompts,
            };
            let prompt = Cow::Borrowed(&[(Cow::Borrowed("Password: "), false)][..]);
            if self.takes == Takes::Password {
                return Ok(Auth::reject());
            }
            let Some(mut answers) = answers else {
                self.seen.note(format!("user {user}"));
                return Ok(ask(prompt));
            };
            // As sshd does, it asks for nothing once more after the right password.
            let Some(answer) = answers.next() else {
                return Ok(if self.right {
                    Auth::Accept
                } else {
                    Auth::reject()
                });
            };
            let answer = String::from_utf8_lossy(&answer);
            self.seen.note(format!("answer {answer}"));
            self.right = answer == PASSWORD;
            Ok(match self.takes {
                _ if self.right => ask(Cow::Borrowed(&[])),
                Takes::AnswersAgain => ask(prompt),
                Takes::AnswersOnce => return Err(russh::Error::Disconnect),
                _ => Auth::reject(),
            })
        }

        async fn channel_open_direct_tcpip(
            &mut self,
            channel: Channel<server::Msg>,
            host: &str,
            port: u32,
            _: &str,
            _: u32,
            reply: server::ChannelOpenHandle,
            _: &mut server::Session,
        ) -> Result<(), Self::Error> {
            self.seen.note(format!("{host}:{port}"));
            let mut ptpip = tokio::net::TcpStream::connect(self.ptpip).await?;
            reply.accept().await;
            tokio::spawn(async move {
                tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut ptpip).await
            });
            Ok(())
        }
    }

    #[test]
    fn a_session_shoots_and_gets_its_photo_through_the_login() {
        // Larger than a channel's packet.
        let photo: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let server = Server::start(Fake::new(photo.clone()), Takes::Answers);
        assert_eq!(scan(server.addr).unwrap(), server.key);
        let link = server.connect(PASSWORD).unwrap();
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
        while server.seen.all().last().unwrap() != "gone" {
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
        assert_eq!(server.seen.all(), expected);
    }

    #[test]
    fn a_camera_that_takes_only_a_password_gets_it_once() {
        let server = Server::start(Fake::new(Vec::new()), Takes::Password);
        drop(server.connect(PASSWORD).unwrap());
        assert!(server.connect("wrong").is_err());
        let seen = server.seen.all();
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
            let server = Server::start(Fake::new(Vec::new()), takes);
            assert_eq!(server.connect("wrong").err().unwrap().to_string(), said);
            assert_eq!(server.seen.all()[..2], ["user tester", "answer wrong"]);
            assert!(server.seen.all()[2..].iter().all(|s| s == "gone"));
        }
    }

    #[test]
    fn a_key_that_changed_ends_the_attempt_before_a_user_is_named() {
        let server = Server::start(Fake::new(Vec::new()), Takes::Answers);
        let other = Server::start(Fake::new(Vec::new()), Takes::Answers);
        let refused = connect(server.addr, USER, &other.key, PASSWORD, "colibri");
        let refused = refused.err().unwrap().to_string();
        let offered = ssh::fingerprint(&server.key).unwrap();
        assert!(
            refused.contains("not the one trusted") && refused.contains(&offered),
            "{refused}"
        );
        assert!(server.seen.all().iter().all(|s| s == "gone"));
    }

    #[test]
    fn a_server_that_goes_away_ends_the_session_with_an_error() {
        let server = Server::start(Fake::new(Vec::new()), Takes::Answers);
        let link = server.connect(PASSWORD).unwrap();
        let mut camera = Camera::connect(Box::new(link)).unwrap();
        camera.poll(Duration::ZERO).unwrap();
        server.runtime.shutdown_background();
        let start = Instant::now();
        assert!(matches!(camera.poll(Duration::ZERO), Err(Error::Link(_))));
        drop(camera);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
