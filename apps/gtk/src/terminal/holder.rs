//! The holder, `violetear-cli`: the command line a tab runs, the shells it holds and their ends,
//! and the record of each library's shells, which brings back a shell the holder lost.

use gtk::glib;
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What `violetear-cli attach` exits with when it fails on its own account.
pub(super) const FAILED: i32 = 254;

/// What it exits with where another terminal shows the shell or takes it over.
pub(super) const TAKEN: i32 = 253;

/// `violetear-cli` beside the app's executable, where an installation puts it and where a build
/// writes it, so a development build reaches its own. `None` where it is missing.
pub fn cli() -> Option<PathBuf> {
    let cli = std::env::current_exe()
        .ok()?
        .with_file_name("violetear-cli");
    cli.is_file().then_some(cli)
}

/// A new shell's id, sixteen hex digits, unique enough across windows and launches.
pub fn new_id() -> String {
    format!("{:08x}{:08x}", glib::random_int(), glib::random_int())
}

/// What a tab runs for shell `id` of `library`, started in `cwd`: the command line, the variables
/// it adds to the environment and the folder VTE starts it in. With `violetear-cli` ([`cli`]) that
/// is its `attach`, which tells the holder the folder itself and leaves a shell that another
/// terminal shows where it is, and without it the user's shell, unheld.
///
/// The shell gets `VIOLETEAR_LIBRARY`, empty without a library, the app's folder first on its
/// `PATH`, so the `violetear-cli` there is the one an agent in it runs, and that `violetear-cli`'s
/// path in `VIOLETEAR_CLI`, which still names it where an rc file builds `PATH` anew.
pub(super) fn command(
    cli: Option<&Path>,
    id: &str,
    library: Option<&Path>,
    cwd: &Path,
) -> (Vec<String>, Vec<String>, Option<PathBuf>) {
    let root = library.map_or_else(String::new, |root| root.to_string_lossy().into_owned());
    let mut env = vec![format!("VIOLETEAR_LIBRARY={root}")];
    let Some(cli) = cli else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        return (vec![shell], env, Some(cwd.to_path_buf()));
    };
    env.push(format!("VIOLETEAR_CLI={}", cli.display()));
    if let Some(folder) = cli.parent() {
        let path = std::env::var("PATH").unwrap_or_default();
        env.push(format!("PATH={}:{path}", folder.display()));
    }
    let (cli, cwd) = (cli.to_string_lossy(), cwd.to_string_lossy());
    let argv = [
        &*cli,
        "attach",
        "--unshown",
        "--cwd",
        &*cwd,
        "--owner",
        &root,
        id,
    ];
    (argv.map(str::to_string).to_vec(), env, None)
}

/// A held shell of a library, as `violetear-cli held` lists it.
#[derive(Debug, PartialEq)]
pub(super) struct Held {
    pub id: String,
    /// The title the shell last set, empty where it set none.
    pub title: String,
    /// Whether a terminal shows it.
    pub attached: bool,
}

/// What `violetear-cli held` prints, empty where no holder runs or `violetear-cli` is missing.
pub(super) fn listing() -> String {
    let Some(cli) = cli() else {
        return String::new();
    };
    match Command::new(cli).arg("held").stdin(Stdio::null()).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => {
            let why = String::from_utf8_lossy(&out.stderr);
            tracing::warn!("Cannot list the held shells: {}", why.trim());
            String::new()
        }
        Err(e) => {
            tracing::warn!("Cannot list the held shells: {e}");
            String::new()
        }
    }
}

/// The shells `listing` holds for the library at `root`, oldest first, so their tabs come back
/// in the order they were opened.
pub(super) fn held_of(listing: &str, root: &Path) -> Vec<Held> {
    let root = root.to_string_lossy();
    let mut held: Vec<(u64, Held)> = (listing.lines())
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|shell| shell["owner"].as_str() == Some(&root))
        .filter_map(|shell| {
            let id = shell["id"].as_str()?;
            let ours = id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit());
            let title = shell["title"].as_str().unwrap_or_default().to_string();
            let started = shell["started"].as_u64().unwrap_or_default();
            let attached = shell["attached"] == true;
            ours.then(|| {
                (
                    started,
                    Held {
                        id: id.into(),
                        title,
                        attached,
                    },
                )
            })
        })
        .collect();
    held.sort_by_key(|(started, _)| *started);
    held.into_iter().map(|(_, held)| held).collect()
}

