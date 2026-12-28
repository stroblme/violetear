//! Try writing one setting on a real camera without the app: connect to the first Sony on USB, set
//! the setting named to a value among its choices, wait for the camera to report it and print how
//! long that took, then put the old value back the same way.
//!
//! `cargo run -p violetear-camera --example set -- <ISO|Shutter|Aperture|Exposure|Focus> [value]
//! [-v]`, as `set ISO 400`, where the value is written as the live example prints it or as its
//! raw number, and none takes the choice after the current one. `-v` dumps each container on
//! stderr.

use std::time::{Duration, Instant};
use violetear_camera::{Camera, Error, Form, SETTINGS, Value, find, label};

/// How long the camera is given to report a value, where the tab gives up after five seconds.
const WAIT: Duration = Duration::from_secs(10);

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let usage = "usage: set <ISO|Shutter|Aperture|Exposure|Focus> [value] [-v]";
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a != "-v").collect();
    if std::env::args().any(|a| a == "-v") {
        tracing_subscriber::fmt()
            .with_env_filter("violetear_camera=trace")
            .with_writer(std::io::stderr)
            .init();
    }
    let named = args.first().ok_or(usage)?;
    let (code, name) = (SETTINGS.iter())
        .find(|(_, name)| name.eq_ignore_ascii_case(named))
        .copied()
        .ok_or(usage)?;
    let found = find()?;
    let link = match found.first().ok_or("no Sony camera on USB")?.open() {
        Err(Error::Busy) => {
            return Err("GNOME mounted the camera: unmount it with `gio mount -u` on the gphoto2:// address `gio mount -l` lists, and run this again".into());
        }
        link => link?,
    };
    let mut camera = Camera::connect(Box::new(link))?;
    println!(
        "connected {} {}",
        camera.info.manufacturer, camera.info.model
    );
    camera.poll(Duration::ZERO)?;
    let prop = (camera.props().iter())
        .find(|p| p.code == code)
        .cloned()
        .ok_or(format!("the camera does not describe {name}"))?;
    let Form::Choices(choices) = &prop.form else {
        return Err(format!("the camera lists no choices for {name}").into());
    };
    if (prop.get_set, prop.enabled) != (1, 1) {
        return Err(format!("{name} is set on the camera only, in its present mode").into());
    }
    let old = prop.current.clone();
    let new = match args.get(1) {
        Some(asked) => (choices.iter())
            .find(|v| {
                label(code, v) == *asked || asked.parse().ok().map(Value::Int).as_ref() == Some(*v)
            })
            .cloned()
            .ok_or_else(|| {
                let listed: Vec<String> = (choices.iter())
                    .map(|v| format!("{} ({v:?})", label(code, v)))
                    .collect();
                format!(
                    "{asked} is not among {name}'s choices: {}",
                    listed.join(", ")
                )
            })?,
        None => {
            let at = choices
                .iter()
                .position(|v| *v == old)
                .map_or(0, |at| at + 1);
            choices[at % choices.len()].clone()
        }
    };
    if new == old {
        return Err(format!("{name} is {} already", label(code, &old)).into());
    }
    println!("{name}: {} to {}", label(code, &old), label(code, &new));
    let set = set_and_wait(&mut camera, code, &new);
    // Put back whatever came of the first.
    let back = set_and_wait(&mut camera, code, &old);
    camera.close()?;
    for (what, took) in [("set", set), ("put back", back)] {
        match took {
            Ok(took) => println!(
                "{what} in {:.0} ms, as the camera reported it",
                took.as_secs_f64() * 1000.0
            ),
            Err(e) => println!("{what}: {e}"),
        }
    }
    Ok(())
}

/// Ask the camera for `value` of setting `code` and read its settings until it reports it,
/// answering how long that took.
fn set_and_wait(camera: &mut Camera, code: u16, value: &Value) -> Result<Duration, Failure> {
    let asked = Instant::now();
    camera.set(code, value)?;
    while asked.elapsed() < WAIT {
        // Each poll reads the settings afresh.
        camera.poll(Duration::from_millis(20))?;
        if camera
            .props()
            .iter()
            .any(|p| p.code == code && p.current == *value)
        {
            return Ok(asked.elapsed());
        }
    }
    Err(format!(
        "the camera did not report {} within {} s",
        label(code, value),
        WAIT.as_secs()
    )
    .into())
}
