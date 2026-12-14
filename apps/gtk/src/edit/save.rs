//! Saving an edit: Save As into a folder, Overwrite Original once confirmed, and a preset laid
//! onto the grid's selection and saved into a folder, each run off the main thread.
//!
//! The core's `export` does the work and carries the original's EXIF and sidecar along. Each
//! dialog sits over a function that saves without asking, which the export drill calls, since a
//! dialog takes no response under Xvfb.

use crate::item::Item;
use crate::start::abbreviate;
use crate::window::{Window, name_of};
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::develop::Params;
use colibri_core::export::{self, ExportOptions, Format};
use gtk::{gio, glib};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

/// The formats a save offers, as the format row lists them.
const FORMATS: [&str; 3] = ["JPEG", "PNG, 16-bit", "TIFF, 16-bit"];

/// The format of a source a save may write over, `None` for one colibri cannot encode.
pub fn format_of(path: &Path) -> Option<Format> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    // A JPEG written over keeps as much as it can, since each save loses a little.
    [Format::Jpeg { quality: 95 }, Format::Png, Format::Tiff]
        .into_iter()
        .find(|f| f.extensions().contains(&ext.as_str()))
}

/// Render `item` with `params` into `dest`, off the main thread, answering what to say if it
/// fails. A save marks the photo saved as it stands.
pub async fn save_to(
    window: &Rc<Window>,
    item: &Item,
    params: Params,
    dest: PathBuf,
    format: Format,
) -> Result<(), String> {
    let library = window.library().ok_or("the library is closed")?;
    let source = library.root().join(item.rel());
    let opts = ExportOptions {
        format,
        ..ExportOptions::default()
    };
    let saved = params.clone();
    let done = off_thread("save", move || {
        export::export(&source, &params, &dest, &opts)
    })
    .await;
    match done {
        Some(Ok(())) => {
            window.edit.saved(item, &saved);
            Ok(())
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("its encoder stopped".to_string()),
    }
}

/// Ask where to save the edited photo and as what, then save it there.
pub fn save_as(window: &Rc<Window>) {
    let Some(item) = window.edit.item() else {
        return;
    };
    let rel = item.rel();
    let library = window.library();
    let source = library.map(|l| l.root().join(&rel)).unwrap_or_default();
    let here = source.parent().map(Path::to_path_buf).unwrap_or_default();
    let folder = window.edit.folder.borrow().clone().unwrap_or(here.clone());
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned());
    let stem = stem.unwrap_or_default();
    // Beside the original a name of its own, so the save never meets it.
    let name = match folder == here {
        true => format!("{stem}-edit"),
        false => stem,
    };
    let (dialog, page, save) = dialog("Save As", "_Save");
    let group = adw::PreferencesGroup::new();
    let entry = adw::EntryRow::builder().title("Name").text(&name).build();
    group.add(&entry);
    let output = Output::new(window, folder, &group);
    page.add(&group);
    let weak = Rc::downgrade(window);
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                return;
            }
            let (folder, format) = (output.folder.borrow().clone(), output.format());
            let dest = folder.join(format!("{name}.{}", format.extensions()[0]));
            dialog.close();
            let (item, params) = (item.clone(), window.edit.params(&item.rel()));
            glib::spawn_future_local(async move {
                let file = name_of(&dest);
                match save_to(&window, &item, params, dest, format).await {
                    Ok(()) => {
                        window.edit.folder.replace(Some(folder));
                        window.toast(&format!("Saved {file}"));
                    }
                    Err(why) => window.toast(&format!("Cannot save {file}: {why}")),
                }
            });
        }
    ));
    dialog.present(Some(&window.window));
}

/// Ask before the edited photo is saved over its original, then save it.
pub fn overwrite(window: &Rc<Window>) {
    let Some(item) = window.edit.item() else {
        return;
    };
    let rel = item.rel();
    let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
    if format_of(Path::new(&rel)).is_none() {
        return window.toast(&format!(
            "Cannot overwrite {name}: colibri cannot write its format yet"
        ));
    }
    let body = format!(
        "{name} will be saved with its edits in place of the original, which cannot be undone. Its ratings and tags stay."
    );
    let dialog = adw::AlertDialog::builder()
        .heading("Overwrite the Original?")
        .body(body)
        .close_response("cancel")
        .default_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "_Cancel"), ("overwrite", "_Overwrite")]);
    dialog.set_response_appearance("overwrite", adw::ResponseAppearance::Destructive);
    let weak = Rc::downgrade(window);
    dialog.connect_response(None, move |_, response| {
        let Some(window) = weak.upgrade().filter(|_| response == "overwrite") else {
            return;
        };
        let (item, name) = (item.clone(), name.clone());
        glib::spawn_future_local(async move {
            match overwrite_now(&window, &item).await {
                Ok(()) => window.toast(&format!("Saved over {name}")),
                Err(why) => window.toast(&format!("Cannot overwrite {name}: {why}")),
            }
        });
    });
    dialog.present(Some(&window.window));
}

