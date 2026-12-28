//! The way in to a Sony body's PTP/IP over the network with Access Authen. on, where the camera
//! runs an SSH server that takes the user and password its Access Authen. Info shows by
//! keyboard-interactive login and forwards a port to its PTP/IP, as sony-alpha-python found on an
//! FX30 and the a7C II showed on 2026-12-19. It goes through the system `ssh`, as a remote library
//! does.
//!
//! The camera's key is read first with `ssh-keyscan`, so its fingerprint can be compared with the
//! one Access Authen. Info shows before anything is sent, and ssh then trusts that key alone. The
//! password reaches ssh through violetear's askpass, which fetches it from a socket in a folder of
//! the forward's own, so it never stands in a prompt, a file or an environment variable.

use crate::ptpip::PORT;
use crate::{Error, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

/// What tells violetear's askpass where to fetch the password from ([`answer`]).
pub const ASKPASS_SOCKET: &str = "VIOLETEAR_ASKPASS_SOCKET";

/// What ssh logs last where the camera's key is not the one it was told to trust.
const REFUSED: &str = "Host key verification failed.";

/// What a forward's folder is named by, before its local port, and the file in it whose lock says
/// that its violetear runs.
const FOLDER: &str = "violetear-camera-";
const LOCK: &str = "lock";

/// The key types asked of the camera, in the order one is taken where it offers several, the
/// a7C II's ECDSA first.
const KEY_TYPES: [&str; 3] = ["ecdsa", "ssh-ed25519", "ssh-rsa"];

/// How long the ssh master stays once nothing goes through it, so that one whose app was killed
/// ends. A session's connections stand from its start to its end, and so does the master under one.
const IDLE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });

/// A local port forwarded to the camera's PTP/IP by an ssh master in the background, which ends
/// as this is dropped, or [`IDLE`] after its app is gone.
pub struct Forward {
    /// The local port, on 127.0.0.1.
    pub port: u16,
    /// The camera's address, and the forward's folder with the lock that claims it ([`claim`]), none
    /// for a stand-in.
    master: Option<(String, PathBuf, File)>,
}

impl Forward {
    /// Log in to the camera at `host` as `user` with `password`, trusting only `key`
    /// ("<type> <base64>", as [`scan`] answers), and forward a free local port to its PTP/IP, with
    /// `options` for ssh after violetear's own. `askpass` is a program that answers ssh's prompt
    /// through [`answer`]. This returns once the port is forwarded, as `-f` puts ssh in the
    /// background only then, or with the last line ssh logged where it gave up, [`Error::Key`] for
    /// another key than `key`.
    pub fn open(
        host: &str,
        user: &str,
        key: &str,
        password: &str,
        askpass: &Path,
        options: &[String],
    ) -> Result<Forward> {
        // ssh would read either as one of its options.
        if host.starts_with('-') || user.starts_with('-') {
            return Err(Error::Link(
                "a host or a user cannot begin with a dash".into(),
            ));
        }
        let free = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0));
        let port = (free.and_then(|l| l.local_addr())).map_err(link)?.port();
        let temp = std::env::temp_dir();
        remove_left(&temp);
        // Only this user may enter it, and dropping the forward removes it.
        let dir = temp.join(format!("{FOLDER}{port}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(link)?;
        let claimed = claim(&dir).map_err(link)?;
        let forward = Forward {
            port,
            master: Some((host.to_string(), dir.clone(), claimed)),
        };
        let known = dir.join("known_hosts");
        std::fs::write(&known, format!("{host} {key}\n")).map_err(link)?;
        let listener = UnixListener::bind(dir.join("askpass")).map_err(link)?;
        listener.set_nonblocking(true).map_err(link)?;
        let log = dir.join("log");
        let mut ssh = Command::new("ssh");
        ssh.args(["-f", "-N", "-M", "-S"])
            .arg(dir.join("ssh"))
            // What ssh says, read back where it gives up, since a master in the background keeps
            // its stderr open and a pipe read to its end would wait for the master.
            .arg("-E")
            .arg(&log)
            .args(["-o", "ExitOnForwardFailure=yes"])
            .args(["-L", &format!("127.0.0.1:{port}:localhost:{PORT}")])
            // As the FX30 and the a7C II took it.
            .args(["-c", "aes128-ctr", "-o", "PubkeyAuthentication=no"])
            .args([
                "-o",
                "PreferredAuthentications=keyboard-interactive,password",
            ])
            // A wrong password is not tried again on the camera.
            .args(["-o", "NumberOfPasswordPrompts=1"])
            .arg("-o")
            .arg(format!("UserKnownHostsFile=\"{}\"", known.display()))
            .args(["-o", "GlobalKnownHostsFile=/dev/null"])
            .args(["-o", "StrictHostKeyChecking=yes"])
            .args(["-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10"])
            .args(["-o", &format!("ControlPersist={}", IDLE.as_secs())])
            .args(options)
            .args(["-l", user, "--", host])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("SSH_ASKPASS", askpass)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("VIOLETEAR_ASKPASS", "1")
            .env(ASKPASS_SOCKET, dir.join("askpass"));
        let mut child = ssh
            .spawn()
            .map_err(|e| Error::Link(format!("cannot run ssh: {e}")))?;
        let status = hand_out(&listener, password, &mut child).map_err(link)?;
        if !status.success() {
            let logged = std::fs::read_to_string(&log).unwrap_or_default();
            let said = (logged.lines().map(str::trim)).rfind(|l| !l.is_empty());
            if said == Some(REFUSED) {
                return Err(Error::Key);
            }
            let said = said.map_or_else(|| format!("ssh ended with {status}"), String::from);
            return Err(Error::Link(said));
        }
        Ok(forward)
    }
}

