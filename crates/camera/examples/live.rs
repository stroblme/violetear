//! Try a real camera's live view and settings without the app: connect to the first Sony on USB,
//! print its ISO, shutter speed, aperture, exposure compensation and focus mode with their
//! choices, and write a few live-view frames into a folder with the rate they came at.
//!
//! `cargo run -p violetear-camera --example live -- <folder> [frames] [-v]`, 30 frames unless
//! given, where `-v` dumps each container on stderr.

use std::path::Path;
use std::time::{Duration, Instant};
use violetear_camera::{Camera, Error, Form, Frame, SETTINGS, find, label};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let folder = args.first().ok_or("usage: live <folder> [frames] [-v]")?;
    let count: usize = match args.get(1).filter(|a| *a != "-v") {
        Some(n) => n.parse()?,
        None => 30,
    };
    if args.iter().any(|a| a == "-v") {
        tracing_subscriber::fmt()
            .with_env_filter("violetear_camera=trace")
            .with_writer(std::io::stderr)
            .init();
    }
    std::fs::create_dir_all(folder)?;
    let found = find()?;
    let link = match found.first().ok_or("no Sony camera on USB")?.open() {
        Err(Error::Busy) => {
            return Err("GNOME mounted the camera: unmount it with `gio mount -u` on the gphoto2:// address `gio mount -l` lists, and run this again".into());
        }
        link => link?,
    };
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
    // A poll reads the settings, which the app does before each live-view frame.
    let asked = Instant::now();
    camera.poll(Duration::ZERO)?;
    println!(
        "read the settings in {:.1} ms",
        asked.elapsed().as_secs_f64() * 1000.0
    );
    for (code, name) in SETTINGS {
        let Some(prop) = camera.props().iter().find(|p| p.code == code) else {
            println!("{name}: not described");
            continue;
        };
        let choices = match &prop.form {
            Form::Choices(values) => (values.iter())
                .map(|v| label(code, v))
                .collect::<Vec<_>>()
                .join(", "),
            Form::Range { .. } => "a range".into(),
            Form::None => "none".into(),
        };
        let shown_only = match (prop.get_set, prop.enabled) {
            (1, 1) => "",
            _ => ", set on the camera only",
        };
        println!(
            "{name}: {} ({:?}){shown_only}\n  choices: {choices}",
            label(code, &prop.current),
            prop.current
        );
    }
    let (start, mut frames, mut not_ready) = (Instant::now(), 0, 0);
    while frames < count && start.elapsed() < Duration::from_secs(30) {
        match camera.frame()? {
            Some(Frame { jpeg, .. }) => {
                let path = Path::new(folder).join(format!("live-{frames:03}.jpg"));
                std::fs::write(&path, &jpeg)?;
                if frames == 0 {
                    println!("wrote {} ({} bytes)", path.display(), jpeg.len());
                }
                frames += 1;
            }
            None => {
                not_ready += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "{frames} frames in {secs:.2} s, {:.1} a second, with {not_ready} answers of no frame ready",
        frames as f64 / secs
    );
    camera.close()?;
    Ok(())
}