/// Save `item` over its original with its edits, off the main thread, answering what to say if
/// it fails. The edits then go, as the file now holds them, and the loupe decodes it again.
pub async fn overwrite_now(window: &Rc<Window>, item: &Item) -> Result<(), String> {
    let library = window.library().ok_or("the library is closed")?;
    let format = format_of(Path::new(&item.rel())).ok_or("colibri cannot write its format yet")?;
    let source = library.root().join(item.rel());
    let opts = ExportOptions {
        format,
        overwrite: true,
        ..ExportOptions::default()
    };
    let params = window.edit.params(&item.rel());
    let dest = source.clone();
    let done = off_thread("save", move || {
        export::export(&source, &params, &dest, &opts)
    })
    .await;
    match done {
        Some(Ok(())) => {
            window.edit.forget(item);
            if let Some(loupe) = window.loupe() {
                loupe.forget(&item.rel());
            }
            Ok(())
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("its encoder stopped".to_string()),
    }
}

/// Ask for a preset and a folder, then lay the preset onto each photo selected in the grid and
/// save them all there, showing how far it got.
pub fn batch(window: &Rc<Window>) {
    let items = window.grid().map(|g| g.selected()).unwrap_or_default();
    let names: Vec<String> = window
        .shell
        .config
        .borrow()
        .presets
        .keys()
        .cloned()
        .collect();
    if items.is_empty() {
        return window.toast("Select the photos to save first");
    }
    if names.is_empty() {
        return window.toast("Save a preset in the Edit pane first");
    }
    let library = window.library();
    let first = library
        .map(|l| l.root().join(items[0].rel()))
        .unwrap_or_default();
    let here = first.parent().map(Path::to_path_buf).unwrap_or_default();
    let folder = window.edit.folder.borrow().clone().unwrap_or(here);
    let n = items.len();
    let title = match n {
        1 => "Apply a Preset to One Photo".to_string(),
        n => format!("Apply a Preset to {n} Photos"),
    };
    let (dialog, page, save) = dialog(&title, "_Save");
    let group = adw::PreferencesGroup::new();
    let preset = adw::ComboRow::builder()
        .title("Preset")
        .model(&gtk::StringList::new(
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .build();
    let suffix = adw::EntryRow::builder()
        .title("Added to Each Name")
        .text("-edit")
        .build();
    group.add(&preset);
    group.add(&suffix);
    let output = Output::new(window, folder, &group);
    page.add(&group);
    let progress = gtk::ProgressBar::builder()
        .show_text(true)
        .margin_start(12)
        .margin_end(12)
        .build();
    let progress_group = adw::PreferencesGroup::builder().visible(false).build();
    progress_group.add(&progress);
    page.add(&progress_group);
    let weak = Rc::downgrade(window);
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |save| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let name = &names[preset.selected() as usize % names.len()];
            let Some(params) = window.shell.config.borrow().presets.get(name).cloned() else {
                return;
            };
            let library = window.library();
            let Some(root) = library.map(|l| l.root().to_path_buf()) else {
                return;
            };
            let sources: Vec<PathBuf> = items.iter().map(|i| root.join(i.rel())).collect();
            let folder = output.folder.borrow().clone();
            let opts = ExportOptions {
                format: output.format(),
                overwrite: false,
                suffix: suffix.text().trim().to_string(),
                ..ExportOptions::default()
            };
            save.set_sensitive(false);
            group.set_sensitive(false);
            dialog.set_can_close(false);
            progress_group.set_visible(true);
            progress.set_text(Some(&format!("0 of {n}")));
            run_batch(&window, &dialog, &progress, sources, params, folder, opts);
        }
    ));
    dialog.present(Some(&window.window));
}

