//! The host behind an `ssh://` address, reached through the system `ssh` with one ControlMaster
//! per host, after accent's `ssh` and `link`.
//!
//! `~/.ssh/config`, ProxyJump and the agent stay ssh's job. [`prepare`] makes a host ready, a
//! master behind a socket of violetear's own and the static `violetear-cli` built for the host's
//! machine uploaded to its cache by content hash where it is missing. Every one-shot command then
//! runs in BatchMode over that master, so none of them waits on a prompt nobody sees.

use std::borrow::Cow;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::{Error, Result};

// ----------------------------------------------------------------- addresses

/// A remote library, `ssh://[user@]host[:port]/absolute/path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// The login name where the address names one, else ssh takes it from the user's config.
    pub user: Option<String>,
    /// The bare host, an IPv6 literal stored as `::1` and not `[::1]`.
    pub host: String,
    /// Only where the address names one, else ssh's default or the user's config applies.
    pub port: Option<u16>,
    /// The library's root on the host, absolute and without a trailing slash.
    pub path: PathBuf,
}

/// Read `ssh://[user@]host[:port]/absolute/path`, or say what is wrong with it.
pub fn parse(url: &str) -> Result<Url, String> {
    if !is_remote(url) {
        return Err("not an ssh:// address".into());
    }
    let rest = &url["ssh://".len()..];
    // The authority holds no slash, not even a bracketed IPv6 literal, so the first one starts
    // the path.
    let slash = rest.find('/').ok_or("the path must be absolute")?;
    let (authority, path) = rest.split_at(slash);
    // ssh splits the login off at the last `@`, which lets a host name hold one.
    let (user, hostport) = match authority.rsplit_once('@') {
        Some((user, host)) => (Some(user.to_string()).filter(|u| !u.is_empty()), host),
        None => (None, authority),
    };
    let (host, port) = match hostport.strip_prefix('[') {
        // An IPv6 literal holds colons of its own, so its port comes after the bracket.
        Some(bracketed) => {
            let (host, tail) = bracketed
                .split_once(']')
                .ok_or("unclosed [ around the host")?;
            let port = match tail {
                "" => None,
                tail => Some(
                    tail.strip_prefix(':')
                        .ok_or("something other than a port after the [host]")?,
                ),
            };
            (host, port)
        }
        None => {
            let (host, port) = match hostport.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (hostport, None),
            };
            if host.contains(':') {
                return Err("an IPv6 address needs brackets, as in ssh://[::1]/srv/photos".into());
            }
            (host, port)
        }
    };
    if host.is_empty() {
        return Err("no host in the address".into());
    }
    // ssh reads a destination starting with a dash as one of its options, so a host or a login
    // of `-oProxyCommand=…` would run a local command before any login.
    if host.starts_with('-') {
        return Err("a host cannot begin with a dash".into());
    }
    if user.as_deref().is_some_and(|u| u.starts_with('-')) {
        return Err("a login name cannot begin with a dash".into());
    }
    let port = port
        .map(|p| {
            p.parse::<u16>()
                .map_err(|_| format!("{p:?} is not a port number"))
        })
        .transpose()?;
    // A trailing slash would make `/srv/photos/` and `/srv/photos` two libraries.
    let path = path.trim_end_matches('/');
    Ok(Url {
        user,
        host: host.to_string(),
        port,
        path: PathBuf::from(if path.is_empty() { "/" } else { path }),
    })
}

/// Whether a library's address names a host and not a folder on this machine.
pub fn is_remote(address: &str) -> bool {
    address
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("ssh://"))
}

impl Url {
    /// The ssh destination without the port, which goes as `-p`, since `host:port` would read as
    /// an scp path.
    pub fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }

    /// `[user@]host[:port]`, an IPv6 literal bracketed, which names the host's master and cache.
    pub fn authority(&self) -> String {
        let mut out = String::new();
        if let Some(user) = &self.user {
            out.push_str(user);
            out.push('@');
        }
        match self.host.contains(':') {
            true => out.push_str(&format!("[{}]", self.host)),
            false => out.push_str(&self.host),
        }
        if let Some(port) = self.port {
            out.push_str(&format!(":{port}"));
        }
        out
    }
}

impl std::fmt::Display for Url {
    /// The canonical form, which [`parse`] reads back as the same address.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ssh://{}{}", self.authority(), self.path.display())
    }
}

