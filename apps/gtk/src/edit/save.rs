//! Saving an edit: Save As into a folder, Overwrite Original once confirmed, and a preset laid
//! onto the grid's selection and saved into a folder, each run off the main thread. Save As and
//! Overwrite Original hold the window's operation bar meanwhile, while the batch counts its photos
//! on a bar in its dialog, which stays up until the batch has ended, and on the operation bar,
//! whose Stop and the dialog's Cancel both stop it once the photos in flight are saved.
//!
//! The core's `export` does the work and carries the original's EXIF and sidecar along. Each
//! dialog sits over a function that saves without asking, which the export drill calls, since a
//! dialog takes no response under Xvfb. A photo of a library elsewhere saves from its copy in the
//! cache, whose sidecar is not beside it, so its metadata as the window holds it goes along in a
//! sidecar of its own.

use super::export::{Output, Target};
use crate::item::Item;
use crate::source::{Link, Source};
use crate::statusbar::Operation;
use crate::window::{Window, name_of};
use crate::work::off_thread;
use adw::prelude::*;
use gtk::glib;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use violetear_core::develop::Params;
use violetear_core::export::{self, ExportOptions, Format, Metadata, NameFields};
use violetear_core::{Library, Meta, Photo, decode, sidecar};

/// The folder beside a photo that a save goes into until another is picked.
const EDITED: &str = "edited";

