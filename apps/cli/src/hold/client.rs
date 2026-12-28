//! `attach`, which relays a terminal to a held shell, and the one-shot `kill` and `held`.
//!
//! `attach` passes input, SIGWINCH sizes and output on threads of their own and keeps nothing,
//! so a terminal that closes ends the relay while the holder keeps the shell.

use super::protocol::{
    self, DETACHED, EXIT, FOLDER, HELLO, Hello, INPUT, KILL, LIST, OUTPUT, RESIZE,
};
use super::{FAILED, SOCKET, TAKEN, lock};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Attach this terminal to shell `id`, starting the holder, and the shell in `cwd` for `owner`,
/// where needed. Returns the shell's exit status, [`TAKEN`] when another terminal takes it over,
/// or with `unshown` where one shows it already, or [`FAILED`].
pub fn attach(id: &str, cwd: Option<PathBuf>, owner: &str, unshown: bool) -> i32 {
    // Absolute, as the holder runs in `/`.
    let cwd = std::path::absolute(cwd.unwrap_or_else(|| ".".into())).unwrap_or_default();
    let winch = block_winch();
    let saved = raw();
    let code = relay(id, cwd, owner, unshown, winch);
    if let Some(saved) = saved {
        // SAFETY: `saved` is the mode `tcgetattr` gave for this descriptor.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &saved) };
    }
    code
}

/// End shell `id`, starting a holder where none runs, so an attach on its way cannot start it.
pub fn kill(id: &str) -> io::Result<()> {
    protocol::write_frame(&mut connect()?, KILL, id.as_bytes())
}

/// Print one JSON object a held shell.
pub fn held() -> io::Result<()> {
    io::stdout().write_all(&listing()?)
}

/// One JSON object a line and held shell, starting no holder to list them.
fn listing() -> io::Result<Vec<u8>> {
    let socket = super::dir()?.join(SOCKET);
    match UnixStream::connect(socket) {
        Ok(conn) => listed(conn),
        // No holder runs, so it holds nothing.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(Vec::new())
        }
        Err(e) => Err(e),
    }
}

/// What the holder at `conn` lists, nothing where it leaves with its last shell before it answers.
fn listed(mut conn: UnixStream) -> io::Result<Vec<u8>> {
    use io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
    conn.set_read_timeout(Some(Duration::from_secs(5)))?;
    let asked = protocol::write_frame(&mut conn, LIST, &[]);
    match asked.and_then(|()| protocol::read_frame(&mut conn)) {
        Ok(Some((OUTPUT, lines))) => Ok(lines),
        Ok(Some(_)) => Err(io::Error::other(
            "the terminal holder did not list its shells",
        )),
        Ok(None) => Ok(Vec::new()),
        Err(e) if matches!(e.kind(), BrokenPipe | ConnectionReset | UnexpectedEof) => {
            Ok(Vec::new())
        }
        Err(e) => Err(e),
    }
}

/// Whether a terminal shows shell `id`.
fn attached(id: &str) -> bool {
    let listing = listing().unwrap_or_default();
    (listing.split(|&b| b == b'\n'))
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .any(|shell| shell["id"] == id && shell["attached"] == true)
}

/// Relay until the shell ends or another terminal takes it over, attaching again after a holder
/// that went away, and starting one again where it crashed, with a fresh shell in the folder the
/// one before last reported.
fn relay(id: &str, mut cwd: PathBuf, owner: &str, unshown: bool, winch: libc::sigset_t) -> i32 {
    let to = Arc::new(Mutex::new(None));
    let mut out = io::stdout().lock();
    let (mut forwarding, mut shown, mut silent) = (false, false, 0);
    while silent < 3 {
        // ponytail: asked just before the attach, so two terminals within that moment both get
        // through and the later one takes the shell. A mark in HELLO would close it.
        if unshown && attached(id) {
            return TAKEN;
        }
        let mut conn = match connect() {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("violetear-cli: cannot start the terminal holder: {e}");
                return FAILED;
            }
        };
        let (rows, cols) = winsize();
        let hello = Hello {
            id: id.into(),
            cwd: cwd.clone(),
            owner: owner.into(),
            rows,
            cols,
            env: std::env::vars_os().collect(),
        };
        if protocol::write_frame(&mut conn, HELLO, &hello.encode()).is_err() {
            silent += 1;
            continue;
        }
        *lock(&to) = conn.try_clone().ok();
        // Only once attached, so what is typed meanwhile waits in the terminal.
        if !forwarding {
            forward(&to, winch);
            forwarding = true;
        }
        let mut heard = false;
        loop {
            match protocol::read_frame(&mut conn) {
                Ok(Some((OUTPUT, bytes))) => {
                    // Attached again, the replay is the whole screen, so it starts on a blank one.
                    if shown && !heard {
                        let _ = out.write_all(b"\x1b[H\x1b[2J\x1b[3J");
                    }
                    heard = true;
                    // The terminal went away, which is a detach.
                    if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                        return 0;
                    }
                }
                Ok(Some((EXIT, code))) => {
                    return code
                        .as_slice()
                        .try_into()
                        .map_or(FAILED, i32::from_be_bytes);
                }
                Ok(Some((FOLDER, url))) => cwd = folder(&url).unwrap_or(cwd),
                Ok(Some((DETACHED, _))) => return TAKEN,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        shown |= heard;
        silent = if heard { 0 } else { silent + 1 };
    }
    eprintln!("violetear-cli: the terminal holder keeps going away");
    FAILED
}

