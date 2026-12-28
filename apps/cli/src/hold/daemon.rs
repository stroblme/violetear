//! The holder, one a user and machine, which owns the shells, their ptys and their screen models.
//! One screen lock orders the replay and the live output, and a terminal that leaves output
//! unread for [`STALL`] is dropped, so it can never hold a pty up.

use super::protocol::{
    self, DETACHED, EXIT, FOLDER, HELLO, Hello, INPUT, KILL, LIST, OUTPUT, RESIZE,
};
use super::{FAILED, LOCK, SOCKET, lock, screen};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a terminal may leave output unread before it is dropped.
const STALL: Duration = Duration::from_secs(5);
/// How often a shell whose background job keeps the pty open is looked at.
const IDLE_MS: i32 = 1000;
/// How long a hangup has before [`Daemon::kill`] kills what is left.
const GRACE: Duration = Duration::from_secs(1);
/// The largest pty read and replay piece.
const CHUNK: usize = 64 * 1024;
/// How long a holder with no shell waits before it leaves, longer than `client::connect`'s two
/// seconds of trying, so a holder whose attaching client died goes.
const WAIT: Duration = Duration::from_secs(10);

/// Tells terminals apart, so one leaving cannot detach the one that took its place.
static NEXT: AtomicU64 = AtomicU64::new(0);

struct Daemon {
    shells: Mutex<Shells>,
    socket: PathBuf,
    /// When a terminal last connected, for [`Daemon::watch`].
    seen: Mutex<Instant>,
}

/// The held shells and the kills still waiting, under one lock, so an attach late after Close Tab
/// cannot start the shell again.
#[derive(Default)]
struct Shells {
    live: HashMap<String, Arc<Shell>>,
    killed: HashSet<String>,
}

struct Shell {
    pid: u32,
    /// The program started and when, in seconds since the epoch, as `held` says.
    program: PathBuf,
    started: u64,
    /// Whom it is for ([`Hello::owner`]).
    owner: String,
    master: File,
    input: Mutex<()>,
    screen: Mutex<Screen>,
}

/// What the pump and the connections share under one lock.
struct Screen {
    parser: screen::Parser,
    client: Option<(u64, UnixStream)>,
    exit: Option<i32>,
}

/// Hold shells until the last ends, and leave at once where another holder runs.
pub fn run() -> io::Result<()> {
    let dir = super::dir()?;
    // The lock settles holders that racing attaches start at once: one takes it and binds, the
    // others leave, and their clients find the winner on the next try. It is held for as long as
    // this process lives.
    let lock = File::create(dir.join(LOCK))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let socket = dir.join(SOCKET);
    // A socket here is a dead holder's, as a live one would hold the lock.
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let daemon = Arc::new(Daemon {
        shells: Mutex::default(),
        socket,
        seen: Mutex::new(Instant::now()),
    });
    let watched = daemon.clone();
    thread::spawn(move || watched.watch());
    for conn in listener.incoming().flatten() {
        // `super::lock`, as `lock` here is the lock file.
        *super::lock(&daemon.seen) = Instant::now();
        let daemon = daemon.clone();
        thread::spawn(move || daemon.serve(conn));
    }
    Ok(())
}

impl Daemon {
    /// Answer one connection by its first frame.
    fn serve(self: Arc<Self>, mut conn: UnixStream) {
        let Ok(Some((tag, payload))) = protocol::read_frame(&mut conn) else {
            return;
        };
        match tag {
            LIST => {
                let _ = protocol::write_frame(&mut conn, OUTPUT, &self.list());
            }
            KILL => {
                // `violetear-cli kill` goes before the grace period, not after it.
                drop(conn);
                self.kill(&String::from_utf8_lossy(&payload));
            }
            HELLO => {
                if let Some(hello) = Hello::decode(&payload) {
                    self.attach(&hello, conn);
                }
            }
            _ => {}
        }
    }

