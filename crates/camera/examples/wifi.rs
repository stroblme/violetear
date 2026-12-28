//! Try PC Remote over Wi-Fi as the Camera tab connects it, without the app: read the camera's key
//! and show its fingerprint, log in to the SSH server the camera runs with Access Authen. on,
//! forward a local port to its PTP/IP, connect, say who it is and the protocol it speaks, read its
//! settings and fetch one live-view frame.
//!
//! `cargo run -p violetear-camera --example wifi -- <camera address> <user> [-v] [-- <ssh
//! options>…]`, with the address and user the camera's Access Authen. Info shows. It asks on the
//! terminal whether the fingerprint matches the camera's and for the password, and answers ssh's
//! prompt itself as violetear's askpass does. `wifi --russh <camera address> <user>` logs in as the
//! phone does, with no `ssh` program, and takes the address as `host:port` too. `wifi --direct
//! <host:port>` connects to a PTP/IP port forwarded by hand instead. `-v` dumps each container on
//! stderr.

use connect::{Failure, Way};
use std::time::{Duration, Instant};
use violetear_camera::{Camera, Frame, SETTINGS, label};

mod connect;

fn main() -> Result<(), Failure> {
    let (mut args, options, russh) = connect::args();
    let usage = "usage: wifi <camera address> <user> [-v] [-- <ssh options>…]\n       wifi --russh <camera address>[:port] <user> [-v]\n       wifi --direct <host:port> [-v]";
    if let Some(at) = args.iter().position(|a| a == "-v") {
        args.remove(at);
        tracing_subscriber::fmt()
            .with_env_filter("violetear_camera=trace")
            .with_writer(std::io::stderr)
            .init();
    }
    let link = Way::ask(&args, options, russh)?.ok_or(usage)?.go()?;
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
