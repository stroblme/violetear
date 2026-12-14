//! Nextcloud's Login Flow v2, which hands colibri an app password of its own once the user has
//! signed in through their browser, so colibri never sees their password.
//!
//! [`start`] asks the server where to sign in and where to poll, and [`Flow::poll`] asks whether
//! the user has signed in yet, which Nextcloud answers with the server's address, the login name
//! and an app password named after colibri's user agent. A login name may be an email address
//! while the files lie under the user's id, so the id is asked for with the new password before
//! the account is answered.

use base64::Engine as _;
use colibri_api::{Error, Result};
use serde::Deserialize;
use ureq::Body;
use ureq::http::Response;

use crate::http::{Server, agent};

/// What Nextcloud names the app password after, in the user's list of devices and sessions.
const USER_AGENT: &str = "Colibri";

/// A sign-in under way, valid for 20 minutes on Nextcloud's side.
#[derive(Debug, Clone)]
pub struct Flow {
    /// Where the user signs in, opened in their browser.
    pub login: String,
    /// Where to poll, and the token that names this flow there.
    endpoint: String,
    token: String,
}

/// An account signed in through the flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The server's address without a trailing slash, as `https://cloud.example` or
    /// `https://example.org/nextcloud`.
    pub server: String,
    /// The login name the app password goes with.
    pub login: String,
    /// The user's id, which names the folder of their files.
    pub user: String,
    pub password: String,
}

impl Account {
    /// The WebDAV address of the account's files.
    pub fn files(&self) -> String {
        files_url(&self.server, &self.user)
    }
}

/// The WebDAV address of the files of the user whose id is `user` on `server`, ending in `/`.
pub fn files_url(server: &str, user: &str) -> String {
    format!("{server}/remote.php/dav/files/{user}/")
}

/// The address of a server as a user types it: `cloud.example` taken as
/// `https://cloud.example`, without a trailing slash, and refused where it would not do for
/// WebDAV, as an `http://` address of another machine.
pub fn server_address(typed: &str) -> Result<String> {
    let typed = typed.trim().trim_end_matches('/');
    let address = match typed.contains("://") {
        true => typed.to_string(),
        false => format!("https://{typed}"),
    };
    // Its checks of the scheme, the host and a plain login over http, and nothing asked yet.
    Server::new(&address, "", "")?;
    Ok(address)
}

#[derive(Deserialize)]
struct Started {
    poll: Poll,
    login: String,
}

#[derive(Deserialize)]
struct Poll {
    token: String,
    endpoint: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Granted {
    server: String,
    login_name: String,
    app_password: String,
}

/// Start a sign-in at `server`, an address [`server_address`] gave.
pub fn start(server: &str) -> Result<Flow> {
    let url = format!("{server}/index.php/login/v2");
    let response = (agent().post(&url).header("User-Agent", USER_AGENT))
        .send_empty()
        .map_err(|e| lost(server, e))?;
    // Any other server answers no flow, whether it says not found, not allowed or no login.
    let started: Started = match response.status().as_u16() {
        200 => json(server, response)?,
        status => {
            return Err(Error::Refused(format!(
                "{server} offers no Nextcloud sign-in, as it answered {status}"
            )));
        }
    };
    // A server answers its own addresses, so another's would hand the password elsewhere.
    for named in [&started.login, &started.poll.endpoint] {
        if origin(named) != origin(server) {
            return Err(Error::Refused(format!(
                "{server} asks to sign in at {named}, which is another server"
            )));
        }
    }
    Ok(Flow {
        login: started.login,
        endpoint: started.poll.endpoint,
        token: started.poll.token,
    })
}

impl Flow {
    /// The account once the user has signed in, `None` while they have not yet.
    pub fn poll(&self) -> Result<Option<Account>> {
        let response = (agent()
            .post(&self.endpoint)
            .header("User-Agent", USER_AGENT))
        .send_form([("token", self.token.as_str())])
        .map_err(|e| lost(&self.endpoint, e))?;
        let granted: Granted = match response.status().as_u16() {
            200 => json(&self.endpoint, response)?,
            404 => return Ok(None),
            status => return Err(answered(&self.endpoint, status)),
        };
        let server = granted.server.trim_end_matches('/').to_string();
        if origin(&server) != origin(&self.endpoint) {
            return Err(Error::Refused(format!(
                "the sign-in names {server}, which is another server"
            )));
        }
        let user = user_id(&server, &granted.login_name, &granted.app_password)?;
        Ok(Some(Account {
            server,
            login: granted.login_name,
            user,
            password: granted.app_password,
        }))
    }
}

/// The id of the user who logs in as `login`, from Nextcloud's OCS API.
fn user_id(server: &str, login: &str, password: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Ocs {
        ocs: Data,
    }
    #[derive(Deserialize)]
    struct Data {
        data: User,
    }
    #[derive(Deserialize)]
    struct User {
        id: String,
    }
    let url = format!("{server}/ocs/v2.php/cloud/user?format=json");
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{login}:{password}"));
    let response = (agent().get(&url))
        .header("Authorization", format!("Basic {basic}"))
        .header("OCS-APIRequest", "true")
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| lost(server, e))?;
    match response.status().as_u16() {
        200 => Ok(json::<Ocs>(server, response)?.ocs.data.id),
        401 => Err(Error::Login(format!(
            "{server} refused the new app password"
        ))),
        status => Err(answered(server, status)),
    }
}