/// `s` quoted as one word for a POSIX shell on the host.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The first 16 hex digits of the blake3 of `bytes`, as the index names a library.
pub fn hash_of(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex()[..16].to_string()
}

// ------------------------------------------------------------ command lines

/// The master's socket, `$XDG_RUNTIME_DIR/violetear/<hash of the host>`, so two libraries on one
/// host share it. A hash keeps the path within the 108 bytes a unix socket's path holds.
pub fn control_path(url: &Url) -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join("violetear")
        .join(hash_of(url.authority().as_bytes()))
}

/// What every invocation shares, the socket and the port where the address names one.
fn base(url: &Url, ctl: &Path) -> Vec<String> {
    let mut argv = vec![
        "ssh".to_string(),
        "-o".to_string(),
        format!("ControlPath={}", ctl.display()),
    ];
    if let Some(port) = url.port {
        argv.extend(["-p".to_string(), port.to_string()]);
    }
    argv
}

/// `--` before the destination, so ssh reads neither it nor the command after it as an option.
fn push_destination(argv: &mut Vec<String>, url: &Url) {
    argv.extend(["--".to_string(), url.destination()]);
}

/// The options the master and each command over it share, so a host that does not answer fails in
/// ten seconds and not the kernel's minute or two, and a dropped link surfaces in 15 seconds as an
/// error, never as a hung read.
const ALIVE: [&str; 6] = [
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=5",
    "-o",
    "ServerAliveCountMax=3",
];

/// Start a master in the background, or adopt a live one. `ControlMaster=auto` replaces a stale
/// socket, and `ControlPersist=60` ends a master a minute after its last session, so a crash
/// leaks nothing and a reopen within the minute skips the handshake. `batch` refuses every
/// prompt, for a connection with no askpass to answer one.
pub fn master(url: &Url, ctl: &Path, batch: bool) -> Vec<String> {
    let mut argv = base(url, ctl);
    if batch {
        argv.extend(["-o", "BatchMode=yes"].map(String::from));
    }
    argv.extend(["-o", "ControlMaster=auto", "-o", "ControlPersist=60"].map(String::from));
    argv.extend(ALIVE.map(String::from));
    push_destination(&mut argv, url);
    argv.push("true".to_string());
    argv
}

/// One `-O` instruction to the master. The destination is still needed, since ssh matches it
/// against the socket.
fn control(url: &Url, ctl: &Path, op: &str) -> Vec<String> {
    let mut argv = base(url, ctl);
    argv.extend(["-O".to_string(), op.to_string()]);
    push_destination(&mut argv, url);
    argv
}

/// A command on the host over the master, to which the command line is pushed as one word.
/// BatchMode refuses a prompt where the socket has gone stale and ssh would dial afresh.
pub fn shell(url: &Url, ctl: &Path) -> Vec<String> {
    let mut argv = base(url, ctl);
    argv.extend(["-o", "BatchMode=yes"].map(String::from));
    argv.extend(ALIVE.map(String::from));
    push_destination(&mut argv, url);
    argv
}

/// [`shell`] with `command` pushed.
fn run(url: &Url, ctl: &Path, command: &str) -> Vec<String> {
    let mut argv = shell(url, ctl);
    argv.push(command.to_string());
    argv
}

// ------------------------------------------------------- the server binary

/// The machines the server is built for, as `uname -m` names them, each as
/// `<arch>-unknown-linux-musl`. Any other host is refused, since it could not run the binary.
pub const SERVER_ARCHES: [&str; 2] = ["x86_64", "aarch64"];

/// Where the uploaded `violetear-cli` lives on the host, from the login's home.
const SERVER_DIR: &str = ".cache/violetear/server";

/// The server's name on the host, after the hash of every build, so a rebuild is a missing file
/// and never a protocol error at the first request.
fn server_name(hash: &str) -> String {
    format!("violetear-cli-{hash}")
}

/// The uploaded server's path as a shell word, `$HOME` left for the host's shell. `hash` is hex,
/// and a home holding a space is not supported.
pub fn server_path(hash: &str) -> String {
    format!("$HOME/{SERVER_DIR}/{}", server_name(hash))
}

/// The command that serves the library at `root` on the host.
pub fn serve_cmd(server: &str, root: &Path) -> String {
    format!("{server} serve {}", quote(&root.to_string_lossy()))
}

