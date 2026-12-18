//! What the tests of colibri-api, colibri-dav and colibri-cli share, behind the `test-support`
//! feature their dev-dependencies turn on, so a shipped build leaves it out.

use std::io::Write;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::Event;

/// The generated library in `library`, which has to be inside `/tmp`, a copy of the one `make
/// test` names in `$COLIBRI_TEST_LIBRARY`. Without one it says on stderr that the calling test
/// skips and answers `false`, since a plain `cargo test` running the generator in a debug build
/// took 43.5 s for colibri-cli's tests after a core change.
pub fn generate(library: &Path) -> bool {
    let Some(made) = std::env::var_os("COLIBRI_TEST_LIBRARY") else {
        // In one write past the harness's capture, which shows a passing test's output nowhere.
        let test = std::thread::current().name().map(str::to_string);
        let said = format!(
            "{} skipped: it needs the generated library, which `make test` gives it\n",
            test.unwrap_or_default()
        );
        let _ = std::io::stderr().write_all(said.as_bytes());
        return false;
    };
    let made = std::process::Command::new("cp")
        .arg("-r")
        .arg(made)
        .arg(library)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    true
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