/// The path the URL of an OSC 7 names, as `file://host/a%20folder`.
fn folder(url: &[u8]) -> Option<PathBuf> {
    let path = url.strip_prefix(b"file://")?;
    let path = &path[path.iter().position(|&b| b == b'/')?..];
    let path: Vec<u8> = percent_encoding::percent_decode(path).collect();
    Some(OsString::from_vec(path).into())
}

/// Pass keystrokes and SIGWINCH sizes on to the connection of the moment. The end of stdin ends
/// the relay, which detaches the terminal.
fn forward(to: &Arc<Mutex<Option<UnixStream>>>, winch: libc::sigset_t) {
    let keys_to = to.clone();
    thread::spawn(move || {
        // Larger than stdin's own buffer, so reads go straight to the terminal.
        let mut keys = vec![0; 1 << 14];
        loop {
            match io::stdin().read(&mut keys) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(n) => {
                    if let Some(conn) = lock(&keys_to).as_mut() {
                        let _ = protocol::write_frame(conn, INPUT, &keys[..n]);
                    }
                }
            }
        }
    });
    let size_to = to.clone();
    thread::spawn(move || {
        let mut sent = winsize();
        loop {
            let mut signal = 0;
            // SAFETY: `winch` is an initialised set, and `signal` a place for the answer.
            if unsafe { libc::sigwait(&winch, &mut signal) } != 0 {
                return;
            }
            let size = winsize();
            if size != sent {
                sent = size;
                if let Some(conn) = lock(&size_to).as_mut() {
                    let _ = protocol::write_frame(conn, RESIZE, &protocol::size(size.0, size.1));
                }
            }
        }
    });
}

/// Connect to the holder's socket, starting a holder where needed. It tries for 2 seconds and
/// starts another holder every fifth try, in case the last one found the lock held while leaving.
// ponytail: polling puts the first shell after a holder start at about 60 ms (accent measured), 50
// of them this sleep. A pipe the holder closes once bound, if that ever shows.
fn connect() -> io::Result<UnixStream> {
    let socket = super::dir()?.join(SOCKET);
    let mut tries = 0;
    loop {
        match UnixStream::connect(&socket) {
            Ok(conn) => return Ok(conn),
            Err(e) if tries == 40 => return Err(e),
            Err(_) => {}
        }
        if tries % 5 == 0 {
            start()?;
        }
        tries += 1;
        thread::sleep(Duration::from_millis(50));
    }
}

/// Start a holder away from this terminal: a session of its own and no stdio is all it takes,
/// as it opens every pty `O_NOCTTY` and so never gets a controlling terminal again.
fn start() -> io::Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("hold")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid` is async-signal-safe and touches no memory of ours.
    unsafe {
        cmd.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut holder = cmd.spawn()?;
    // Reaped when it leaves, which a holder that lost the race for the lock does at once.
    thread::spawn(move || holder.wait());
    Ok(())
}

/// Block SIGWINCH here, and so in every thread started from now on, for the one that waits for it
/// with `sigwait`. It runs before the first thread exists, as a thread with it unblocked would
/// take the signal and, with no handler, drop it.
fn block_winch() -> libc::sigset_t {
    let mut set = MaybeUninit::uninit();
    // SAFETY: the set is initialised by `sigemptyset` before anything reads it.
    unsafe {
        libc::sigemptyset(set.as_mut_ptr());
        libc::sigaddset(set.as_mut_ptr(), libc::SIGWINCH);
        let set = set.assume_init();
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

/// Put the terminal in raw mode, as ssh does, so every key goes to the shell as typed (Ctrl+C is
/// the byte 3, not a signal to us) and output passes unchanged. The mode to restore, or `None`
/// where stdin is no terminal.
fn raw() -> Option<libc::termios> {
    let mut mode = MaybeUninit::uninit();
    // SAFETY: `tcgetattr` fills `mode` when it returns 0, and only then is it read.
    unsafe {
        if libc::tcgetattr(0, mode.as_mut_ptr()) != 0 {
            return None;
        }
        let saved = mode.assume_init();
        let mut raw = saved;
        libc::cfmakeraw(&mut raw);
        libc::tcsetattr(0, libc::TCSANOW, &raw);
        Some(saved)
    }
}

/// The size of the terminal on stdin, or 24×80 where it has none.
fn winsize() -> (u16, u16) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ fills one `winsize`, the constant going in as libc declares it.
    let known = unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut size) } == 0;
    match (size.ws_row, size.ws_col) {
        (rows, cols) if known && rows > 0 && cols > 0 => (rows, cols),
        _ => (24, 80),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A holder leaves with its last shell whatever is on its way to it: before the question, with
    /// the question unread or with it read, and holds nothing then.
    #[test]
    fn a_holder_that_leaves_before_it_answers_lists_nothing() {
        for read in [0, 1, 5] {
            let (ours, mut holder) = UnixStream::pair().unwrap();
            let leaves = thread::spawn(move || holder.read_exact(&mut vec![0; read]).unwrap());
            if read == 0 {
                leaves.join().unwrap();
            }
            assert_eq!(listed(ours).unwrap(), b"", "{read} bytes read");
        }
    }
}
