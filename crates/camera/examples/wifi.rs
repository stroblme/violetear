//! Try PC Remote over Wi-Fi as the Camera tab connects it, without the app: read the camera's key
//! and show its fingerprint, log in to the SSH server the camera runs with Access Authen. on,
//! forward a local port to its PTP/IP, connect, say who it is and the protocol it speaks, read its
//! settings and fetch one live-view frame.
//!
//! `cargo run -p colibri-camera --example wifi -- <camera address> <user> [-v] [-- <ssh
//! options>…]`, with the address and user the camera's Access Authen. Info shows. It asks on the
//! terminal whether the fingerprint matches the camera's and for the password, and answers ssh's
//! prompt itself as colibri's askpass does. `wifi --direct <host:port>` connects to a PTP/IP port
//! forwarded by hand instead. `-v` dumps each container on stderr.

use colibri_camera::{Camera, Forward, Frame, PtpIp, SETTINGS, label, ssh};
use std::io::Write;
use std::net::ToSocketAddrs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ssh runs this example again as its askpass, which the forward hands the password.
    if let Some(answered) = ssh::answer() {
        std::process::exit(if answered { 0 } else { 1 });
    }
    let usage = "usage: wifi <camera address> <user> [-v] [-- <ssh options>…]\n       wifi --direct <host:port> [-v]";
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let options = match args.iter().position(|a| a == "--") {
        Some(at) => args.split_off(at).split_off(1),
        None => Vec::new(),
    };
    if let Some(at) = args.iter().position(|a| a == "-v") {
        args.remove(at);
        tracing_subscriber::fmt()
            .with_env_filter("colibri_camera=trace")
            .with_writer(std::io::stderr)
            .init();
    }
    let asked;
    let link = match &args[..] {
        [direct, to] if direct == "--direct" => {
            let addr = to.to_socket_addrs()?.next().ok_or("no such address")?;
            asked = Instant::now();
            PtpIp::connect(addr, "colibri")?
        }
        [host, user] => {
            let key = ssh::scan(host)?;
            let fingerprint = ssh::fingerprint(&key).unwrap_or_default();
            println!("the camera's key has the fingerprint {fingerprint}");
            let trusted = typed(
                "type yes where it matches the one under Access Authen. Info on the camera: ",
                false,
            )?;
            if trusted != "yes" {
                return Err("the camera's key was not trusted".into());
            }
            let password = typed("password: ", true)?;
            let opened = Instant::now();
            let askpass = std::env::current_exe()?;
            let up = Forward::open(host, user, &key, &password, &askpass, &options)?;
            println!(
                "forwarded 127.0.0.1:{} to the camera's PTP/IP in {:.1} s",
                up.port,
                opened.elapsed().as_secs_f64()
            );
            asked = Instant::now();
            // The forward ends with the link.
            PtpIp::through(up, "colibri")?
        }
        _ => return Err(usage.into()),
    };
    println!(
        "PTP/IP up in {:.0} ms",
        asked.elapsed().as_secs_f64() * 1000.0
    );
    let mut camera = Camera::connect(Box::new(link))?;
    let info = &camera.info;
    println!(
        "connected {} {}, firmware {}, protocol {}.{:02}",
        info.manufacturer,
        info.model,
        info.version,
        camera.protocol / 100,
        camera.protocol % 100
    );
    let asked = Instant::now();
    camera.poll(Duration::ZERO)?;
    println!(
        "read {} settings in {:.1} ms",
        camera.props().len(),
        asked.elapsed().as_secs_f64() * 1000.0
    );
    for (code, name) in SETTINGS {
        match camera.props().iter().find(|p| p.code == code) {
            Some(prop) => println!("{name}: {}", label(code, &prop.current)),
            None => println!("{name}: not described"),
        }
    }
    let asked = Instant::now();
    while asked.elapsed() < Duration::from_secs(3) {
        if let Some(Frame { jpeg, .. }) = camera.frame()? {
            println!(
                "a live-view frame of {} bytes in {:.0} ms",
                jpeg.len(),
                asked.elapsed().as_secs_f64() * 1000.0
            );
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    camera.close()?;
    Ok(())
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