/// Print `uname -sm`, then the installed server's size, 0 where it is missing, then `xz` where the
/// host can unpack an archive and `raw` where not. The answer is read off stdout and not the exit
/// status, so a session that failed is not taken for a missing server, and a size that differs is
/// a binary an upload left cut short.
fn have_server_cmd(hash: &str) -> String {
    let installed = server_path(hash);
    format!(
        "uname -sm; if test -x {installed}; then wc -c < {installed}; else echo 0; fi; \
         if command -v xz >/dev/null 2>&1; then echo xz; else echo raw; fi"
    )
}

/// Take the server from stdin into a temp file of the upload's own, unpacked from its XZ archive
/// where `xz`, check that it is `size` bytes, and rename it to the server's name. Then remove the
/// older builds no process on the host runs, which leaves them all where there is no `/proc` to
/// tell.
fn install_server_cmd(hash: &str, size: u64, xz: bool) -> String {
    let dir = format!("$HOME/{SERVER_DIR}");
    let installed = server_path(hash);
    let read = if xz { "xz -dc" } else { "cat" };
    format!(
        "mkdir -p {dir} && tmp=$(mktemp {dir}/.{name}.XXXXXX) && \
         if ! {read} > \"$tmp\"; then rm -f \"$tmp\"; echo 'cannot receive the server' >&2; exit 1; fi && \
         if [ \"$(wc -c < \"$tmp\")\" -ne {size} ]; then \
         rm -f \"$tmp\"; echo 'the upload was cut short' >&2; exit 1; fi && \
         chmod 755 \"$tmp\" && mv -f \"$tmp\" {installed} && \
         if [ -d /proc/self ]; then \
         for f in {dir}/violetear-cli-*; do \
         [ \"$f\" = {installed} ] && continue; used=0; \
         for exe in /proc/[0-9]*/exe; do \
         if [ \"$f\" -ef \"$exe\" ]; then used=1; break; fi; done; \
         [ \"$used\" = 1 ] || rm -f \"$f\"; done; fi",
        name = server_name(hash),
    )
}

/// Where the static server for `arch` is looked for, in order, up four folders from this binary,
/// which reaches the cargo target folder from `target/<profile>/` and from a test's
/// `target/<profile>/deps/`. An install keeps the servers in `lib/violetear/` beside `bin/`, and a
/// development build finds what `make server` wrote under the target folder.
pub fn server_places(arch: &str) -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    exe.ancestors()
        .skip(1)
        .take(4)
        .flat_map(|dir| {
            [
                dir.join(format!("lib/violetear/violetear-cli-{arch}")),
                dir.join(format!("../lib/violetear/violetear-cli-{arch}")),
                dir.join(format!("{arch}-unknown-linux-musl/server/violetear-cli")),
            ]
        })
        .collect()
}

/// The servers this machine can upload, one build per machine, known on a host by one hash of
/// them all, so a host's server is named before the host says what it runs.
struct Server {
    hash: String,
    builds: Vec<Build>,
}

struct Build {
    /// As `uname -m` names it, one of [`SERVER_ARCHES`].
    arch: &'static str,
    /// The SHA-256 of the binary.
    hash: String,
    size: usize,
    /// The binary as it was hashed, `None` in a package, which holds its XZ archive alone.
    bytes: Option<Vec<u8>>,
    /// Where the binary lies or would, beside which `make server` leaves its XZ archive and the
    /// sums that bind the archive to it.
    path: PathBuf,
}

/// The sums `make server` writes beside the server at `path`, the SHA-256 of the binary, that of
/// its archive and the binary's length.
fn sums(path: &Path) -> Option<(String, String, usize)> {
    let sums = std::fs::read_to_string(path.with_extension("xz.sha256")).ok()?;
    let [raw, packed, size] = sums.lines().collect::<Vec<_>>()[..] else {
        return None;
    };
    Some((raw.to_string(), packed.to_string(), size.parse().ok()?))
}

impl Build {
    /// The server for `arch` at `path`, the binary where there is one and otherwise the archive
    /// beside its place.
    fn at(arch: &'static str, path: PathBuf) -> Result<Build> {
        let (hash, size, bytes) = match std::fs::read(&path) {
            Ok(bytes) => (sha256(&bytes), bytes.len(), Some(bytes)),
            Err(e) => {
                let (raw, _, size) = (sums(&path).filter(|_| e.kind() == ErrorKind::NotFound))
                    .ok_or_else(|| Error::Remote(format!("{}: {e}", path.display())))?;
                (raw, size, None)
            }
        };
        Ok(Build {
            arch,
            hash,
            size,
            bytes,
            path,
        })
    }

