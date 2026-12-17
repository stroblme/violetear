//! Try a real camera without the app: connect to the first Sony on USB, say who it is and the
//! protocol it speaks, take one shot and write what arrives into a folder under the camera's names.
//!
//! `cargo run -p colibri-camera --example shoot -- <folder> [-v]`, where `-v` dumps each container
//! on stderr.

use colibri_camera::{Camera, Error, find};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let folder = args.next().ok_or("usage: shoot <folder> [-v]")?;
    if args.next().as_deref() == Some("-v") {
        tracing_subscriber::fmt()
            .with_env_filter("colibri_camera=trace")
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
    camera.shoot()?;
    // libgphoto2 waits 35 seconds, the longest exposure and the save after it.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(35) {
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
    Err("no shot came within 35 seconds, as one without focus never fires".into())
}