/// What runs in the foreground of shell `id` as `listing` has it, `None` at its prompt or where
/// the holder holds no such shell.
pub(super) fn running(listing: &str, id: &str) -> Option<String> {
    (listing.lines())
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|shell| shell["id"].as_str() == Some(id))?["running"]
        .as_str()
        .map(str::to_string)
}

/// What runs in the foreground of the terminal whose session `pid` leads, a shell no holder holds,
/// `None` at its prompt.
pub(super) fn foreground(pid: i32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The sixth field after the program's name, which may hold spaces and brackets.
    let group = stat.rsplit_once(')')?.1.split_whitespace().nth(5)?;
    let group = group.parse::<i32>().ok().filter(|g| *g > 0 && *g != pid)?;
    let line = std::fs::read(format!("/proc/{group}/cmdline")).ok()?;
    let line = String::from_utf8_lossy(&line).replace('\0', " ");
    // As long as the holder says a command line at most.
    Some(line.trim_end().chars().take(256).collect()).filter(|line: &String| !line.is_empty())
}

/// A library's shell as it is written down: its id, the library's root and the folder it was
/// last in.
#[derive(Debug, PartialEq)]
pub(super) struct Recorded {
    pub id: String,
    pub root: PathBuf,
    pub dir: PathBuf,
}

/// Where the shells of libraries are written down, a file a shell named by its id that holds its
/// library's root and its folder, so nothing is written into a library.
fn records() -> PathBuf {
    violetear_core::paths::state_dir().join("terminals")
}

/// Write down shell `id` of the library at `root`, last in `dir`. A record that cannot be written
/// is only said in the log, as it only brings back a shell the holder lost.
pub(super) fn record(id: &str, root: &Path, dir: &Path) {
    let mut text = root.as_os_str().as_bytes().to_vec();
    text.push(0);
    text.extend(dir.as_os_str().as_bytes());
    let written =
        std::fs::create_dir_all(records()).and_then(|()| std::fs::write(records().join(id), text));
    if let Err(e) = written {
        tracing::warn!("Cannot write down the shell {id}: {e}");
    }
}

/// Claim shell `id` of a library for the window that lists it, for as long as the answer is kept,
/// by a lock on its record, which goes with a process that died. It fails as
/// [`TryLockError::WouldBlock`] where another violetear process lists it.
// ponytail: known to processes on one state directory alone, as a second app of the user is. One
// on another directory would have to tell the holder what it lists.
pub(super) fn claim(id: &str) -> Result<File, TryLockError> {
    let opened = std::fs::create_dir_all(records()).and_then(|()| {
        let mut record = File::options();
        record.create(true).append(true).open(records().join(id))
    });
    let record = opened.map_err(TryLockError::Error)?;
    record.try_lock().map(|()| record)
}

/// Forget shell `id`, whose tab closed or whose shell ended.
pub(super) fn forget(id: &str) {
    let _ = std::fs::remove_file(records().join(id));
}

/// Every shell written down, in no order.
pub(super) fn recorded() -> Vec<Recorded> {
    let Ok(files) = std::fs::read_dir(records()) else {
        return Vec::new();
    };
    (files.flatten())
        .filter_map(|file| {
            let id = file.file_name().into_string().ok()?;
            let text = std::fs::read(file.path()).ok()?;
            let mut parts = text
                .split(|&b| b == 0)
                .map(|p| PathBuf::from(OsString::from_vec(p.to_vec())));
            let (root, dir) = (parts.next()?, parts.next()?);
            Some(Recorded { id, root, dir })
        })
        .collect()
}

/// The records the startup sweep forgets, those of a library no longer among the `recent` ones,
/// each with whether its shell is to be ended, being held with no terminal attached, as `listing`
/// has it. A shell attached somewhere keeps its record, and none goes while no library is recent,
/// as after a config deleted by hand. Paths compare as the recent list writes them, lossily.
pub(super) fn swept(
    listing: &str,
    recorded: &[Recorded],
    recent: &[PathBuf],
) -> Vec<(String, bool)> {
    if recent.is_empty() {
        return Vec::new();
    }
    let recent: Vec<String> = recent.iter().map(|p| p.display().to_string()).collect();
    let shells: Vec<serde_json::Value> = (listing.lines())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    (recorded.iter())
        .filter(|r| !recent.contains(&r.root.display().to_string()))
        .filter_map(|r| {
            let held = shells
                .iter()
                .find(|shell| shell["id"].as_str() == Some(&r.id));
            match held.map(|shell| shell["attached"] == true) {
                Some(true) => None,
                held => Some((r.id.clone(), held.is_some())),
            }
        })
        .collect()
}