/// The scheme, host and port of `url`, which two addresses of one server share.
fn origin(url: &str) -> &str {
    let after = url.find("://").map_or(0, |at| at + 3);
    let end = url[after..].find('/').map_or(url.len(), |at| after + at);
    &url[..end]
}

fn json<T: serde::de::DeserializeOwned>(from: &str, mut response: Response<Body>) -> Result<T> {
    let text = (response.body_mut().read_to_string()).map_err(|e| lost(from, e))?;
    serde_json::from_str(&text)
        .map_err(|e| Error::Protocol(format!("{from} answered something unreadable: {e}")))
}

fn lost(at: &str, e: impl std::fmt::Display) -> Error {
    Error::Lost(format!("{at}: {e}"))
}

fn answered(at: &str, status: u16) -> Error {
    Error::Remote(format!("{at} answered {status}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::Dav;

    #[test]
    fn an_address_is_taken_as_typed_or_on_https() {
        assert_eq!(
            server_address(" cloud.example/ ").unwrap(),
            "https://cloud.example"
        );
        assert_eq!(
            server_address("https://example.org/nextcloud").unwrap(),
            "https://example.org/nextcloud"
        );
        assert!(server_address("http://127.0.0.1:8080").is_ok());
        assert!(matches!(
            server_address("http://cloud.example"),
            Err(Error::Refused(_))
        ));
        assert_eq!(
            origin("https://a.example:8443/x/y"),
            "https://a.example:8443"
        );
        assert_eq!(origin("https://a.example"), "https://a.example");
    }

    /// A sign-in polled before the user has signed in finds nobody, and after it the account,
    /// whose files lie under the user's id although its login name is an email address. Its
    /// folders then list one level at a time.
    #[test]
    fn a_sign_in_yields_an_app_password_and_the_folders_it_reaches() {
        let scratch = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(scratch.path().join("Photos/2026")).unwrap();
        std::fs::create_dir_all(scratch.path().join("Documents")).unwrap();
        std::fs::create_dir_all(scratch.path().join(".hidden")).unwrap();
        std::fs::write(scratch.path().join("notes.txt"), b"").unwrap();
        let dav = Dav::start(scratch.path(), true);
        let flow = start(&dav.origin).unwrap();
        assert!(flow.login.starts_with(&dav.origin));
        assert_eq!(flow.poll().unwrap(), None);
        let account = flow.poll().unwrap().unwrap();
        assert_eq!(
            (account.login.as_str(), account.user.as_str()),
            ("test@example.org", "test")
        );
        assert_eq!(account.files(), dav.url);
        let folders = crate::list_folders(&account.files(), &account.login, &account.password);
        assert_eq!(folders.unwrap(), ["Documents", "Photos"]);
        let below = crate::list_folders(
            &format!("{}Photos", account.files()),
            &account.login,
            &account.password,
        );
        assert_eq!(below.unwrap(), ["2026"]);
        let refused = crate::list_folders(&account.files(), &account.login, "wrong");
        assert!(matches!(refused, Err(Error::Login(_))), "{refused:?}");
        // A plain WebDAV server offers no sign-in.
        let plain = Dav::start(scratch.path(), false);
        assert!(matches!(start(&plain.origin), Err(Error::Refused(_))));
    }
}
