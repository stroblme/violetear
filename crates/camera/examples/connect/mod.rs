//! How the `wifi` and `card` examples reach a camera over Wi-Fi, as the Camera tab does: they read
//! its key and show the fingerprint, log in to the SSH server it runs with Access Authen. on,
//! forward a local port to its PTP/IP and connect. They ask on the terminal whether the fingerprint
//! matches the camera's and for the password, and answer ssh's prompt as violetear's askpass does.
//! With `--russh` they read the key and log in as the phone does, with no `ssh` program.

use std::io::Write;
use std::net::{SocketAddr, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::time::Instant;
use violetear_camera::{Forward, PtpIp, login, ssh};

pub type Failure = Box<dyn std::error::Error>;

/// The way to a camera, which can be gone more than once.
pub enum Way {
    /// A PTP/IP port forwarded by hand.
    Direct(SocketAddr),
    Login {
        host: String,
        user: String,
        key: String,
        password: String,
        /// Where the phone's login goes in place of the system's `ssh`.
        russh: Option<SocketAddr>,
        /// For ssh, after violetear's own.
        options: Vec<String>,
    },
}

/// The example's arguments, ssh's behind `--` and whether `--russh` was among the first. Ssh runs
/// the example again as its askpass, which the forward hands the password, and that run ends here.
pub fn args() -> (Vec<String>, Vec<String>, bool) {
    if let Some(answered) = ssh::answer() {
        std::process::exit(if answered { 0 } else { 1 });
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let options = match args.iter().position(|a| a == "--") {
        Some(at) => args.split_off(at).split_off(1),
        None => Vec::new(),
    };
    let given = args.len();
    args.retain(|a| a != "--russh");
    let russh = args.len() < given;
    (args, options, russh)
}

impl Way {
    /// The way `args` name, `--direct <host:port>` or `<camera address> <user>`, asking for what a
    /// login takes, or `None` for any other. With `russh` the address may be `host:port`.
    pub fn ask(args: &[String], options: Vec<String>, russh: bool) -> Result<Option<Way>, Failure> {
        let [first, second] = args else {
            return Ok(None);
        };
        if first == "--direct" {
            let addr = second.to_socket_addrs()?.next().ok_or("no such address")?;
            return Ok(Some(Way::Direct(addr)));
        }
        let russh = russh.then(|| login::address(first)).transpose()?;
        let key = match russh {
            Some(addr) => login::scan(addr).map_err(|e| unnamed(&e, &addr.ip().to_string()))?,
            None => ssh::scan(first).map_err(|e| unnamed(&e, first))?,
        };
        let fingerprint = ssh::fingerprint(&key).unwrap_or_default();
        println!("the camera's key has the fingerprint {fingerprint}");
        let trusted = typed(
            "type yes where it matches the one under Access Authen. Info on the camera: ",
            false,
        )?;
        if trusted != "yes" {
            return Err("the camera's key was not trusted".into());
        }
        Ok(Some(Way::Login {
            host: first.clone(),
            user: second.clone(),
            key,
            password: typed("password: ", true)?,
            russh,
            options,
        }))
    }

    /// Connect to the camera's PTP/IP.
    pub fn go(&self) -> Result<PtpIp, Failure> {
        let (mut asked, mut what) = (Instant::now(), "PTP/IP up");
        let link = match self {
            Way::Direct(addr) => PtpIp::connect(*addr, "violetear")?,
            Way::Login {
                user,
                key,
                password,
                russh: Some(addr),
                ..
            } => {
                what = "logged in through russh with PTP/IP up";
                login::connect(*addr, user, key, password, "violetear")?
            }
            Way::Login {
                host,
                user,
                key,
                password,
                options,
                ..
            } => {
                let askpass = std::env::current_exe()?;
                let up = Forward::open(host, user, key, password, &askpass, options)
                    .map_err(|e| unnamed(&e, host))?;
                println!(
                    "logged in and forwarded a port to the camera's PTP/IP in {:.1} s",
                    asked.elapsed().as_secs_f64()
                );
                asked = Instant::now();
                // The forward ends with the link.
                PtpIp::through(up, "violetear")?
            }
        };
        println!("{what} in {:.0} ms", asked.elapsed().as_secs_f64() * 1000.0);
        Ok(link)
    }
}

/// What `e` says without the camera's address `host`, so the output can be shown around.
fn unnamed(e: &violetear_camera::Error, host: &str) -> String {
    e.to_string().replace(host, "the camera")
}

/// A line typed on the terminal after `prompt`, not echoed where `secret`.
fn typed(prompt: &str, secret: bool) -> std::io::Result<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let stty = |arg: &str| {
        Command::new("stty")
            .arg(arg)
            .stdin(Stdio::inherit())
            .status()
    };
    if secret {
        stty("-echo")?;
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if secret {
        stty("echo")?;
        println!();
    }
    read?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}
