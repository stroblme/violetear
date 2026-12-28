//! Try a real camera without the app: connect to the first Sony on USB, say who it is and the
//! protocol it speaks, take one shot and write what arrives into a folder under the camera's names.
//!
//! `cargo run -p violetear-camera --example shoot -- <folder> [-v]`, where `-v` dumps each
//! container on stderr.

use std::path::Path;
use std::time::{Duration, Instant};
use violetear_camera::{Camera, Error, FOCUS_FOUND, find};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let folder = args.next().ok_or("usage: shoot <folder> [-v]")?;
    if args.next().as_deref() == Some("-v") {
        tracing_subscriber::fmt()
            .with_env_filter("violetear_camera=trace")
            .with_writer(std::io::stderr)
            .init();
    }
    // Made first, as a shot is gone from the camera's memory once it is read.
    std::fs::create_dir_all(&folder)?;
    let found = find()?;
    for camera in &found {
        let mode = match camera.remote {
            true => "PC Remote",
            false => "a product id libgphoto2 lists for no PC Remote mode",
        };
        println!("found {} at {} ({mode})", camera.name, camera.device());
    }
    let link = match found.first().ok_or("no Sony camera on USB")?.open() {
        Err(Error::Busy) => {
            return Err("GNOME mounted the camera: unmount it with `gio mount -u` on the gphoto2:// address `gio mount -l` lists, and run this again".into());
        }
        link => link?,
    };
    let mut camera = Camera::connect(Box::new(link))?;
    let info = &camera.info;
    println!(
        "connected {} {}, firmware {}",
        info.manufacturer, info.model, info.version
    );
    println!(
        "protocol {}.{:02}",
        camera.protocol / 100,
        camera.protocol % 100
    );
    let focused = camera.shoot()?;
    // The focus indication as the hold last read it, unverified on the a7C II: 2 or 6 for focus,
    // 3 for none found, 1 or 5 idle or searching.
    let indication = camera.props().iter().find(|p| p.code == FOCUS_FOUND);
    println!(
        "focus {}, indication {:?}",
        if focused { "found" } else { "not found" },
        indication.map(|p| &p.current)
    );
    // libgphoto2 waits 35 seconds, the longest exposure and the save after it, and a camera
    // without focus fires at once or not at all.
    let wait = if focused { 35 } else { 2 };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(wait) {
        if let Some(shot) = camera.poll(Duration::from_millis(250))?.pop() {
            for file in shot {
                let path = Path::new(&folder).join(&file.name);
                std::fs::write(&path, &file.bytes)?;
                println!("wrote {} ({} bytes)", path.display(), file.bytes.len());
            }
            camera.close()?;
            return Ok(());
        }
    }
    if !focused {
        camera.close()?;
        return Err("No focus, so the camera fired nothing".into());
    }
    Err("no shot came within 35 seconds".into())
}