/// End shell `id`, on a thread of its own so Close Tab never waits on the holder, or at once with
/// `wait`, as a window that is going does, the process perhaps with it.
pub(super) fn kill(id: &str, wait: bool) {
    let Some(cli) = cli() else {
        // Unheld, the shell ends with its tab's pty.
        return;
    };
    let mut command = Command::new(cli);
    command.args(["kill", id]).stdin(Stdio::null());
    let mut end = move || match command.status() {
        Ok(status) if !status.success() => tracing::warn!("Cannot end the shell: {status}"),
        Ok(_) => {}
        Err(e) => tracing::warn!("Cannot end the shell: {e}"),
    };
    match wait {
        true => end(),
        false => {
            let _ = std::thread::Builder::new()
                .name("violetear-kill".into())
                .spawn(end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A held shell is told where `violetear-cli` is twice, first on its `PATH` and again in
    /// `VIOLETEAR_CLI` for an rc file that builds `PATH` anew.
    #[test]
    fn a_shell_finds_violetear_cli_whatever_its_rc_file_does_to_path() {
        let cli = Path::new("/opt/violetear/violetear-cli");
        let lib = Path::new("/p/lib");
        let (argv, env, _) = command(Some(cli), "00000000000000b1", Some(lib), lib);
        assert_eq!(argv[..2], ["/opt/violetear/violetear-cli", "attach"]);
        assert!(env.contains(&"VIOLETEAR_CLI=/opt/violetear/violetear-cli".to_string()));
        assert!(
            env.iter()
                .any(|var| var.starts_with("PATH=/opt/violetear:"))
        );
    }

    /// The sweep ends the shells of a library no longer recent that no terminal shows, forgets
    /// those the holder lost, and leaves alone a recent library's and one attached somewhere.
    #[test]
    fn a_library_no_longer_recent_loses_its_shells() {
        let listing = [
            r#"{"id":"00000000000000b1","attached":false}"#,
            r#"{"id":"00000000000000b2","attached":true}"#,
            r#"{"id":"00000000000000b4","attached":false}"#,
        ]
        .join("\n");
        let at = |id: &str, root: &str| Recorded {
            id: id.into(),
            root: root.into(),
            dir: root.into(),
        };
        let recorded = [
            at("00000000000000b1", "/old"),
            at("00000000000000b2", "/old"),
            at("00000000000000b3", "/old"),
            at("00000000000000b4", "/recent"),
        ];
        assert_eq!(
            swept(&listing, &recorded, &["/recent".into()]),
            [
                ("00000000000000b1".to_string(), true),
                ("00000000000000b3".to_string(), false)
            ]
        );
        assert_eq!(swept(&listing, &recorded, &[]), []);
    }

    /// Closing a shell asks first only while a program runs in it.
    #[test]
    fn a_shell_says_what_runs_in_it() {
        let listing = [
            r#"{"id":"00000000000000b1","running":"vim notes.md"}"#,
            r#"{"id":"00000000000000b2","running":null}"#,
        ]
        .join("\n");
        let running = |id| running(&listing, id);
        assert_eq!(running("00000000000000b1").as_deref(), Some("vim notes.md"));
        assert_eq!(running("00000000000000b2"), None);
        assert_eq!(running("00000000000000b3"), None);
    }

    /// A library's shells come back oldest first, with their titles and whether a terminal shows
    /// them, and every other line stays out: another library's, a shell of no library and one
    /// attached by hand under its own name.
    #[test]
    fn a_library_takes_back_its_own_shells_in_order() {
        let listing = [
            r#"{"id":"00000000000000b2","owner":"/p/lib","started":20,"title":"vim"}"#,
            r#"{"id":"00000000000000b1","owner":"/p/lib","started":10,"title":"","attached":true}"#,
            r#"{"id":"00000000000000c1","owner":"/p/other","started":5,"title":""}"#,
            r#"{"id":"00000000000000c2","owner":"","started":5,"title":""}"#,
            r#"{"id":"demo","owner":"/p/lib","started":1,"title":""}"#,
            "not json",
        ]
        .join("\n");
        let held = held_of(&listing, Path::new("/p/lib"));
        let ids: Vec<&str> = held.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, ["00000000000000b1", "00000000000000b2"]);
        assert_eq!(held[1].title, "vim");
        assert!(held[0].attached && !held[1].attached);
    }
}
