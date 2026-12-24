//! A stand-in for a camera on the network with Access Authen. on, for the tests and for an app to
//! connect to (the `stand-in` example): russh's own SSH server on 127.0.0.1, which takes [`USER`]
//! and a password by keyboard-interactive login as a camera's does and forwards to the fake
//! camera's PTP/IP.

use crate::Fake;
use russh::keys::{Algorithm, EcdsaCurve, PrivateKey};
use russh::server::{self, Auth};
use russh::{Channel, cipher, kex, mac};
use std::borrow::Cow;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

pub const USER: &str = "tester";
/// The password it takes at first.
pub const PASSWORD: &str = "hunter2";

/// How it takes a login, always naming the password method beside, which the a7C II does not.
#[derive(Clone, Copy, PartialEq)]
pub enum Takes {
    /// Keyboard-interactive login, refusing a wrong password.
    Answers,
    /// The same, asking again after a wrong password.
    AnswersAgain,
    /// The same, hanging up on a wrong password.
    AnswersOnce,
    /// The password method alone.
    Password,
}

pub struct StandIn {
    pub addr: SocketAddr,
    state: Arc<Mutex<State>>,
    /// While this is held the runtime's one thread waits for it to go and so serves nobody. It goes
    /// before the runtime, whose end waits for that thread.
    silent: Option<mpsc::Sender<()>>,
    runtime: Runtime,
}

struct State {
    config: Arc<server::Config>,
    /// Its key as a known_hosts line has it.
    key: String,
    password: String,
    takes: Takes,
    /// The connections it took.
    guests: Vec<JoinHandle<()>>,
    /// What it saw of whoever connected, in turn.
    seen: Vec<String>,
}

impl StandIn {
    /// Put `fake` on `port`, 0 for any free one.
    pub fn start(fake: Fake, port: u16) -> std::io::Result<StandIn> {
        let runtime = (tokio::runtime::Builder::new_multi_thread())
            .worker_threads(1)
            .enable_all()
            .build()?;
        let listening = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port));
        let listener = runtime.block_on(listening)?;
        let addr = listener.local_addr()?;
        let (config, key) = config();
        let state = Arc::new(Mutex::new(State {
            config,
            key,
            password: PASSWORD.into(),
            takes: Takes::Answers,
            guests: Vec::new(),
            seen: Vec::new(),
        }));
        let shared = state.clone();
        runtime.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // Small answers would wait 40 ms each for the one before to be acknowledged.
                let _ = stream.set_nodelay(true);
                let guest = Guest {
                    fake: fake.clone(),
                    ptpip: None,
                    right: false,
                    state: shared.clone(),
                };
                let mut state = lock(&shared);
                let served = server::start_stream(state.config.clone(), stream, guest);
                state.guests.push(tokio::spawn(async move {
                    if let Ok((_, session)) = served.await {
                        let _ = session.await;
                    }
                }));
            }
        });
        Ok(StandIn {
            addr,
            state,
            silent: None,
            runtime,
        })
    }

    /// The key it offers, "<type> <base64>".
    pub fn key(&self) -> String {
        lock(&self.state).key.clone()
    }

    /// Offer another key from now on, as a camera that was reset does.
    pub fn new_key(&self) {
        let mut state = lock(&self.state);
        (state.config, state.key) = config();
    }

    /// Take `password` alone from now on.
    pub fn password(&self, password: &str) {
        lock(&self.state).password = password.into();
    }

    pub fn takes(&self, takes: Takes) {
        lock(&self.state).takes = takes;
    }

    /// Answer nothing from now on with every connection left up, as a camera that fell asleep, or
    /// answer again.
    pub fn silence(&mut self, silent: bool) {
        self.silent = silent.then(|| {
            let (held, gone) = mpsc::channel::<()>();
            self.runtime.spawn(async move { gone.recv() });
            held
        });
    }

    /// Close every connection, as a camera that is turned off, and take new ones.
    pub fn hang_up(&self) {
        for guest in lock(&self.state).guests.drain(..) {
            guest.abort();
        }
    }

    /// What it saw of whoever connected, in turn: the user named, each password with the user or
    /// as the answer it came as, each port asked for and "gone" as one left.
    pub fn seen(&self) -> Vec<String> {
        lock(&self.state).seen.clone()
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A server with a new key like the a7C II's, and that key. It offers that camera's algorithms and
/// no others, so a login that could not reach the camera fails here as well.
fn config() -> (Arc<server::Config>, String) {
    let algorithm = Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    };
    let key = PrivateKey::random(&mut russh::keys::key::safe_rng(), algorithm);
    let key = key.expect("the system's randomness makes a key");
    let public = key.public_key().to_openssh().expect("a key made here");
    let mut config = server::Config::default();
    config.auth_rejection_time = Duration::ZERO;
    config.keys = vec![key];
    config.preferred.kex = Cow::Borrowed(&[
        kex::ECDH_SHA2_NISTP256,
        kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
    ]);
    config.preferred.cipher = Cow::Borrowed(&[cipher::AES_128_CTR]);
    config.preferred.mac = Cow::Borrowed(&[mac::HMAC_SHA256]);
    (Arc::new(config), public)
}

/// Whoever connected.
struct Guest {
    fake: Fake,
    /// Where the fake camera's PTP/IP listens for this guest, once it asked for it.
    ptpip: Option<SocketAddr>,
    /// Whether it named the user and gave the right password.
    right: bool,
    state: Arc<Mutex<State>>,
}

impl Guest {
    fn note(&self, what: String) {
        lock(&self.state).seen.push(what);
    }

    fn is_right(&self, user: &str, password: &str) -> bool {
        user == USER && password == lock(&self.state).password
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.note("gone".into());
    }
}

impl server::Handler for Guest {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.note(format!("password {user} {password}"));
        Ok(if self.is_right(user, password) {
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
        let takes = lock(&self.state).takes;
        if takes == Takes::Password {
            return Ok(Auth::reject());
        }
        let Some(mut answers) = answers else {
            self.note(format!("user {user}"));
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
        self.note(format!("answer {answer}"));
        self.right = self.is_right(user, &answer);
        Ok(match takes {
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
        self.note(format!("{host}:{port}"));
        // The responder takes one session, whose two connections come from one guest.
        let ptpip = match self.ptpip {
            Some(ptpip) => ptpip,
            None => *self.ptpip.insert(crate::serve_ptpip(self.fake.clone())?),
        };
        let mut ptpip = tokio::net::TcpStream::connect(ptpip).await?;
        ptpip.set_nodelay(true)?;
        reply.accept().await;
        tokio::spawn(async move {
            tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut ptpip).await
        });
        Ok(())
    }
}