    /// Attach a terminal, starting its shell where none is held, and pass its input on until it
    /// goes.
    fn attach(self: &Arc<Self>, hello: &Hello, mut conn: UnixStream) {
        let shell = match self.open(hello) {
            Ok(Some(shell)) => shell,
            // Killed before it started, so it ends as the kill would have ended it, with a
            // hangup's status. The holder stays for [`WAIT`], as another tab closed at the same
            // moment may still have its HELLO on the way, and only this holder knows its kill.
            Ok(None) => {
                let _ = protocol::write_frame(&mut conn, EXIT, &(128 + libc::SIGHUP).to_be_bytes());
                return;
            }
            Err(e) => {
                let why = format!(
                    "violetear-cli: cannot start {}: {e}\r\n",
                    program(hello).display()
                );
                let _ = protocol::write_frame(&mut conn, OUTPUT, why.as_bytes());
                let _ = protocol::write_frame(&mut conn, EXIT, &FAILED.to_be_bytes());
                // A holder started for this shell alone has nothing left to hold.
                self.leave_if_idle();
                return;
            }
        };
        let me = NEXT.fetch_add(1, Ordering::Relaxed);
        if !shell.attach(me, &conn, hello.rows, hello.cols) {
            return;
        }
        loop {
            match protocol::read_frame(&mut conn) {
                // A shell that has just ended cannot take it, and the pump is about to say so.
                Ok(Some((INPUT, keys))) => {
                    let _input = lock(&shell.input);
                    let _ = shell.write_input(&keys);
                }
                Ok(Some((RESIZE, size))) => {
                    if let Some((rows, cols)) = protocol::parse_size(&size) {
                        shell.resize(rows, cols);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        shell.detach(me);
    }

    /// Find or start `hello`'s shell under the lock, `None` where a kill came first.
    fn open(self: &Arc<Self>, hello: &Hello) -> io::Result<Option<Arc<Shell>>> {
        let mut shells = lock(&self.shells);
        if let Some(shell) = shells.live.get(&hello.id) {
            return Ok(Some(shell.clone()));
        }
        if shells.killed.remove(&hello.id) {
            return Ok(None);
        }
        let (master, slave) = open_pty()?;
        set_winsize(&master, hello.rows, hello.cols);
        let child = spawn(hello, slave)?;
        let shell = Arc::new(Shell {
            pid: child.id(),
            program: program(hello).to_path_buf(),
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            owner: hello.owner.clone(),
            master,
            input: Mutex::new(()),
            screen: Mutex::new(Screen {
                parser: screen::parser(hello.rows, hello.cols),
                client: None,
                exit: None,
            }),
        });
        shells.live.insert(hello.id.clone(), shell.clone());
        let (daemon, id, pumped) = (self.clone(), hello.id.clone(), shell.clone());
        thread::spawn(move || daemon.pump(&id, &pumped, child));
        Ok(Some(shell))
    }

    /// Read the shell's output into its screen model and on to its terminal until it ends, then
    /// reap it and say how it ended. The pump owns the `Child`, so no SIGCHLD handler is needed.
    fn pump(&self, id: &str, shell: &Shell, mut child: Child) {
        let mut buf = vec![0; CHUNK];
        loop {
            let mut ready = libc::pollfd {
                fd: shell.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid `pollfd`, whose descriptor `shell` keeps open.
            if unsafe { libc::poll(&mut ready, 1, IDLE_MS) } == 0 {
                match child.try_wait() {
                    Ok(None) => continue,
                    _ => break,
                }
            }
            match (&shell.master).read(&mut buf) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Ok(0) | Err(_) => break,
                Ok(n) => shell.output(&buf[..n]),
            }
        }
        let code = child.wait().map_or(FAILED, status);
        // Its terminal hears while it is still held: another shell ending meanwhile would
        // otherwise find none left and leave first.
        shell.ended(code);
        lock(&self.shells).live.remove(id);
        self.leave_if_idle();
    }

    /// Leave after [`WAIT`] with no shell and no terminal, as when an attaching client died, and
    /// once a shell has run, with the last one.
    fn watch(&self) {
        loop {
            let left = wait_left(*lock(&self.seen), Instant::now());
            if left.is_zero() {
                return self.leave_if_idle();
            }
            thread::sleep(left);
        }
    }

    /// Leave, taking the socket along, when no shell is held. The look and the exit happen under
    /// the lock `open` takes, so no shell can start in between.
    fn leave_if_idle(&self) {
        let shells = lock(&self.shells);
        if shells.live.is_empty() {
            let _ = std::fs::remove_file(&self.socket);
            std::process::exit(0);
        }
    }

    /// Hang up shell `id` and its foreground process group, and kill what is left after
    /// [`GRACE`]. An id not held yet is kept, so an attach on its way cannot start it.
    fn kill(&self, id: &str) {
        let shell = {
            let mut shells = lock(&self.shells);
            match shells.live.get(id) {
                Some(shell) => shell.clone(),
                None => {
                    shells.killed.insert(id.to_string());
                    return;
                }
            }
        };
        // SAFETY: a plain query on a descriptor `shell` keeps open.
        let foreground = unsafe { libc::tcgetpgrp(shell.master.as_raw_fd()) };
        let groups = [shell.pid as libc::pid_t, foreground];
        let signal = |sig| {
            for group in groups.into_iter().filter(|&g| g > 0) {
                // SAFETY: `kill` takes plain integers. A group's id stays taken while anything in
                // it lives, so the second signal reaches what is left of it or nothing.
                unsafe { libc::kill(-group, sig) };
            }
        };
        signal(libc::SIGHUP);
        thread::sleep(GRACE);
        signal(libc::SIGKILL);
    }

    /// One JSON object a line and shell: its id, pid, folder, title, whether a terminal is
    /// attached, the program started, when and for whom, and what runs in its foreground.
    fn list(&self) -> Vec<u8> {
        // Copied out first, so no `screen` lock is ever taken under `shells`.
        let shells: Vec<_> = lock(&self.shells)
            .live
            .iter()
            .map(|(id, shell)| (id.clone(), shell.clone()))
            .collect();
        let mut out = Vec::new();
        for (id, shell) in shells {
            let (title, attached) = {
                let term = lock(&shell.screen);
                let title = String::from_utf8_lossy(&term.parser.callbacks().title).into_owned();
                (title, term.client.is_some())
            };
            let line = serde_json::json!({
                "id": id,
                "pid": shell.pid,
                "cwd": cwd_of(shell.pid).map(|cwd| cwd.to_string_lossy().into_owned()),
                "title": title,
                "attached": attached,
                "shell": shell.program.to_string_lossy(),
                "started": shell.started,
                "owner": shell.owner,
                "running": shell.foreground(),
            });
            out.extend(line.to_string().into_bytes());
            out.push(b'\n');
        }
        out
    }
}

impl Shell {
    /// Output from the pump, into the model and to the terminal attached. A terminal that left it
    /// unread for [`STALL`] is dropped, and comes back to a clean replay.
    fn output(&self, bytes: &[u8]) {
        let mut term = lock(&self.screen);
        let Screen { parser, client, .. } = &mut *term;
        let folder = parser.callbacks().folder.clone();
        parser.process(bytes);
        let Some((_, conn)) = client else {
            return;
        };
        let mut sent = protocol::write_frame(conn, OUTPUT, bytes);
        if parser.callbacks().folder != folder {
            let folder = &parser.callbacks().folder;
            sent = sent.and_then(|()| protocol::write_frame(conn, FOLDER, folder));
        }
        if sent.is_err() {
            let _ = conn.shutdown(Shutdown::Both);
            *client = None;
        }
    }

    /// Write keystrokes to the non-blocking master, giving up after half a second of a program
    /// that reads none of them.
    fn write_input(&self, input: &[u8]) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(500);
        let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "terminal input timed out");
        let mut sent = 0;
        while sent < input.len() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(timed_out());
            }
            let mut ready = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `ready` points at one live descriptor for this call.
            match unsafe {
                libc::poll(&mut ready, 1, left.as_millis().min(i32::MAX as u128) as i32)
            } {
                0 => return Err(timed_out()),
                -1 => return Err(io::Error::last_os_error()),
                _ => {}
            }
            match (&self.master).write(&input[sent..]) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "terminal closed")),
                Ok(n) => sent += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Hand the shell to terminal `me`: size the pty and the model to it, take the shell from the
    /// terminal that had it and send the replay. False where the shell has ended, which the
    /// terminal is told, or the terminal went away meanwhile.
    fn attach(&self, me: u64, conn: &UnixStream, rows: u16, cols: u16) -> bool {
        let Ok(mut conn) = conn.try_clone() else {
            return false;
        };
        let mut term = lock(&self.screen);
        if let Some(code) = term.exit {
            let _ = protocol::write_frame(&mut conn, EXIT, &code.to_be_bytes());
            return false;
        }
        set_winsize(&self.master, rows, cols);
        screen::resize(&mut term.parser, rows, cols);
        if let Some((_, mut old)) = term.client.take() {
            // Non-blocking, so a terminal stuck on its end cannot hold up the one taking over.
            let _ = old.set_nonblocking(true);
            let _ = protocol::write_frame(&mut old, DETACHED, &[]);
            let _ = old.shutdown(Shutdown::Both);
        }
        let _ = conn.set_write_timeout(Some(STALL));
        let alt = term.parser.screen().alternate_screen();
        let program = self.foreground().is_some();
        for piece in screen::replay(&mut term.parser, program).chunks(CHUNK) {
            if protocol::write_frame(&mut conn, OUTPUT, piece).is_err() {
                return false;
            }
        }
        let folder = &term.parser.callbacks().folder;
        if !folder.is_empty() && protocol::write_frame(&mut conn, FOLDER, folder).is_err() {
            return false;
        }
        term.client = Some((me, conn));
        drop(term);
        if alt {
            self.nudge();
        }
        true
    }