/// Render `item` with `params` into `dest` as `opts` say, off the main thread, answering what to
/// say if it fails. A save marks the photo saved as it stands.
pub async fn save_to(
    window: &Rc<Window>,
    item: &Item,
    params: Params,
    dest: PathBuf,
    opts: ExportOptions,
) -> Result<(), String> {
    let library = window.library().ok_or("the library is closed")?;
    let (rel, meta, saved) = (item.rel(), item.meta(), params.clone());
    let _busy = window.busy.start();
    let done = off_thread("save", move || {
        let source = library.file(&rel).map_err(|e| e.to_string())?;
        // The default folder, `edited` beside the photo, is made by its first save.
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        export::export(&source, &params, &dest, &opts).map_err(|e| e.to_string())?;
        if library.local().is_none() {
            carry(&dest, meta, opts.metadata).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await;
    match done {
        Some(Ok(())) => {
            window.edit.saved(item, &saved);
            Ok(())
        }
        Some(Err(e)) => Err(e),
        None => Err("its encoder stopped".to_string()),
    }
}

/// The folder `folder` as the library at `root` names it, where a save would make it inside the
/// library, `None` for one that is there already or lies outside it.
fn made_in(root: &Path, folder: &Path) -> Option<String> {
    let rel = folder.strip_prefix(root).ok()?.to_str()?;
    (!rel.is_empty() && !folder.exists()).then(|| rel.to_string())
}

/// Hide `folder` from the grid where a save is about to make it inside the library open, before
/// its photos could reach the grid (user decision 2026-12-16), answering its path there.
fn hide_new(window: &Rc<Window>, folder: &Path) -> Option<String> {
    let library = window.library()?;
    let rel = made_in(library.local()?.root(), folder)?;
    window.hide_folder(&rel, true);
    Some(rel)
}

/// What a save's toast adds where it hid its folder, `hid` by [`hide_new`], which is shown in the
/// grid again where the save never made it.
fn hidden_said(window: &Rc<Window>, hid: Option<String>, folder: &Path) -> &'static str {
    match hid {
        Some(rel) if !folder.exists() => {
            window.hide_folder(&rel, false);
            ""
        }
        Some(_) => ", hidden from the grid",
        None => "",
    }
}

/// Write `meta` into a sidecar beside the saved file `dest`, without its place for `NoGps` and
/// only its copyright for that alone, as the core's export carries the sidecar of a photo here.
fn carry(dest: &Path, meta: Meta, what: Metadata) -> violetear_core::Result<()> {
    let meta = match what {
        Metadata::All => meta,
        Metadata::NoGps => Meta { gps: None, ..meta },
        Metadata::CopyrightOnly => Meta {
            copyright: meta.copyright,
            ..Meta::default()
        },
    };
    sidecar::write(dest, &meta)
}

/// The folder the photo at `source` is saved into until another is picked, `edited` beside it, or
/// its own where that is an `edited` already, as the phone saves a copy edited again.
fn beside(source: &Path) -> PathBuf {
    let folder = source.parent().unwrap_or(source);
    match folder.ends_with(EDITED) {
        true => folder.to_path_buf(),
        false => folder.join(EDITED),
    }
}

/// The folder the photo at `rel` of the library open is saved into until another is picked, the
/// one [`beside`] it, and the Pictures folder here for a photo of a library elsewhere.
fn starts_in(local: Option<&Library>, rel: &str) -> PathBuf {
    match local {
        Some(library) => beside(&library.root().join(rel)),
        None => {
            glib::user_special_dir(glib::UserDirectory::Pictures).unwrap_or_else(glib::home_dir)
        }
    }
}

/// What follows the photo's own name in the one a save of `source` into `folder` with the
/// extension `ext` starts at: nothing, but in the photo's own folder the first of nothing, `-1`,
/// `-2` … that no file there has, as the phone names a copy, since a save never writes a photo
/// over itself.
pub(super) fn numbered(source: &Path, folder: &Path, ext: &str) -> String {
    if source.parent() != Some(folder) {
        return String::new();
    }
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let mut after = String::new();
    let mut n = 0;
    while export::taken(&folder.join(format!("{stem}{after}.{ext}"))) {
        n += 1;
        after = format!("-{n}");
    }
    after
}

/// Ask where to save the edited photo, or the one photo in front where none is edited, and as
/// what, then save it there, answering the dialog's rows.
pub fn save_as(window: &Rc<Window>) -> Option<Rc<Output>> {
    let current = || match window.current().as_slice() {
        [item] if violetear_core::decode::decodes(item.rel().as_ref()) => Some(item.clone()),
        _ => None,
    };
    let item = window.edit.item().or_else(current)?;
    let rel = item.rel();
    let library = window.library();
    let local = library.as_ref().and_then(|l| l.local());
    let source = local.map(|l| l.root().join(&rel)).unwrap_or_default();
    let here = starts_in(local, &rel);
    let folder = window.edit.folder.borrow().clone().unwrap_or(here.clone());
    let name = Path::new(&rel)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned());
    let (dialog, _, page, _, save) = dialog("Save As", "_Save");
    let target = Target::One(name.unwrap_or_default(), local.map(|_| source));
    let output = Output::new(window, folder, target, &save);
    output.add_to(&page);
    if let Some(library) = library.clone() {
        let (weak, rel) = (Rc::downgrade(&output), rel.clone());
        glib::spawn_future_local(async move {
            let own = off_thread("space", move || {
                library
                    .file(&rel)
                    .is_ok_and(|path| export::own_space(&path))
            });
            if let (Some(own), Some(output)) = (own.await, weak.upgrade()) {
                output.knows_space(own);
            }
        });
    }
    let (weak, rows) = (Rc::downgrade(window), output.clone());
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Some(dest) = output.dest() else {
                return;
            };
            let (folder, opts) = (output.folder.borrow().clone(), output.options());
            output.remember();
            dialog.close();
            let (item, params) = (item.clone(), window.edit.params(&item.rel()));
            let here = here.clone();
            let hid = hide_new(&window, &folder);
            glib::spawn_future_local(async move {
                let (file, place) = (name_of(&dest), name_of(&folder));
                let saved = save_to(&window, &item, params, dest, opts).await;
                let hidden = hidden_said(&window, hid, &folder);
                match saved {
                    Ok(()) => {
                        window.toast(&format!("Saved {file} to {place}{hidden}"));
                        // Only a folder picked is kept, so the next photo saves beside itself.
                        window
                            .edit
                            .folder
                            .replace((folder != here).then_some(folder));
                    }
                    Err(why) => window.toast(&format!("Cannot save {file}: {why}")),
                }
            });
        }
    ));
    dialog.present(Some(&window.window));
    Some(rows)
}

