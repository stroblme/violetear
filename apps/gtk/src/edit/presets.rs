//! Presets: named adjustments in the config, saved from the photo edited without its spots and
//! geometry, laid onto a photo from the Edit pane and onto a selection by a batch save.

use super::{Edit, history};
use adw::prelude::*;
use gtk::glib;
use std::rc::Rc;

/// Ask for a name and save the photo's adjustments under it, in place of a preset of that name.
pub fn save(edit: &Rc<Edit>) {
    let (Some(window), Some(item)) = (edit.window(), edit.item()) else {
        return;
    };
    let entry = gtk::Entry::builder()
        .placeholder_text("Name")
        .activates_default(true)
        .build();
    let dialog = adw::AlertDialog::builder()
        .heading("Save Preset")
        .body("The photo’s adjustments, without its crop, turns and spots")
        .extra_child(&entry)
        .close_response("cancel")
        .default_response("save")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("save", "_Save")]);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_response_enabled("save", false);
    entry.connect_changed(glib::clone!(
        #[weak]
        dialog,
        move |entry| dialog.set_response_enabled("save", !entry.text().trim().is_empty())
    ));
    let params = history::portable(&edit.params(&item.rel()));
    let weak = Rc::downgrade(&window);
    dialog.connect_response(None, move |_, response| {
        let name = entry.text().trim().to_string();
        let Some(window) = weak
            .upgrade()
            .filter(|_| response == "save" && !name.is_empty())
        else {
            return;
        };
        window
            .shell
            .update(|c| drop(c.presets.insert(name.clone(), params.clone())));
        window.toast(&format!("Saved the preset {name}"));
    });
    dialog.present(Some(&window.window));
}

/// Delete the preset `name`, with Undo in the toast that says so.
pub fn delete(edit: &Rc<Edit>, name: &str) {
    let Some(window) = edit.window() else {
        return;
    };
    let Some(preset) = window.shell.config.borrow().presets.get(name).cloned() else {
        return;
    };
    window.shell.update(|c| drop(c.presets.remove(name)));
    let (weak, name) = (Rc::downgrade(&window), name.to_string());
    edit.toast_with_undo(&format!("Deleted the preset {name}"), move || {
        if let Some(window) = weak.upgrade() {
            window
                .shell
                .update(|c| drop(c.presets.insert(name.clone(), preset.clone())));
        }
    });
}