    fn resize(&self, rows: u16, cols: u16) {
        let mut term = lock(&self.screen);
        set_winsize(&self.master, rows, cols);
        screen::resize(&mut term.parser, rows, cols);
    }

    /// Let terminal `me` go, keeping the shell, unless another terminal has taken it over.
    fn detach(&self, me: u64) {
        let mut term = lock(&self.screen);
        if term.client.as_ref().is_some_and(|(id, _)| *id == me) {
            term.client = None;
        }
    }

    /// Keep the shell's exit status for a later attach, and tell the terminal attached.
    fn ended(&self, code: i32) {
        let mut term = lock(&self.screen);
        term.exit = Some(code);
        if let Some((_, mut client)) = term.client.take() {
            let _ = protocol::write_frame(&mut client, EXIT, &code.to_be_bytes());
            let _ = client.shutdown(Shutdown::Both);
        }
    }

    /// The command line of what runs in the foreground, `None` at the shell's own prompt: the
    /// pty's foreground group, named by its leader, the first command of a pipeline.
    fn foreground(&self) -> Option<String> {
        // SAFETY: a plain query on a descriptor `self` keeps open.
        let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        if group <= 0 || group as u32 == self.pid {
            return None;
        }
        command_line(&std::fs::read(format!("/proc/{group}/cmdline")).ok()?)
    }