/// Ask before the edited photo is saved over its original, then save it.
pub fn overwrite(window: &Rc<Window>) {
    let Some(item) = window.edit.item() else {
        return;
    };
    let rel = item.rel();
    let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
    if Format::over(Path::new(&rel)).is_none() {
        return window.toast(&format!(
            "Cannot overwrite {name}: violetear cannot write its format yet"
        ));
    }
    let dialog = adw::AlertDialog::builder()
        .heading("Overwrite the Original?")
        .body(format!("Saving over {name} cannot be undone"))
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
    let library = library.local().ok_or("it is in a library elsewhere")?;
    let format =
        Format::over(Path::new(&item.rel())).ok_or("violetear cannot write its format yet")?;
    let source = library.root().join(item.rel());
    let opts = ExportOptions {
        format,
        overwrite: true,
        ..ExportOptions::default()
    };
    let params = window.edit.params(&item.rel());
    let dest = source.clone();
    let _busy = window.busy.start();
    // The index's news of our own write is no change by another tool.
    let loupes = window.loupes.borrow().clone();
    for loupe in &loupes {
        loupe.writing(Some(item.rel()));
    }
    let done = off_thread("save", move || {
        export::export(&source, &params, &dest, &opts)
    })
    .await;
    let written = match done {
        Some(Ok(())) => {
            window.edit.forget(item);
            for loupe in &loupes {
                loupe.forget(&item.rel());
            }
            Ok(())
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("its encoder stopped".to_string()),
    };
    for loupe in &loupes {
        loupe.writing(None);
    }
    written
}

/// Ask for adjustments, an export preset and a folder, then lay the adjustments onto each photo
/// selected in the grid and save them all there as the rows say, showing how far it got. Its
/// Cancel then stops the batch, while Escape leaves it saving with the window's operation bar
/// counting. The answer is the dialog's rows and its Save button, which the preset export
/// drill presses.
pub fn batch(window: &Rc<Window>) -> Option<(Rc<Output>, gtk::Button)> {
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
        window.toast("Select the photos to save first");
        return None;
    }
    let library = window.library()?;
    let folder = (window.edit.folder.borrow().clone())
        .unwrap_or_else(|| starts_in(library.local(), &items[0].rel()));
    let n = items.len();
    let title = match n {
        1 => "Apply a Preset to One Photo".to_string(),
        n => format!("Apply a Preset to {n} Photos"),
    };
    let (dialog, toolbar, page, cancel, save) = dialog(&title, "_Save");
    let labels: Vec<&str> = std::iter::once("None")
        .chain(names.iter().map(String::as_str))
        .collect();
    // The first preset, as before a batch could save without one.
    let preset = adw::ComboRow::builder()
        .title("Adjustments")
        .model(&gtk::StringList::new(&labels))
        .selected(u32::from(!names.is_empty()))
        .build();
    let group = adw::PreferencesGroup::new();
    group.add(&preset);
    page.add(&group);
    // A photo elsewhere is planned by its address, which names no file here, and named by its row.
    let root = PathBuf::from(library.address());
    let photos: Vec<Photo> = items.iter().map(|i| i.photo().clone()).collect();
    let sources: Vec<PathBuf> = photos.iter().map(|p| root.join(&p.rel)).collect();
    let known = match library.local() {
        Some(_) => NameFields::default(),
        None => NameFields::of(
            &sources
                .iter()
                .cloned()
                .zip(photos.iter().cloned())
                .collect(),
        ),
    };
    let known = Arc::new(known);
    let target = Target::Batch(sources.clone(), known.clone());
    let batch = Arc::new(Batch {
        library,
        photos,
        sources,
        names: known,
    });
    let output = Output::new(window, folder, target, &save);
    output.add_to(&page);
    // Below the page, so it shows however short the window is.
    let progress = gtk::ProgressBar::builder()
        .focusable(true)
        .show_text(true)
        .visible(false)
        .margin_start(18)
        .margin_end(18)
        .margin_top(12)
        .margin_bottom(18)
        .build();
    toolbar.add_bottom_bar(&progress);
    let weak = Rc::downgrade(window);
    let form = output.clone();
    save.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |save| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let params = match (preset.selected() as usize).checked_sub(1) {
                Some(at) => {
                    let config = window.shell.config.borrow();
                    let params = names.get(at).and_then(|name| config.presets.get(name));
                    // Without the spots and the geometry a preset edited by hand may still hold.
                    let Some(params) = params.map(Params::portable) else {
                        return;
                    };
                    Some(params)
                }
                None => None,
            };
            let folder = form.folder.borrow().clone();
            form.remember();
            save.set_sensitive(false);
            page.set_sensitive(false);
            progress.set_visible(true);
            // From Save, whose keyboard would go to Cancel, where Enter stops the batch.
            progress.grab_focus();
            progress.set_text(Some(&format!("0 of {n}")));
            let busy = run_batch(
                &window,
                &dialog,
                &progress,
                batch.clone(),
                params,
                folder,
                form.options(),
            );
            // Cancel goes on closing the dialog, and stops the batch once the photos in flight
            // are saved, while Escape leaves it saving.
            cancel.connect_clicked(move |_| {
                if let Some(busy) = busy.upgrade() {
                    busy.halt();
                }
            });
        }
    ));
    dialog.present(Some(&window.window));
    Some((output, save))
}