/// Save `sources` with `params` into `folder` on the pool, the bar counting them, then close
/// `dialog` and say how it went.
fn run_batch(
    window: &Rc<Window>,
    dialog: &adw::Dialog,
    progress: &gtk::ProgressBar,
    sources: Vec<PathBuf>,
    params: Params,
    folder: PathBuf,
    opts: ExportOptions,
) {
    let n = sources.len();
    let (tx, mut rx) = futures_channel::mpsc::unbounded::<usize>();
    let bar = progress.downgrade();
    glib::spawn_future_local(async move {
        while let Ok(done) = rx.recv().await {
            if let Some(bar) = bar.upgrade() {
                bar.set_fraction(done as f64 / n as f64);
                bar.set_text(Some(&format!("{done} of {n}")));
            }
        }
    });
    let (weak, dialog) = (Rc::downgrade(window), dialog.downgrade());
    glib::spawn_future_local(async move {
        let to = folder.clone();
        let results = off_thread("batch", move || {
            // A sender is not shared between threads, so the progress takes it in turn.
            let tx = Mutex::new(tx);
            export::export_batch(&sources, &params, &to, &opts, |done| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.unbounded_send(done);
                }
            })
        })
        .await
        .unwrap_or_default();
        if let Some(dialog) = dialog.upgrade() {
            dialog.set_can_close(true);
            dialog.close();
        }
        let Some(window) = weak.upgrade() else {
            return;
        };
        let saved = results.iter().filter(|r| r.is_ok()).count();
        let place = name_of(&folder);
        let failed = results.iter().find_map(|r| r.as_ref().err());
        let said = match (saved, failed) {
            (1, None) => format!("Saved one photo to {place}"),
            (_, None) => format!("Saved {saved} photos to {place}"),
            (saved, Some(e)) => {
                format!("Saved {saved} of {n} photos to {place}. Cannot save the rest: {e}")
            }
        };
        window.toast(&said);
    });
}

/// A dialog titled `title` with Cancel and an `action` button in its header over a page, and
/// the action button.
fn dialog(title: &str, action: &str) -> (adw::Dialog, adw::PreferencesPage, gtk::Button) {
    let page = adw::PreferencesPage::new();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    let cancel = gtk::Button::with_mnemonic("_Cancel");
    let save = gtk::Button::builder()
        .label(action)
        .use_underline(true)
        .css_classes(["suggested-action"])
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);
    let toolbar = adw::ToolbarView::builder().content(&page).build();
    toolbar.add_top_bar(&header);
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(420)
        .child(&toolbar)
        .default_widget(&save)
        .build();
    cancel.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    (dialog, page, save)
}

/// The rows a save shares: the folder it goes to, with a button to choose another, the format
/// and a JPEG's quality.
struct Output {
    folder: Rc<RefCell<PathBuf>>,
    format: adw::ComboRow,
    quality: adw::SpinRow,
}

impl Output {
    fn new(window: &Rc<Window>, folder: PathBuf, group: &adw::PreferencesGroup) -> Output {
        let row = adw::ActionRow::builder()
            .title("Folder")
            .subtitle(abbreviate(&folder))
            .build();
        let choose = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Choose a Folder")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        row.add_suffix(&choose);
        row.set_activatable_widget(Some(&choose));
        let folder = Rc::new(RefCell::new(folder));
        let (chosen, parent) = (folder.clone(), window.window.downgrade());
        choose.connect_clicked(glib::clone!(
            #[weak]
            row,
            move |_| {
                let file = gio::File::for_path(&*chosen.borrow());
                let chosen = chosen.clone();
                gtk::FileDialog::builder()
                    .title("Choose a Folder")
                    .initial_folder(&file)
                    .build()
                    .select_folder(
                        parent.upgrade().as_ref(),
                        gio::Cancellable::NONE,
                        // Dismissing the chooser answers an error, which changes nothing.
                        move |picked| {
                            if let Some(path) = picked.ok().and_then(|f| f.path()) {
                                row.set_subtitle(&abbreviate(&path));
                                chosen.replace(path);
                            }
                        },
                    );
            }
        ));
        let format = adw::ComboRow::builder()
            .title("Format")
            .model(&gtk::StringList::new(&FORMATS))
            .build();
        let quality = adw::SpinRow::builder()
            .title("Quality")
            .adjustment(&gtk::Adjustment::new(90.0, 1.0, 100.0, 1.0, 10.0, 0.0))
            .build();
        format
            .bind_property("selected", &quality, "visible")
            .transform_to(|_, selected: u32| Some(selected == 0))
            .sync_create()
            .build();
        group.add(&row);
        group.add(&format);
        group.add(&quality);
        Output {
            folder,
            format,
            quality,
        }
    }

    fn format(&self) -> Format {
        match self.format.selected() {
            1 => Format::Png,
            2 => Format::Tiff,
            _ => Format::Jpeg {
                quality: self.quality.value().round() as u8,
            },
        }
    }
}