    /// Ask a full-screen program to redraw what the replay cannot bring back.
    fn nudge(&self) {
        // SAFETY: plain integer calls on a descriptor `self` keeps open.
        unsafe {
            let group = libc::tcgetpgrp(self.master.as_raw_fd());
            if group > 0 {
                libc::kill(-group, libc::SIGWINCH);
            }
        }
    }
}

/// Open a pty pair that neither becomes a controlling terminal nor leaks its master to a child.
fn open_pty() -> io::Result<(File, File)> {
    let open = |path: &Path, flags| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(flags)
            .open(path)
    };
    let master = open(Path::new("/dev/ptmx"), libc::O_NOCTTY | libc::O_NONBLOCK)?;
    let fd = master.as_raw_fd();
    let mut name: [libc::c_char; 128] = [0; 128];
    // SAFETY: `fd` is an open pty master, and `name` is a buffer of the length given.
    unsafe {
        if libc::grantpt(fd) != 0 || libc::unlockpt(fd) != 0 {
            return Err(io::Error::last_os_error());
        }
        // The error comes back as the return value, not through errno, which musl sets none of.
        match libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) {
            0 => {}
            e => return Err(io::Error::from_raw_os_error(e)),
        }
    }
    // SAFETY: on success the call left a NUL-terminated path in `name`.
    let slave = unsafe { CStr::from_ptr(name.as_ptr()) };
    let slave = open(
        Path::new(OsStr::from_bytes(slave.to_bytes())),
        libc::O_NOCTTY,
    )?;
    Ok((master, slave))
}

/// Set the pty's size, which sends its foreground job SIGWINCH where it changed.
fn set_winsize(pty: &File, rows: u16, cols: u16) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads one `winsize`, which outlives the call. The constant goes in as
    // libc declares it, its type differing between glibc and musl, where a cast breaks one.
    unsafe { libc::ioctl(pty.as_raw_fd(), libc::TIOCSWINSZ, &size) };
}

