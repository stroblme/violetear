//! What the tests of colibri-api, colibri-dav and colibri-cli share, behind the `test-support`
//! feature their dev-dependencies turn on, so a shipped build leaves it out.

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::Event;

/// The generated library in `library`, which has to be inside `/tmp`: a copy of the one `make
/// test` names in `$COLIBRI_TEST_LIBRARY`, else written by the core's `gen-library`.
pub fn generate(library: &Path) {
    let made = match std::env::var_os("COLIBRI_TEST_LIBRARY") {
        Some(made) => std::process::Command::new("cp")
            .arg("-r")
            .arg(made)
            .arg(library)
            .output(),
        None => std::process::Command::new(env!("CARGO"))
            .args([
                "run",
                "-q",
                "-p",
                "colibri-core",
                "--example",
                "gen-library",
                "--",
            ])
            .arg(library)
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .output(),
    }
    .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
}

/// The next event `wanted` takes, within ten seconds.
pub fn wait(events: &Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let until = Instant::now() + Duration::from_secs(10);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match events.recv_timeout(left) {
            Ok(event) if wanted(&event) => return event,
            Ok(_) => {}
            Err(e) => panic!("no such event: {e}"),
        }
    }
    panic!("no such event in ten seconds")
}
