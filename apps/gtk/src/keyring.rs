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
