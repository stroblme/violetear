//! ssh's prompts in a dialog of violetear's own, after accent's `askpass`, with no askpass program
//! beside the app.
//!
//! ssh runs this binary again with `VIOLETEAR_ASKPASS` set (`violetear_api::ssh::set_askpass`), the
//! prompt as its first argument, and reads the answer from its stdout, a non-zero exit cancelling.
//! `SSH_ASKPASS_PROMPT=confirm` asks yes or no, for a host key ssh does not know yet, and anything
//! else asks for a secret, a passphrase or a password.
//!
//! A camera's login over Wi-Fi names a socket of its forward's instead, which hands over the
//! password the Camera tab holds, so that prompt is answered with no window
//! (`violetear_camera::ssh::answer`).

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

/// What marks a launch as ssh's, since ssh owns the arguments.
const ASKPASS: &str = "VIOLETEAR_ASKPASS";
/// An application id of its own, not unique, so it never reaches the running window.
const APP_ID: &str = "io.github.stroblme.Violetear.Askpass";
/// The response that answers, "cancel" being the other.
const CONFIRM: &str = "confirm";

/// Answer ssh's prompt and exit, or `None` for a launch that is not ssh's. It runs before
/// anything else, since stdout is ssh's pipe for the answer.
pub fn maybe_run() -> Option<glib::ExitCode> {
    std::env::var_os(ASKPASS)?;
    if let Some(answered) = violetear_camera::ssh::answer() {
        return Some(match answered {
            true => glib::ExitCode::SUCCESS,
            false => glib::ExitCode::FAILURE,
        });
    }
    let prompt = (std::env::args().nth(1)).unwrap_or_else(|| "Password:".to_string());
    let confirm = std::env::var("SSH_ASKPASS_PROMPT").is_ok_and(|kind| kind == "confirm");
    Some(ask(&prompt, confirm))
}

/// Run a main loop long enough to ask `prompt`, then print the answer.
fn ask(prompt: &str, confirm: bool) -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    // Nothing goes to stdout while GTK runs, as a warning there would reach ssh as the answer.
    let answer = Rc::new(RefCell::new(None::<String>));
    app.connect_activate({
        let (answer, prompt) = (answer.clone(), prompt.to_string());
        move |app| present(app, &prompt, confirm, &answer)
    });
    // The program name alone, as GApplication would take ssh's prompt for a file.
    let code = app.run_with_args(&["violetear"]);
    if code != glib::ExitCode::SUCCESS {
        // No display, most likely, and ssh reads a silent failure as a cancel.
        return code;
    }
    match answer.take() {
        // Never logged, as this line is the secret itself.
        Some(answer) => {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{answer}");
            let _ = out.flush();
            glib::ExitCode::SUCCESS
        }
        None => glib::ExitCode::FAILURE,
    }
}

/// Put the question on screen, a window of its own with no violetear window behind it, and keep the
/// loop alive until it is answered.
fn present(
    app: &adw::Application,
    prompt: &str,
    confirm: bool,
    answer: &Rc<RefCell<Option<String>>>,
) {
    let entry = (!confirm).then(|| {
        gtk::PasswordEntry::builder()
            .show_peek_icon(true)
            .activates_default(true)
            .build()
    });
    let (heading, verb) = match confirm {
        true => ("Continue Connecting?", "_Continue"),
        false => ("Authentication Required", "_Unlock"),
    };
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(prompt)
        .close_response("cancel")
        .default_response(CONFIRM)
        .build();
    // The heading says what is asked, and the title who asks, as the window switcher shows it.
    dialog.set_title("Violetear");
    dialog.add_responses(&[("cancel", "_Cancel"), (CONFIRM, verb)]);
    dialog.set_response_appearance(CONFIRM, adw::ResponseAppearance::Suggested);
    if let Some(entry) = &entry {
        dialog.set_extra_child(Some(entry));
        dialog.set_focus(Some(entry));
    }
    let hold = app.hold();
    let answer = answer.clone();
    dialog.choose(
        None::<&gtk::Widget>,
        gio::Cancellable::NONE,
        move |response| {
            *answer.borrow_mut() = match (response == CONFIRM, &entry) {
                (true, Some(entry)) => Some(entry.text().to_string()),
                (true, None) => Some("yes".to_string()),
                // A refused host key is an answer ssh wants, a refused secret is a cancel.
                (false, None) => Some("no".to_string()),
                (false, Some(_)) => None,
            };
            drop(hold);
        },
    );
}
