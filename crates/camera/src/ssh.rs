//! The way in to a Sony body's PTP/IP over the network with Access Authen. on, where the camera
//! runs an SSH server that takes the user and password its Access Authen. Info shows by
//! keyboard-interactive login and forwards a port to its PTP/IP, as sony-alpha-python found on an
//! FX30. It goes through the system `ssh`, as a remote library does, whose prompts, the password
//! and whether to trust the camera's key, come on the terminal or through an askpass program.

use crate::ptpip::PORT;
use crate::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A local port forwarded to the camera's PTP/IP by an ssh master in the background, which ends
/// as this is dropped.
pub struct Forward {
    /// The local port, on 127.0.0.1.
    pub port: u16,
    host: String,
    /// The master's control socket.
    socket: PathBuf,
}

impl Forward {
    /// Log in to the camera at `host` as `user` and forward a free local port to its PTP/IP, with
    /// `options` for ssh after colibri's own. ssh asks for the password, and whether to trust a
    /// key it does not know, through `askpass` where given and otherwise on the terminal, and
    /// this answers once the port is forwarded, as `-f` puts ssh in the background only then.
    pub fn open(
        host: &str,
        user: &str,
        askpass: Option<&Path>,
        options: &[String],
    ) -> Result<Forward> {
        // ssh would read either as one of its options.
        if host.starts_with('-') || user.starts_with('-') {
            return Err(Error::Link(
                "a host or a user cannot begin with a dash".into(),
            ));
        }
        let free = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0));
        let port = (free.and_then(|l| l.local_addr())).map_err(|e| Error::Link(e.to_string()))?;
        let port = port.port();
        let socket = std::env::temp_dir().join(format!("colibri-camera-{port}.ssh"));
        let mut ssh = Command::new("ssh");
        ssh.args(["-f", "-N", "-M", "-S"])
            .arg(&socket)
            .args(["-o", "ExitOnForwardFailure=yes"])
            .args(["-L", &format!("127.0.0.1:{port}:localhost:{PORT}")])
            // As the FX30 took it.
            .args(["-c", "aes128-ctr", "-o", "PubkeyAuthentication=no"])
            .args([
                "-o",
                "PreferredAuthentications=keyboard-interactive,password",
            ])
            .args(["-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10"])
            .args(options)
            .args(["-l", user, "--", host])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if let Some(program) = askpass {
            ssh.env("SSH_ASKPASS", program)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("COLIBRI_ASKPASS", "1");
        }
        // What ssh says goes to stderr as it is, since a master in the background with `-v` keeps
        // it open and a pipe read to its end would wait for the master.
        let status = ssh
            .status()
            .map_err(|e| Error::Link(format!("cannot run ssh: {e}")))?;
        if !status.success() {
            return Err(Error::Link(format!(
                "ssh could not log in to the camera at {host} or forward its PTP/IP ({status})"
            )));
        }
        Ok(Forward {
            port,
            host: host.to_string(),
            socket,
        })
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        let _ = Command::new("ssh")
            .arg("-S")
            .arg(&self.socket)
            .args(["-O", "exit", "--", &self.host])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}