/// The photos of a batch as the grid had them, the paths they are planned by and what names them.
struct Batch {
    library: Arc<Source>,
    photos: Vec<Photo>,
    sources: Vec<PathBuf>,
    names: Arc<NameFields>,
}

impl Batch {
    /// Save each photo into `to` with `params`, or at its baseline without, one of a library
    /// elsewhere from a copy fetched as its turn comes, with its metadata as the window holds it.
    fn save(
        &self,
        params: Option<&Params>,
        to: &Path,
        opts: &ExportOptions,
        stop: &AtomicBool,
        progress: impl Fn(usize) + Sync,
    ) -> Vec<violetear_core::Result<PathBuf>> {
        let dests = export::destinations(&self.sources, &self.names, to, opts);
        let link = Link::default();
        let fetch = |i: usize| {
            let source = &self.sources[i];
            if !decode::decodes(source) {
                return Err(decode::unsupported(source));
            }
            link.run(|| self.library.file(&self.photos[i].rel))
        };
        let save = |i: usize, source: &Path, dest: &Path| {
            let photo = &self.photos[i];
            let baseline = || Params::baseline(photo.kind);
            let params = params.cloned().unwrap_or_else(baseline);
            export::export(source, &params, dest, opts)?;
            match self.library.local() {
                Some(_) => Ok(()),
                None => carry(dest, photo.meta.clone(), opts.metadata),
            }
        };
        export::export_each(&dests, fetch, save, stop, progress)
    }
}

/// Save `batch` with `params`, or each photo at its baseline without, into `folder` off the main
/// thread, the dialog's bar and the window's operation bar counting them, then close `dialog` and say how it went. The answer is
/// its hold on the operation bar until it ends, which stops it once the photos in flight are
/// saved.
fn run_batch(
    window: &Rc<Window>,
    dialog: &adw::Dialog,
    progress: &gtk::ProgressBar,
    batch: Arc<Batch>,
    params: Option<Params>,
    folder: PathBuf,
    opts: ExportOptions,
) -> Weak<Operation> {
    let stop = Arc::new(AtomicBool::new(false));
    let n = batch.photos.len();
    let hid = hide_new(window, &folder);
    let (tx, mut rx) = futures_channel::mpsc::unbounded::<usize>();
    let (bar, busy) = (progress.downgrade(), Rc::new(window.busy.start()));
    busy.stoppable(glib::clone!(
        #[strong]
        stop,
        move || stop.store(true, Ordering::Relaxed)
    ));
    let held = Rc::downgrade(&busy);
    let filled = held.clone();
    glib::spawn_future_local(async move {
        while let Ok(done) = rx.recv().await {
            let fraction = done as f64 / n as f64;
            if let Some(busy) = filled.upgrade() {
                busy.fill(fraction);
            }
            if let Some(bar) = bar.upgrade() {
                bar.set_fraction(fraction);
                bar.set_text(Some(&format!("{done} of {n}")));
            }
        }
    });
    let (weak, dialog, stopping) = (Rc::downgrade(window), dialog.downgrade(), stop);
    glib::spawn_future_local(async move {
        let to = folder.clone();
        let results = off_thread("batch", move || {
            // A sender is not shared between threads, so the progress takes it in turn.
            let tx = Mutex::new(tx);
            batch.save(params.as_ref(), &to, &opts, &stopping, |done| {
                if let Ok(tx) = tx.lock() {
                    let _ = tx.unbounded_send(done);
                }
            })
        })
        .await
        .unwrap_or_default();
        drop(busy);
        if let Some(dialog) = dialog.upgrade() {
            dialog.close();
        }
        let Some(window) = weak.upgrade() else {
            return;
        };
        #[cfg(feature = "bench")]
        crate::bench::exported(&results);
        let saved = results.iter().filter(|r| r.is_ok()).count();
        let place = name_of(&folder);
        let hidden = hidden_said(&window, hid, &folder);
        let stopped = Err(violetear_core::Error::Cancelled);
        let failed = (results.iter().filter(|r| **r != stopped)).find_map(|r| r.as_ref().err());
        let said = match (saved, failed) {
            (saved, None) if results.contains(&stopped) => {
                format!("Stopped after saving {saved} of {n} photos to {place}{hidden}")
            }
            (1, None) => format!("Saved one photo to {place}{hidden}"),
            (_, None) => format!("Saved {saved} photos to {place}{hidden}"),
            (saved, Some(e)) => {
                format!("Saved {saved} of {n} photos to {place}{hidden}. Cannot save the rest: {e}")
            }
        };
        window.toast(&said);
    });
    held
}

