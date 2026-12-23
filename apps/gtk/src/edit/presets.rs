//! Presets: named adjustments in the config, saved from the photo edited without its spots and
//! geometry, laid onto a photo from the Edit pane and onto a selection by a batch save.

use super::Edit;
use crate::toasts::Toast;
use adw::prelude::*;
use std::rc::Rc;

/// Ask for a name and save the photo's adjustments under it, in place of a preset of that name.
pub fn save(edit: &Rc<Edit>) {
    let (Some(window), Some(item)) = (edit.window(), edit.item()) else {
        return;
    };
    let params = edit.params(&item.rel()).portable();
    let taken = window
        .shell
        .config
        .borrow()
        .presets
        .keys()
        .cloned()
        .collect();
    let weak = Rc::downgrade(&window);
    let dialog = crate::albums::ask_name(
        "Save Preset",
        "The photo’s adjustments, without its crop, turns and spots",
        "",
        "_Save",
        taken,
        |name| !name.is_empty(),
        move |name| {
            if let Some(window) = weak.upgrade() {
                window
                    .shell
                    .update(|c| drop(c.presets.insert(name.clone(), params.clone())));
                window.toast(&format!("Saved the preset {name}"));
            }
        },
    );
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
    let toast = Toast::new(&format!("Deleted the preset {name}")).button("_Undo", move || {
        if let Some(window) = weak.upgrade() {
            window
                .shell
                .update(|c| drop(c.presets.insert(name.clone(), preset.clone())));
        }
    });
    window.toasts.add(toast);
}