/// Claim a forward's folder `dir` for as long as the answer is kept, by a lock on a file in it, which
/// goes with a process that died, as the one on a shell's record does. The file takes its name once
/// it is locked, so a folder being made is never taken for one left.
fn claim(dir: &Path) -> std::io::Result<File> {
    let made = dir.join("claim");
    let file = File::create_new(&made)?;
    file.lock()?;
    std::fs::rename(made, dir.join(LOCK))?;
    Ok(file)
}

/// Remove the folders this user's forwards left in `temp` as their violetear was killed, whose lock
/// nobody holds any more.
fn remove_left(temp: &Path) {
    // Another user's could hold anything under the name of a lock.
    let Ok(own) = std::fs::metadata("/proc/self").map(|own| own.uid()) else {
        return;
    };
    for entry in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let named = entry.file_name().to_string_lossy().starts_with(FOLDER);
        let left = || File::open(entry.path().join(LOCK)).is_ok_and(|lock| lock.try_lock().is_ok());
        if named && entry.metadata().is_ok_and(|of| of.uid() == own) && left() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Hand `password` to each askpass that asks at `listener` until `ssh` exits, which with `-f` is
/// once it is logged in and in the background, or once it gave up.
fn hand_out(
    listener: &UnixListener,
    password: &str,
    ssh: &mut Child,
) -> std::io::Result<ExitStatus> {
    loop {
        if let Some(status) = ssh.try_wait()? {
            return Ok(status);
        }
        match listener.accept() {
            Ok((mut asked, _)) => _ = asked.write_all(password.as_bytes()),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        let Some((host, dir, _)) = &self.master else {
            return;
        };
        let _ = Command::new("ssh")
            .arg("-S")
            .arg(dir.join("ssh"))
            .args(["-O", "exit", "--", host])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(any(test, feature = "fake"))]
impl Forward {
    /// A forward with no ssh behind it, the PTP/IP at `port` on localhost being reached as it is,
    /// for the tests and the drills.
    pub fn stand_in(port: u16) -> Forward {
        Forward { port, master: None }
    }
}

/// Answer ssh's prompt as the askpass of a [`Forward`], printing the password its socket hands
/// over, or `None` for a launch that names no such socket. Answers whether it printed one.
pub fn answer() -> Option<bool> {
    let socket = std::env::var_os(ASKPASS_SOCKET)?;
    // A key to trust, which ssh never asks a forward that names the one it trusts.
    if std::env::var("SSH_ASKPASS_PROMPT").is_ok_and(|kind| kind == "confirm") {
        return Some(false);
    }
    let Ok(password) = fetch(Path::new(&socket)) else {
        return Some(false);
    };
    let mut out = std::io::stdout().lock();
    Some(
        writeln!(out, "{password}")
            .and_then(|()| out.flush())
            .is_ok(),
    )
}

/// The password the forward's socket at `socket` hands over.
fn fetch(socket: &Path) -> std::io::Result<String> {
    let mut password = String::new();
    UnixStream::connect(socket)?.read_to_string(&mut password)?;
    Ok(password)
}

/// The key the SSH server at `host` offers, as a known_hosts line has it after the host
/// ("<type> <base64>"), read through `ssh-keyscan`, which logs nothing in.
pub fn scan(host: &str) -> Result<String> {
    if host.starts_with('-') {
        return Err(Error::Link("a host cannot begin with a dash".into()));
    }
    let scanned = Command::new("ssh-keyscan")
        .args(["-T", "10", "-t", "ecdsa,ed25519,rsa", "--", host])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| Error::Link(format!("cannot run ssh-keyscan: {e}")))?;
    let text = String::from_utf8_lossy(&scanned.stdout);
    let keys = text
        .lines()
        .filter_map(|line| key_of(line).map(|(_, key)| key));
    let rank = |key: &String| KEY_TYPES.iter().position(|t| key.starts_with(t));
    let key = keys
        .filter(|key| fingerprint(key).is_some())
        .min_by_key(rank);
    key.ok_or_else(|| Error::Link(format!("no SSH server answered at {host}")))
}

/// The fingerprint ssh shows for `key`, `SHA256:` and the base64 of its hash, as Access Authen.
/// Info on the camera shows it.
pub fn fingerprint(key: &str) -> Option<String> {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let blob = key.split_whitespace().nth(1)?;
    let blob = (base64::engine::general_purpose::STANDARD.decode(blob)).ok()?;
    let hash = base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(blob));
    Some(format!("SHA256:{hash}"))
}

/// How a camera's key stands against the keys trusted before.
#[derive(Debug, PartialEq, Eq)]
pub enum Trust {
    /// No key was trusted for its address, so its fingerprint is compared first.
    New,
    Known,
    /// Another key was trusted for its address, of this fingerprint.
    Changed(String),
}

/// The keys `known`, a known_hosts file's text, trusts for `host`.
pub fn trusted(known: &str, host: &str) -> Vec<String> {
    (known.lines())
        .filter_map(key_of)
        .filter(|(hosts, _)| hosts.split(',').any(|h| h == host))
        .map(|(_, key)| key)
        .collect()
}

/// How `key` of the camera at `host` stands against `known`, a known_hosts file's text.
pub fn trust(known: &str, host: &str, key: &str) -> Trust {
    let trusted = trusted(known, host);
    match trusted.first() {
        None => Trust::New,
        Some(_) if trusted.iter().any(|k| *k == key) => Trust::Known,
        Some(first) => Trust::Changed(fingerprint(first).unwrap_or_default()),
    }
}

/// `known` with `key` the one key trusted for `host`.
pub fn keep(known: &str, host: &str, key: &str) -> String {
    format!("{}{host} {key}\n", forget(known, host))
}

/// `known` without the keys trusted for hosts that are none of `hosts`.
pub fn only(known: &str, hosts: &[&str]) -> String {
    (known.lines())
        .filter(|line| key_of(line).is_none_or(|(on, _)| on.split(',').any(|h| hosts.contains(&h))))
        .map(|line| format!("{line}\n"))
        .collect()
}

/// `known` without the keys trusted for `host`.
pub fn forget(known: &str, host: &str) -> String {
    (known.lines())
        .filter(|line| key_of(line).is_none_or(|(hosts, _)| !hosts.split(',').any(|h| h == host)))
        .map(|line| format!("{line}\n"))
        .collect()
}

/// The hosts and the key ("<type> <base64>") of a known_hosts line, none for a comment.
fn key_of(line: &str) -> Option<(&str, String)> {
    let mut fields = line.split_whitespace();
    let hosts = fields.next().filter(|h| !h.starts_with('#'))?;
    Some((hosts, format!("{} {}", fields.next()?, fields.next()?)))
}

fn link(e: std::io::Error) -> Error {
    Error::Link(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A key made up for the tests, and its fingerprint as `ssh-keygen -l` gave it.
    const KEY: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEElpoDN5Ce138+ds5SOxqD/C3LYIkzib7XkTYf/M8CmEOGKb4RJHsYZYZz7O4gEr1mEORWHbCXHEOuO8znqLfI=";
    const FINGERPRINT: &str = "SHA256:Ny5qNrDmZtx3ppDoC3wxqN9oHpaOd2/R1zk9bbFIXJA";
    const OTHER: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA/fjEgkp6yM1eaLSa5vsFBwyIT5DJLgiM9fAqrJziY4";
    const OTHER_FINGERPRINT: &str = "SHA256:2lDeluAweaW5LbZ+MPHb2kYX2PjA6orhSsWP/N4eJDs";

    #[test]
    fn a_fingerprint_reads_as_ssh_keygen_reads_it() {
        assert_eq!(fingerprint(KEY).as_deref(), Some(FINGERPRINT));
        assert_eq!(fingerprint(OTHER).as_deref(), Some(OTHER_FINGERPRINT));
        assert_eq!(fingerprint("ecdsa-sha2-nistp256 not-base64!"), None);
    }

    #[test]
    fn a_key_is_new_then_known_and_another_one_changed() {
        let host = "192.168.1.20";
        assert_eq!(trust("", host, KEY), Trust::New);
        let known = keep("# violetear\n10.0.0.1 ssh-rsa AAAA\n", host, KEY);
        assert_eq!(trust(&known, host, KEY), Trust::Known);
        assert_eq!(trust(&known, "192.168.1.2", KEY), Trust::New);
        let changed = Trust::Changed(FINGERPRINT.to_string());
        assert_eq!(trust(&known, host, OTHER), changed);
        // Trusting the other key replaces the first, and forgetting it leaves the rest.
        let known = keep(&known, host, OTHER);
        assert_eq!(
            trust(&known, host, KEY),
            Trust::Changed(OTHER_FINGERPRINT.into())
        );
        assert_eq!(forget(&known, host), "# violetear\n10.0.0.1 ssh-rsa AAAA\n");
        let known = only(&known, &[host, "192.168.1.21"]);
        assert_eq!(known, format!("# violetear\n{host} {OTHER}\n"));
    }

    #[test]
    fn a_key_other_than_the_one_trusted_stops_the_login_as_that() {
        use crate::stand_in::{PASSWORD, StandIn, USER};
        let server = StandIn::start(crate::Fake::new(Vec::new()), 0).unwrap();
        let trusted = server.key();
        server.new_key();
        // Without the configuration of whoever runs the tests.
        let options = ["-F", "none", "-p", &server.addr.port().to_string()].map(String::from);
        let askpass = Path::new("/bin/false");
        let opened = Forward::open("127.0.0.1", USER, &trusted, PASSWORD, askpass, &options);
        assert!(matches!(opened, Err(Error::Key)));
        let seen = server.seen();
        assert!(
            !seen.iter().any(|seen| seen.starts_with("user")),
            "{seen:?}"
        );
    }

    /// The test holds the forward in a process of its own, this one again, and kills that.
    #[test]
    fn a_master_in_use_stays_and_ends_soon_after_its_app_was_killed_whose_folder_goes() {
        use crate::stand_in::{PASSWORD, StandIn, USER};
        const HELD: &str = "VIOLETEAR_TEST_HELD";
        if let Ok(held) = std::env::var(HELD) {
            let [key, askpass, port] = held.split('\n').collect::<Vec<_>>()[..] else {
                panic!("held reads as three lines");
            };
            // Without the configuration of whoever runs the tests.
            let options = ["-F", "none", "-p", port].map(String::from);
            let forward = Forward::open(
                "127.0.0.1",
                USER,
                key,
                PASSWORD,
                Path::new(askpass),
                &options,
            );
            let port = forward.as_ref().map(|f| f.port).unwrap();
            let _in_use = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            // Until it is killed, or the test is gone.
            let _ = std::io::stdin().read(&mut [0]);
            return;
        }
        let server = StandIn::start(crate::Fake::new(Vec::new()), 0).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let askpass = dir.path().join("askpass");
        std::fs::write(&askpass, format!("#!/bin/sh\necho {PASSWORD}\n")).unwrap();
        std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o700)).unwrap();
        let held = format!(
            "{}\n{}\n{}",
            server.key(),
            askpass.display(),
            server.addr.port()
        );
        let name = std::thread::current().name().unwrap().to_string();
        let mut app = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(HELD, held)
            // Where the forward killed leaves its folder.
            .env("TMPDIR", dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let sees = |what: &str| server.seen().iter().any(|seen| seen == what);
        let until = |what: &str| {
            let start = std::time::Instant::now();
            while !sees(what) {
                assert!(start.elapsed() < Duration::from_secs(20), "never {what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // The forward's folder, beside one just made that nobody claimed yet.
        let unclaimed = dir.path().join(format!("{FOLDER}0"));
        std::fs::create_dir(&unclaimed).unwrap();
        let folders = || {
            remove_left(dir.path());
            let entries = std::fs::read_dir(dir.path()).unwrap().flatten();
            entries.filter(|e| e.path().is_dir()).count()
        };
        until(&format!("localhost:{PORT}"));
        std::thread::sleep(2 * IDLE);
        let (left, held) = (sees("gone"), folders());
        app.kill().unwrap();
        app.wait().unwrap();
        assert!(!left, "a master in use ended");
        assert_eq!(held, 2, "a folder in use went");
        assert_eq!(folders(), 1, "the folder of the app killed stayed");
        assert!(unclaimed.exists());
        until("gone");
    }

    #[test]
    fn the_password_goes_to_each_askpass_until_ssh_is_done() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("askpass");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        // A stand-in for ssh that runs until the asker is done with it.
        let mut ssh = (Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null()))
        .spawn()
        .unwrap();
        let done = ssh.stdin.take();
        let asking = std::thread::spawn({
            let socket = socket.clone();
            move || {
                let asked = [fetch(&socket).unwrap(), fetch(&socket).unwrap()];
                drop(done);
                asked
            }
        });
        assert!(hand_out(&listener, "hunter2", &mut ssh).unwrap().success());
        assert_eq!(asking.join().unwrap(), ["hunter2", "hunter2"]);
        drop(listener);
        assert!(fetch(&socket).is_err());
    }
}