/// Start the shell on the pty's slave end: `$SHELL` of the terminal's environment, else
/// `/bin/sh`, with that environment and nothing else, in the terminal's folder, else `$HOME`,
/// else `/`. Interactive and not a login shell, as VTE starts one.
fn spawn(hello: &Hello, slave: File) -> io::Result<Child> {
    let home = var(hello, "HOME").map(Path::new);
    let cwd = [Some(hello.cwd.as_path()), home]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
        .unwrap_or(Path::new("/"));
    let mut cmd = Command::new(program(hello));
    cmd.env_clear()
        .envs(hello.env.iter().map(|(key, value)| (key, value)))
        .current_dir(cwd)
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: only async-signal-safe calls run between fork and exec, and they touch no memory of
    // ours but the signal set on the stack.
    unsafe {
        cmd.pre_exec(|| {
            // No signal blocked, since std passes the mask on and the `attach` that started this
            // holder blocks SIGWINCH, which a shell must get. Then a session of its own, with the
            // pty (fd 0 by now) as its controlling terminal.
            let mut none = MaybeUninit::<libc::sigset_t>::uninit();
            libc::sigemptyset(none.as_mut_ptr());
            if libc::sigprocmask(libc::SIG_SETMASK, none.as_ptr(), std::ptr::null_mut()) == -1
                || libc::setsid() == -1
                || libc::ioctl(0, libc::TIOCSCTTY, 0) == -1
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // `cmd` drops with the holder's copies of the slave, so from here only the shell holds it.
    cmd.spawn()
}

/// The shell `hello` asks for.
fn program(hello: &Hello) -> &Path {
    var(hello, "SHELL").map_or(Path::new("/bin/sh"), Path::new)
}

/// A variable of the terminal's environment, where it is not empty.
fn var<'a>(hello: &'a Hello, name: &str) -> Option<&'a OsStr> {
    hello
        .env
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_os_str())
        .filter(|value| !value.is_empty())
}

/// The longest command line `held` prints, well inside [`protocol::MAX`].
const LONGEST: usize = 256;

/// A process's command line, its NUL-separated arguments joined and cut at [`LONGEST`], `None`
/// for a process gone or a kernel thread.
fn command_line(raw: &[u8]) -> Option<String> {
    let line = String::from_utf8_lossy(raw.strip_suffix(&[0]).unwrap_or(raw)).replace('\0', " ");
    if line.is_empty() {
        return None;
    }
    Some(match line.chars().nth(LONGEST) {
        Some(_) => line.chars().take(LONGEST - 1).chain(['…']).collect(),
        None => line,
    })
}

/// The working directory of process `pid`.
fn cwd_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// What is left of [`WAIT`] since the last terminal connected.
fn wait_left(seen: Instant, now: Instant) -> Duration {
    WAIT.saturating_sub(now.saturating_duration_since(seen))
}

/// The exit code, or 128 and the signal that ended it, as a shell reports one.
fn status(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counted from the last terminal that connected, so one that connected after the clock was
    /// read leaves the whole wait to go.
    #[test]
    fn a_holder_with_nothing_to_hold_waits_from_the_last_terminal() {
        let seen = Instant::now();
        assert_eq!(wait_left(seen, seen), WAIT);
        assert_eq!(
            wait_left(seen, seen + Duration::from_secs(3)),
            WAIT - Duration::from_secs(3)
        );
        assert_eq!(wait_left(seen, seen + WAIT), Duration::ZERO);
        assert_eq!(wait_left(seen + Duration::from_secs(1), seen), WAIT);
    }

    #[test]
    fn a_command_line_reads_as_typed_and_never_outgrows_a_frame() {
        assert_eq!(
            command_line(b"vim\0notes.md\0").as_deref(),
            Some("vim notes.md")
        );
        // A kernel thread, or a process gone meanwhile, has none.
        assert_eq!(command_line(b""), None);
        let long = command_line("x\0".repeat(1000).as_bytes()).unwrap();
        assert_eq!(long.chars().count(), LONGEST);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn a_process_is_read_where_it_runs() {
        assert_eq!(cwd_of(std::process::id()), std::env::current_dir().ok());
    }
}