    /// The XZ archive of the binary, where the sums beside it name both the binary and the
    /// archive, each by its SHA-256, and the binary's length. A rebuild or a cut `make server` can
    /// leave an archive of another build beside the binary, which would otherwise go out under
    /// this build's hash.
    fn archive(&self) -> Option<Vec<u8>> {
        let (raw, packed, size) = sums(&self.path)?;
        if raw != self.hash || size != self.size {
            return None;
        }
        let archive = std::fs::read(self.path.with_extension("xz")).ok()?;
        (sha256(&archive) == packed).then_some(archive)
    }

    /// The binary itself, for a host without `xz`, unpacked here where only its archive is.
    fn binary(&self) -> Result<Cow<'_, [u8]>> {
        if let Some(bytes) = &self.bytes {
            return Ok(Cow::Borrowed(bytes));
        }
        let path = self.path.with_extension("xz");
        let failed = |why: String| Error::Remote(format!("{}: {why}", path.display()));
        let mut bytes = Vec::with_capacity(self.size);
        std::fs::File::open(&path)
            .and_then(|file| xz4rust::XzReader::new(file).read_to_end(&mut bytes))
            .map_err(|e| failed(e.to_string()))?;
        if sha256(&bytes) != self.hash {
            return Err(failed("not the server it was packed from".to_string()));
        }
        Ok(Cow::Owned(bytes))
    }
}

/// The SHA-256 of `bytes` in hex, as `sha256sum` writes the sums `make server` leaves.
fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Server {
    /// The builds [`server_places`] finds.
    fn find() -> Result<Server> {
        let mut builds = Vec::new();
        for arch in SERVER_ARCHES {
            let here = |p: &PathBuf| p.is_file() || p.with_extension("xz.sha256").is_file();
            if let Some(path) = server_places(arch).into_iter().find(here) {
                builds.push(Build::at(arch, path)?);
            }
        }
        if builds.is_empty() {
            return Err(Error::Remote(
                "there is no server to upload, so run `make server` first".to_string(),
            ));
        }
        let hashes: Vec<&str> = builds.iter().map(|b| b.hash.as_str()).collect();
        Ok(Server {
            hash: hash_of(hashes.join(" ").as_bytes()),
            builds,
        })
    }

    /// The build for a host whose `uname -sm` says `system`, or why there is none.
    fn for_host(&self, host: &str, system: &str) -> Result<&Build> {
        let arch = match system.split_whitespace().collect::<Vec<_>>()[..] {
            ["Linux", arch] => SERVER_ARCHES.iter().find(|a| **a == arch),
            _ => None,
        };
        let Some(arch) = arch else {
            return Err(Error::Refused(format!(
                "{host} runs {system}, and violetear's server is built for Linux on {} only",
                SERVER_ARCHES.join(" and ")
            )));
        };
        self.builds.iter().find(|b| b.arch == *arch).ok_or_else(|| {
            let carried: Vec<&str> = self.builds.iter().map(|b| b.arch).collect();
            Error::Refused(format!(
                "{host} runs {system}, and this build carries the server for {} hosts only, so \
                 run `make server`",
                carried.join(" and ")
            ))
        })
    }
}

// ----------------------------------------------------------------- running

/// The program that answers ssh's prompts, set once by the app.
static ASKPASS: OnceLock<PathBuf> = OnceLock::new();

/// Answer ssh's prompts, a passphrase or an unknown host key, with `program`, which ssh runs with
/// the prompt as its argument and `VIOLETEAR_ASKPASS` set, reading the answer from its stdout. The
/// window names itself, as accent's does, to show a dialog. Without one, the master is dialled in
/// BatchMode and a prompt fails the connection, since a test or a command line has nobody to ask.
pub fn set_askpass(program: PathBuf) {
    let _ = ASKPASS.set(program);
}

/// `argv` as a command whose prompts go to the askpass program, even from a terminal.
pub(crate) fn command(argv: &[String]) -> Command {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    if let Some(program) = ASKPASS.get() {
        cmd.env("SSH_ASKPASS", program)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("VIOLETEAR_ASKPASS", "1");
    }
    cmd
}

/// ssh would not even start.
pub(crate) fn no_ssh(e: std::io::Error) -> Error {
    Error::Remote(format!("cannot run ssh: {e}"))
}