/// A dialog titled `title` with Cancel and an `action` button in its header over a page, the view
/// that holds them, the page and the two buttons.
fn dialog(
    title: &str,
    action: &str,
) -> (
    adw::Dialog,
    adw::ToolbarView,
    adw::PreferencesPage,
    gtk::Button,
    gtk::Button,
) {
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
    (dialog, toolbar, page, cancel, save)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a folder the save would make inside the library is hidden, by its path there.
    #[test]
    fn a_save_hides_the_folder_it_makes_in_the_library() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let made = root.join("2026").join(EDITED);
        assert_eq!(made_in(root, &made).as_deref(), Some("2026/edited"));
        std::fs::create_dir_all(&made).unwrap();
        assert_eq!(made_in(root, &made), None, "it is there already");
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(made_in(root, &outside.path().join(EDITED)), None);
        assert_eq!(made_in(root, root), None);
    }

    /// A save edited again goes beside itself, under the next name no file there has.
    #[test]
    fn a_photo_in_an_edited_folder_is_saved_beside_itself() {
        let root = tempfile::tempdir().unwrap();
        let (photo, folder) = (root.path().join("a.jpg"), root.path().join(EDITED));
        assert_eq!(beside(&photo), folder);
        std::fs::create_dir(&folder).unwrap();
        let saved = folder.join("a.jpg");
        std::fs::write(&saved, "x").unwrap();
        assert_eq!(
            numbered(&photo, &folder, "jpg"),
            "",
            "the button asks to overwrite"
        );
        assert_eq!(beside(&saved), folder);
        assert_eq!(numbered(&saved, &folder, "jpg"), "-1");
        assert_eq!(numbered(&saved, &folder, "png"), "");
        std::fs::write(folder.join("a-1.jpg"), "x").unwrap();
        assert_eq!(numbered(&saved, &folder, "jpg"), "-2");
    }
    /// A photo of a library elsewhere leaves the sidecar one here does, for each choice of
    /// metadata, and none where it had nothing to say.
    #[test]
    fn a_save_from_elsewhere_carries_what_one_here_does() {
        const PIXEL: &[u8] =
            b"GIF89a\x01\0\x01\0\x80\0\0\xff\xff\xff\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
        let gps = violetear_core::Gps {
            lat: 47.5,
            lon: 11.25,
            ele: None,
        };
        let full = Meta {
            title: "Ridge".into(),
            copyright: "© A. Person".into(),
            gps: Some(gps),
            ..Meta::default()
        };
        for meta in [full, Meta::default()] {
            for metadata in [Metadata::All, Metadata::NoGps, Metadata::CopyrightOnly] {
                let root = tempfile::tempdir().unwrap();
                let [here, copy, saved, carried] =
                    ["here.gif", "copy.gif", "here.jpg", "copy.jpg"].map(|n| root.path().join(n));
                std::fs::write(&here, PIXEL).unwrap();
                std::fs::write(&copy, PIXEL).unwrap();
                sidecar::write(&here, &meta).unwrap();
                let opts = ExportOptions {
                    metadata,
                    ..ExportOptions::default()
                };
                export::export(&here, &Params::default(), &saved, &opts).unwrap();
                export::export(&copy, &Params::default(), &carried, &opts).unwrap();
                carry(&carried, meta.clone(), metadata).unwrap();
                let left = [saved, carried].map(|photo| {
                    let there = sidecar::path_for(&photo).exists();
                    (there, sidecar::read(&photo).unwrap())
                });
                assert_eq!(left[0], left[1], "{metadata:?}");
            }
        }
    }
}
