//! The Nextcloud app passwords, in the keyring and never in the config, through oo7, a Secret
//! Service client in pure Rust that goes through the secret portal inside a Flatpak.
//!
//! Each password is an item named by violetear's id, the server and the login, so removing an
//! account removes exactly its own. It is asked only as a Nextcloud folder opens or an account
//! signs in, and a call with no Secret Service to answer fails with why, as under the drills'
//! private bus.
//!
//! A camera remembered for Wi-Fi keeps its password the same way (user decision 2026-12-19), its
//! address standing for the server and its user for the login, asked as the camera is picked in
//! Connect over Wi-Fi… or remembered, and removed with it there or in Preferences.
//!
//! The one password a camera logs in to FTP Transfer with is kept the same way (user decision
//! 2026-12-24), `FTP Transfer` standing for the server, asked as that first goes on.
//!
//! A locked keyring is unlocked only where a press just asked for a camera's password
//! ([`unlock`]), so nothing prompts as violetear starts.

/// What each item is filed under beside the account, so violetear finds only its own.
const APPLICATION: &str = "io.github.stroblme.Violetear";

fn attributes<'a>(server: &'a str, login: &'a str) -> [(&'static str, &'a str); 3] {
    [
        ("application", APPLICATION),
        ("server", server),
        ("login", login),
    ]
}

/// Keep `password`, the app password of `login` on `server`, in place of one kept before.
pub async fn store(server: &str, login: &str, password: &str) -> Result<(), String> {
    let keyring = oo7::Keyring::new().await.map_err(|e| e.to_string())?;
    let label = format!("Violetear: {login} on {server}");
    (keyring.create_item(&label, &attributes(server, login), password, true))
        .await
        .map_err(|e| e.to_string())
}

/// Have the desktop ask to unlock the keyring where it is locked, and wait for the answer. One that
/// stays locked, or is not there, says so to whoever asks it for a password next.
pub async fn unlock() {
    let unlocked = async { oo7::Keyring::new().await?.unlock().await };
    if let Err(e) = unlocked.await {
        tracing::info!("the keyring stays locked: {e}");
    }
}

/// The app password of `login` on `server`, `None` where none is kept.
pub async fn lookup(server: &str, login: &str) -> Result<Option<String>, String> {
    let keyring = oo7::Keyring::new().await.map_err(|e| e.to_string())?;
    let items =
        (keyring.search_items(&attributes(server, login)).await).map_err(|e| e.to_string())?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let secret = item.secret().await.map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(secret.as_bytes()).map_err(|e| e.to_string())?;
    Ok(Some(text.to_string()))
}

/// Remove the app password of `login` on `server`.
pub async fn forget(server: &str, login: &str) -> Result<(), String> {
    let keyring = oo7::Keyring::new().await.map_err(|e| e.to_string())?;
    (keyring.delete(&attributes(server, login)).await).map_err(|e| e.to_string())
}

/// Start a `gnome-keyring-daemon` on the session bus for a test or a drill, its one keyring made in
/// `dir` and unlocked, answering `false` where the daemon is not installed. It ends with the bus.
///
/// It panics before anything is kept unless the bus is a private one below `/tmp`, where a user's
/// own lies in their `XDG_RUNTIME_DIR`, and the daemon it started is who answers for the Secret
/// Service there, so neither a test nor a drill reaches the user's keyring.
#[cfg(any(test, feature = "bench"))]
pub fn scratch(dir: &std::path::Path) -> bool {
    use gtk::{gio, prelude::*};
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    assert!(
        address.starts_with("unix:path=/tmp/"),
        "{address:?} is no private session bus"
    );
    let dirs = [
        "HOME",
        "XDG_RUNTIME_DIR",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
    ];
    let started = Command::new("gnome-keyring-daemon")
        .args(["--foreground", "--unlock", "--components=secrets"])
        .arg("--control-directory")
        .arg(dir)
        .envs(dirs.map(|name| (name, dir)))
        .env_remove("GNOME_KEYRING_CONTROL")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    let mut daemon = match started {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        started => started.expect("gnome-keyring-daemon starts"),
    };
    let password = daemon.stdin.take().expect("its input is piped");
    { password }.write_all(b"scratch").unwrap();
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    let owner = loop {
        let asked = bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&("org.freedesktop.secrets",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        );
        match asked {
            Ok(owner) => break owner.child_value(0).get::<u32>(),
            Err(e) => assert!(Instant::now() < until, "no keyring came up in 30 s: {e}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(owner, Some(daemon.id()), "another keyring is on this bus");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// What tells the test it runs on the private bus, naming the folder for its keyring.
    const DIR: &str = "VIOLETEAR_TEST_KEYRING";

    /// A password is kept, replaced, found and forgotten without another account's being touched, in
    /// the real daemon. The test runs itself again on a private bus for that, and is skipped where
    /// the daemon is not installed.
    #[test]
    fn a_password_is_kept_replaced_and_forgotten_alone() {
        let Some(dir) = std::env::var_os(DIR) else {
            return on_a_private_bus();
        };
        assert!(scratch(dir.as_ref()));
        gtk::glib::MainContext::new().block_on(async {
            let (cloud, other) = ("https://cloud.example", "https://other.example");
            let kept = |text: &str| Ok(Some(text.to_string()));
            assert_eq!(lookup(cloud, "me").await, Ok(None));
            for (server, login, password) in [
                (cloud, "me", "revoked"),
                (cloud, "me", "päss word"),
                (cloud, "you", "yours"),
                (other, "me", "another"),
            ] {
                store(server, login, password).await.unwrap();
            }
            unlock().await;
            assert_eq!(lookup(cloud, "me").await, kept("päss word"));
            forget(cloud, "me").await.unwrap();
            assert_eq!(lookup(cloud, "me").await, Ok(None));
            assert_eq!(lookup(cloud, "you").await, kept("yours"));
            assert_eq!(lookup(other, "me").await, kept("another"));
        });
    }

    fn on_a_private_bus() {
        let version = Command::new("gnome-keyring-daemon")
            .arg("--version")
            .output();
        if version.is_err() {
            return eprintln!("skipped: gnome-keyring-daemon is not installed");
        }
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let ran = Command::new("timeout")
            .args(["60", "dbus-run-session", "--config-file"])
            .arg(format!("{root}/build-aux/headless-bus.conf"))
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--nocapture", "--exact"])
            .arg("keyring::tests::a_password_is_kept_replaced_and_forgotten_alone")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env("XDG_RUNTIME_DIR", dir.path())
            .env(DIR, dir.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success() && said.contains("1 passed"),
            "{} after 60 s at most: {said}{}",
            ran.status,
            String::from_utf8_lossy(&ran.stderr)
        );
    }
}