/// Run `argv` to its end, failing with what it said on stderr.
fn run_to_end(argv: &[String]) -> Result<()> {
    let out = command(argv)
        .stdin(Stdio::null())
        .output()
        .map_err(no_ssh)?;
    match out.status.success() {
        true => Ok(()),
        false => Err(Error::Remote(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        )),
    }
}

/// Make the host behind `url` ready, a master behind `ctl` and the server installed, and answer
/// the server's [`server_path`] hash. `say` hears each step, the upload with how far it got. A
/// `quiet` master asks nothing even where an askpass would answer, as a reconnect nobody asked
/// for dials, so it never puts up a passphrase dialog every few seconds.
pub fn prepare(
    url: &Url,
    ctl: &Path,
    say: &dyn Fn(&str, Option<f64>),
    quiet: bool,
) -> Result<String> {
    say(&format!("Connecting to {}", url.host), None);
    let _turn = turn(ctl)?;
    // A live master skips the handshake, and a stale socket fails the check.
    let adopted = run_to_end(&control(url, ctl, "check")).is_ok();
    if !adopted {
        dial(url, ctl, quiet)?;
    }
    let server = Server::find()?;
    let missing = match installed(url, ctl, &server, say) {
        // A master that is up may open no session on the host, one too many or a login that has
        // lapsed since. It is retired, its sessions going on, and a fresh one dials in its place.
        Err(Error::Remote(why)) if adopted => {
            tracing::debug!("the master for {} opens no session: {why}", url.host);
            let _ = run_to_end(&control(url, ctl, "stop"));
            dial(url, ctl, quiet)?;
            installed(url, ctl, &server, say)?
        }
        answer => answer?,
    };
    if let Some((build, xz)) = missing {
        upload(url, ctl, &server.hash, build, xz, say)?;
    }
    Ok(server.hash)
}

/// The host's turn to be made ready behind `ctl`, held until the guard drops. Two windows opening
/// one host take turns, so the second adopts the first's master and finds its upload, where both
/// would otherwise dial and upload at once. A lock on a file, so two processes take turns too.
fn turn(ctl: &Path) -> Result<std::fs::File> {
    let lock = ctl.with_extension("lock");
    let failed = |e: std::io::Error| Error::Remote(format!("{}: {e}", lock.display()));
    if let Some(dir) = ctl.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let file = std::fs::File::create(&lock).map_err(failed)?;
    file.lock().map_err(failed)?;
    Ok(file)
}

/// Start the background master behind `ctl`, which is where a prompt can come up, unless `quiet`.
fn dial(url: &Url, ctl: &Path, quiet: bool) -> Result<()> {
    run_to_end(&master(url, ctl, quiet || ASKPASS.get().is_none())).map_err(|e| match e {
        Error::Remote(why) if why.is_empty() => {
            Error::Remote(format!("cannot connect to {}", url.host))
        }
        e => e,
    })
}

/// The build the host still needs, and whether it can unpack an archive, `None` where it holds the
/// build already.
fn installed<'s>(
    url: &Url,
    ctl: &Path,
    server: &'s Server,
    say: &dyn Fn(&str, Option<f64>),
) -> Result<Option<(&'s Build, bool)>> {
    say("Checking the server on the host", None);
    let out = command(&run(url, ctl, &have_server_cmd(&server.hash)))
        .stdin(Stdio::null())
        .output()
        .map_err(no_ssh)?;
    let said = String::from_utf8_lossy(&out.stdout);
    let mut lines = said.lines().map(str::trim);
    let (Some(system), Some(Ok(size))) = (lines.next(), lines.next().map(str::parse::<usize>))
    else {
        return Err(Error::Remote(
            match String::from_utf8_lossy(&out.stderr).trim() {
                "" => format!("cannot run a command on {}", url.host),
                why => why.to_string(),
            },
        ));
    };
    let build = server.for_host(&url.host, system)?;
    Ok((size != build.size).then_some((build, lines.next() == Some("xz"))))
}

