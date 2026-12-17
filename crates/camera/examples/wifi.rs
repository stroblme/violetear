//! Try PC Remote over Wi-Fi without the app, the go or no-go of controlling the camera over the
//! network: log in to the SSH server the camera runs with Access Authen. on, forward a local port
//! to its PTP/IP, connect, say who it is and the protocol it speaks, read its settings and fetch
//! one live-view frame.
//!
//! `cargo run -p colibri-camera --example wifi -- <camera address> <user> [--askpass <program>]
//! [-v] [-- <ssh options>…]`, with the address, user and password the camera's Access Authen.
//! Info shows, ssh asking for the password and whether to trust the camera's key on the terminal
//! unless an askpass program (the colibri binary) is named. `wifi --direct <host:port>` connects
//! to a PTP/IP port forwarded by hand instead. `-v` dumps each container on stderr.

use colibri_camera::{Camera, Forward, PtpIp, SETTINGS, label};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let usage = "usage: wifi <camera address> <user> [--askpass <program>] [-v] [-- <ssh options>…]\n       wifi --direct <host:port> [-v]";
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
    let askpass = match args.iter().position(|a| a == "--askpass") {
        Some(at) if at + 1 < args.len() => Some(PathBuf::from(
            args.drain(at..at + 2).nth(1).unwrap_or_default(),
        )),
        Some(_) => return Err(usage.into()),
        None => None,
    };
    // Held until the end, as dropping it ends the forward.
    let mut forward = None;
    let addr: SocketAddr = match &args[..] {
        [direct, to] if direct == "--direct" => {
            to.to_socket_addrs()?.next().ok_or("no such address")?
        }
        [host, user] => {
            println!(
                "logging in to {host} as {user}: compare the key's fingerprint ssh shows with the one under Access Authen. Info on the camera"
            );
            let opened = Instant::now();
            let up = Forward::open(host, user, askpass.as_deref(), &options)?;
            println!(
                "forwarded 127.0.0.1:{} to the camera's PTP/IP in {:.1} s",
                up.port,
                opened.elapsed().as_secs_f64()
            );
            let addr = SocketAddr::from(([127, 0, 0, 1], up.port));
            forward = Some(up);
            addr
        }
        _ => return Err(usage.into()),
    };
    let asked = Instant::now();
    let link = PtpIp::connect(addr, "colibri")?;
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
        if let Some(jpeg) = camera.frame()? {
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
    drop(forward);
    Ok(())
}
