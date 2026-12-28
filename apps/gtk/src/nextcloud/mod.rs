//! Libraries on Nextcloud: a recent one opened with the app password the keyring keeps, and Add
//! Nextcloud Account…, a dialog that signs an account in through Nextcloud's Login Flow v2 and
//! picks one of its folders, a level at a time, as the library.
//!
//! The sign-in happens in the user's browser, so violetear never sees their password, only the app
//! password Nextcloud hands it, which goes into the keyring (`keyring.rs`), while the config keeps
//! the account's server, login and the folders opened. A server that refuses the password, as
//! once the app password is revoked, has the account signed in again.

mod dialog;

pub use dialog::ask;

use crate::keyring;
use crate::source::{Detached, Source, host_of};
use crate::window::Window;
use crate::work::off_thread;
use gtk::glib;
use std::rc::Rc;
use violetear_api::Error;
use violetear_core::config::{Config, NextcloudAccount};
use violetear_dav::{DavLibrary, login};

/// The WebDAV address of `account`'s files, ending in `/`.
fn files(account: &NextcloudAccount) -> String {
    login::files_url(&account.server, &account.user)
}

/// The folder the library at `address` is among the files at `files`, an account's WebDAV
/// address, `""` for all of them, and `None` for a library outside them.
fn folder_in(files: &str, address: &str) -> Option<String> {
    let address = format!("{}/", address.trim_end_matches('/'));
    let folder = address.strip_prefix(files)?;
    Some(folder.trim_end_matches('/').to_string())
}

/// The account whose files hold the library at `address`.
fn account_of(config: &Config, address: &str) -> Option<NextcloudAccount> {
    (config.nextcloud.iter())
        .find(|account| folder_in(&files(account), address).is_some())
        .cloned()
}

/// Keep `account` among the config's accounts, and `folder` among its folders where it is one.
fn remember(config: &mut Config, account: &NextcloudAccount, folder: Option<&str>) {
    let same = |a: &NextcloudAccount| a.server == account.server && a.login == account.login;
    if !config.nextcloud.iter().any(same) {
        config.nextcloud.push(NextcloudAccount {
            folders: Vec::new(),
            ..account.clone()
        });
    }
    let kept = config.nextcloud.iter_mut().find(|a| same(a));
    if let (Some(kept), Some(folder)) = (kept, folder) {
        kept.user.clone_from(&account.user);
        if !kept.folders.iter().any(|f| f == folder) {
            kept.folders.push(folder.to_string());
        }
    }
}

/// Open the Nextcloud folder at `address`, one of the recent libraries, with the app password the
/// keyring keeps for its account, or sign the account in again where it keeps none.
pub fn open(window: &Rc<Window>, address: &str) {
    let account = account_of(&window.shell.config.borrow(), address);
    let Some(account) = account else {
        window.toast("Cannot open this Nextcloud folder: not signed in");
        return ask(window, None, Some(address));
    };
    let (leaving, address) = (address, address.to_string());
    window.leave_for(leaving, move |window| {
        let (window, account, address) = (window.clone(), account.clone(), address.clone());
        let connecting = window.connecting_to(&address);
        glib::spawn_future_local(async move {
            let _connecting = connecting;
            let password = match keyring::lookup(&account.server, &account.login).await {
                Ok(Some(password)) => password,
                Ok(None) => return ask(&window, Some(&account.server), Some(&address)),
                Err(e) => {
                    window.toast(&format!(
                        "Cannot read the app password from the keyring: {e}"
                    ));
                    return ask(&window, Some(&account.server), Some(&address));
                }
            };
            window.toast(&format!("Connecting to {}…", host_of(&account.server)));
            match open_on(&window, account.clone(), &address, password).await {
                Ok(()) => {}
                Err(Error::Login(_)) => ask(&window, Some(&account.server), Some(&address)),
                Err(e) => window.toast(&format!("Cannot open this Nextcloud folder: {e}")),
            }
        });
    });
}

/// Open the folder at `address` of `account` as the window's library on a worker.
async fn open_on(
    window: &Rc<Window>,
    account: NextcloudAccount,
    address: &str,
    password: String,
) -> Result<(), Error> {
    // The operation bar from the connection on, which the opening's own wait takes over.
    let _connecting = window.busy.start();
    let (url, login) = (address.to_string(), account.login.clone());
    let opened = off_thread("nextcloud", move || {
        DavLibrary::open(&url, &login, &password)
    })
    .await;
    let (library, events) =
        opened.unwrap_or_else(|| Err(Error::Remote("its worker stopped".to_string())))?;
    let folder = folder_in(&files(&account), address).unwrap_or_default();
    window
        .shell
        .update(|c| remember(c, &account, Some(&folder)));
    window.show_source(Source::Dav(Detached::new(library)), events);
    Ok(())
}

/// Remove `account`, its app password from the keyring and its folders from the recent libraries.
fn forget(window: &Rc<Window>, account: &NextcloudAccount) {
    let prefix = files(account);
    window.shell.update(|c| {
        c.nextcloud
            .retain(|a| a.server != account.server || a.login != account.login);
        let gone: Vec<_> = (c.recent_libraries.iter())
            .filter(|p| folder_in(&prefix, &p.display().to_string()).is_some())
            .cloned()
            .collect();
        for library in gone {
            c.forget_library(&library);
        }
    });
    let (window, account) = (Rc::downgrade(window), account.clone());
    glib::spawn_future_local(async move {
        if let Err(e) = keyring::forget(&account.server, &account.login).await
            && let Some(window) = window.upgrade()
        {
            window.toast(&format!(
                "Cannot remove the app password from the keyring: {e}"
            ));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_belongs_to_the_account_whose_files_hold_it() {
        let me = NextcloudAccount {
            server: "https://cloud.example".to_string(),
            login: "me@example.org".to_string(),
            user: "me".to_string(),
            folders: Vec::new(),
        };
        let mut config = Config::default();
        remember(&mut config, &me, Some("Photos"));
        remember(&mut config, &me, Some("Photos"));
        assert_eq!(config.nextcloud.len(), 1);
        assert_eq!(config.nextcloud[0].folders, ["Photos"]);
        let photos = "https://cloud.example/remote.php/dav/files/me/Photos";
        assert_eq!(
            account_of(&config, photos).map(|a| a.user),
            Some("me".to_string())
        );
        let whole = "https://cloud.example/remote.php/dav/files/me";
        assert!(account_of(&config, whole).is_some());
        assert!(account_of(&config, "https://cloud.example/remote.php/dav/files/you").is_none());
    }
}