/// Put `build` on the host under the name `hash`, as its XZ archive where the host has `xz` to
/// unpack it, saying how much of it went.
fn upload(
    url: &Url,
    ctl: &Path,
    hash: &str,
    build: &Build,
    xz: bool,
    say: &dyn Fn(&str, Option<f64>),
) -> Result<()> {
    let mb = |bytes: usize| format!("{:.1}", bytes as f64 / (1024.0 * 1024.0));
    let archive = xz.then(|| build.archive()).flatten();
    let packed = archive.is_some();
    let bytes = archive.map_or_else(|| build.binary(), |a| Ok(Cow::Owned(a)))?;
    let total = bytes.len();
    let install = install_server_cmd(hash, build.size as u64, packed);
    let argv = run(url, ctl, &install);
    let mut done = 0;
    send(&argv, &mut &bytes[..], &mut |n| {
        done += n as usize;
        say(
            &format!("Uploading the server ({} / {} MB)", mb(done), mb(total)),
            Some(done as f64 / total as f64),
        );
        true
    })
    .map_err(|e| Error::Remote(format!("cannot install the server: {e}")))
}

/// Run `argv` with what `from` reads on its stdin, telling `sent` the bytes of each chunk, which
/// ends it as cancelled by answering `false`, and fail with what it said on stderr, since a refusal
/// leaves only a broken pipe to write into.
pub(crate) fn send(
    argv: &[String],
    from: &mut dyn Read,
    sent: &mut dyn FnMut(u64) -> bool,
) -> Result<()> {
    const CHUNK: u64 = 256 * 1024;
    let mut child = command(argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(no_ssh)?;
    // Dropped at the end of the block, which closes the pipe, so the host's `cat` ends there.
    let written = (|| {
        let mut stdin = child.stdin.take().ok_or(ErrorKind::BrokenPipe)?;
        let mut chunk = Vec::new();
        loop {
            chunk.clear();
            let n = (&mut *from).take(CHUNK).read_to_end(&mut chunk)?;
            if n == 0 {
                return std::io::Result::Ok(true);
            }
            stdin.write_all(&chunk)?;
            if !sent(n as u64) {
                return Ok(false);
            }
        }
    })();
    if matches!(written, Ok(false)) {
        let _ = child.kill();
    }
    let out = child.wait_with_output().map_err(no_ssh)?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    match (written, out.status.success()) {
        (Ok(false), _) => Err(violetear_core::Error::Cancelled.into()),
        (Ok(true), true) => Ok(()),
        (Err(e), _) if said.is_empty() => Err(Error::Remote(e.to_string())),
        _ => Err(Error::Remote(said)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_reads_back_as_itself() {
        let url = parse("ssh://me@box:2222/srv/photos/").unwrap();
        assert_eq!(
            url,
            Url {
                user: Some("me".into()),
                host: "box".into(),
                port: Some(2222),
                path: PathBuf::from("/srv/photos"),
            }
        );
        assert_eq!(url.destination(), "me@box");
        for text in [
            "ssh://box/srv/photos",
            "ssh://me@box:2222/srv/photos",
            "ssh://[::1]:22/srv",
            "ssh://box/",
        ] {
            assert_eq!(parse(text).unwrap().to_string(), text);
        }
        assert!(is_remote("SSH://box/srv") && !is_remote("/srv/photos"));
    }

    #[test]
    fn an_address_ssh_would_misread_is_refused() {
        assert_eq!(parse("/srv/photos"), Err("not an ssh:// address".into()));
        assert_eq!(parse("ssh://box"), Err("the path must be absolute".into()));
        assert_eq!(
            parse("ssh://-oProxyCommand=false/srv"),
            Err("a host cannot begin with a dash".into())
        );
        assert_eq!(
            parse("ssh://-oProxyCommand=false@box/srv"),
            Err("a login name cannot begin with a dash".into())
        );
        assert!(parse("ssh://::1/srv").is_err());
        assert!(parse("ssh://box:http/srv").is_err());
    }

    #[test]
    fn a_command_line_keeps_its_words_and_its_socket_path_short() {
        assert_eq!(quote("/srv/my photos"), "'/srv/my photos'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        let url = parse("ssh://me@a-rather-long-host-name.example.org:2222/srv").unwrap();
        assert!(control_path(&url).as_os_str().len() < 108);
        // Every command ends its options with `--` before the destination.
        let argv = run(&url, Path::new("/run/ctl"), "uname -sm");
        assert_eq!(
            &argv[argv.len() - 3..],
            ["--", "me@a-rather-long-host-name.example.org", "uname -sm"]
        );
    }

    /// Two windows of one process opening one host take turns, as two opens of the lock file do.
    #[test]
    fn a_second_window_waits_for_its_turn_at_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let ctl = dir.path().join("violetear").join("0123456789abcdef");
        let first = turn(&ctl).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let second = ctl.clone();
        std::thread::spawn(move || {
            let _turn = turn(&second).unwrap();
            tx.send(()).unwrap();
        });
        let wait = std::time::Duration::from_millis(300);
        assert!(rx.recv_timeout(wait).is_err(), "the second went first");
        drop(first);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_host_gets_the_server_built_for_its_machine() {
        let server = Server {
            hash: "0123456789abcdef".to_string(),
            builds: vec![Build {
                arch: "x86_64",
                hash: String::new(),
                size: 0,
                bytes: None,
                path: PathBuf::new(),
            }],
        };
        assert_eq!(
            server.for_host("box", "Linux x86_64").map(|b| b.arch),
            Ok("x86_64")
        );
        assert!(matches!(
            server.for_host("box", "Linux aarch64"),
            Err(Error::Refused(_))
        ));
        assert!(matches!(
            server.for_host("box", "Darwin arm64"),
            Err(Error::Refused(_))
        ));
    }

    /// The upload's command run by `sh` in a scratch home, as ssh runs it on the host: a whole
    /// binary lands under its hash, an older build nobody runs goes, and a short one never lands.
    #[test]
    fn a_server_lands_whole_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(SERVER_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(server_name("0000000000000000")), b"old").unwrap();
        let sh = |hash: &str, size: u64, xz: bool| {
            let set_home = format!("HOME={}", home.path().display());
            [
                "env",
                &set_home,
                "sh",
                "-c",
                &install_server_cmd(hash, size, xz),
            ]
            .map(String::from)
        };
        let binary = vec![7u8; 600_000];
        send(
            &sh("0123456789abcdef", 600_000, false),
            &mut &binary[..],
            &mut |_| true,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(dir.join(server_name("0123456789abcdef"))).unwrap(),
            binary
        );
        assert!(!dir.join(server_name("0000000000000000")).exists());

        let short = send(
            &sh("fedcba9876543210", 600_001, false),
            &mut &binary[..],
            &mut |_| true,
        );
        assert_eq!(short, Err(Error::Remote("the upload was cut short".into())));
        assert!(!dir.join(server_name("fedcba9876543210")).exists());

        // An archive lands unpacked, and one cut short never lands.
        let installed = dir.join(server_name("0123456789abcdef"));
        let packed = Command::new("xz")
            .arg("-c")
            .arg(&installed)
            .output()
            .unwrap()
            .stdout;
        send(
            &sh("1111111111111111", 600_000, true),
            &mut &packed[..],
            &mut |_| true,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(dir.join(server_name("1111111111111111"))).unwrap(),
            binary
        );
        let cut = send(
            &sh("2222222222222222", 600_000, true),
            &mut &packed[..packed.len() - 8],
            &mut |_| true,
        );
        assert!(cut.is_err());
        assert!(!dir.join(server_name("2222222222222222")).exists());
    }

    /// A build's archive goes out only where the sums beside it name both it and the binary, so
    /// an archive a rebuild left behind is never sent under the new build's hash.
    #[test]
    fn an_archive_goes_out_only_beside_the_binary_it_packs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("violetear-cli");
        let build = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            Build::at("x86_64", path.clone()).unwrap()
        };
        let old = build(&[1; 1000]);
        assert_eq!(old.archive(), None);
        let packed = Command::new("xz")
            .arg("-c")
            .arg(&path)
            .output()
            .unwrap()
            .stdout;
        std::fs::write(path.with_extension("xz"), &packed).unwrap();
        let sums = format!("{}\n{}\n1000\n", sha256(&[1; 1000]), sha256(&packed));
        std::fs::write(path.with_extension("xz.sha256"), sums).unwrap();
        assert_eq!(old.archive().as_ref(), Some(&packed));
        assert_eq!(build(&[2; 1000]).archive(), None);

        // A package holds the archive alone, which gives the binary back for a host without `xz`
        // unless it is damaged.
        std::fs::remove_file(&path).unwrap();
        let package = Build::at("x86_64", path.clone()).unwrap();
        assert_eq!(package.archive().as_ref(), Some(&packed));
        assert_eq!(package.binary().unwrap()[..], [1; 1000]);
        std::fs::write(path.with_extension("xz"), &packed[..packed.len() / 2]).unwrap();
        assert!(package.archive().is_none() && package.binary().is_err());
    }
}
