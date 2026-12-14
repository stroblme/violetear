//! The rows a save shares, in Save As and in the batch dialog: an export preset to start from,
//! the folder, the format and a JPEG's quality, the size, what metadata goes along and a
//! watermark, with Save as Preset… and Delete beside the preset.
//!
//! Picking a preset fills the rows, which stay editable, and None puts back what a save does
//! without one. The batch dialog adds the preset's name template, with the name it gives the
//! first photo planned on a worker as it is typed.

use crate::start::abbreviate;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_core::export::{
    self, Corner, ExportOptions, ExportPreset, Format, Metadata, Size, Watermark,
};
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// The formats a save offers, as the format row lists them.
const FORMATS: [&str; 3] = ["JPEG", "PNG, 16-bit", "TIFF, 16-bit"];
const SIZES: [&str; 4] = ["Original Size", "Long Edge", "Short Edge", "Fit Inside"];
const METADATA: [(&str, Metadata); 3] = [
    ("All", Metadata::All),
    ("All but the Place", Metadata::NoGps),
    ("Copyright Only", Metadata::CopyrightOnly),
];
const CORNERS: [(&str, Corner); 4] = [
    ("Bottom Right", Corner::BottomRight),
    ("Bottom Left", Corner::BottomLeft),
    ("Top Right", Corner::TopRight),
    ("Top Left", Corner::TopLeft),
];
/// What a batch names each file by without a preset, as it did before presets.
const BATCH_TEMPLATE: &str = "{name}-edit";
/// How long typing in the template pauses before its example is planned again.
const SETTLE: Duration = Duration::from_millis(200);

pub struct Output {
    pub folder: Rc<RefCell<PathBuf>>,
    preset: adw::ComboRow,
    delete: gtk::Button,
    /// The presets the row lists after None, by name.
    names: RefCell<Vec<String>>,
    folder_row: adw::ActionRow,
    format: adw::ComboRow,
    quality: adw::SpinRow,
    size: adw::ComboRow,
    pixels: adw::SpinRow,
    width: adw::SpinRow,
    height: adw::SpinRow,
    metadata: adw::ComboRow,
    mark: adw::EntryRow,
    corner: adw::ComboRow,
    opacity: adw::SpinRow,
    /// The batch's name template, and under it the name it gives the first photo.
    template: Option<(adw::EntryRow, gtk::Label, PathBuf)>,
    /// The watermark's size and margin, kept from the preset picked, as no row edits them.
    mark_shape: Cell<(f32, f32)>,
    /// Counts the examples asked for, so only the newest lands.
    ticket: Cell<u64>,
    soon: RefCell<Option<glib::SourceId>>,
    window: Weak<Window>,
}

impl Output {
    /// The rows of a save into `folder`, with a name template whose example names `first` for a
    /// batch.
    pub fn new(window: &Rc<Window>, folder: PathBuf, first: Option<PathBuf>) -> Rc<Output> {
        let preset = adw::ComboRow::builder().title("Export Preset").build();
        let save = gtk::Button::builder()
            .icon_name("document-save-as-symbolic")
            .tooltip_text("Save as Preset…")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Delete Preset")
            .valign(gtk::Align::Center)
            .sensitive(false)
            .css_classes(["flat"])
            .build();
        preset.add_suffix(&save);
        preset.add_suffix(&delete);
        let folder_row = adw::ActionRow::builder()
            .title("Folder")
            .subtitle(abbreviate(&folder))
            .build();
        let combo = |title: &str, items: &[&str]| {
            adw::ComboRow::builder()
                .title(title)
                .model(&gtk::StringList::new(items))
                .build()
        };
        let spin = |title: &str, value: f64, lower: f64, upper: f64, step: f64| {
            adw::SpinRow::builder()
                .title(title)
                .adjustment(&gtk::Adjustment::new(
                    value,
                    lower,
                    upper,
                    step,
                    step * 10.0,
                    0.0,
                ))
                .build()
        };
        let format = combo("Format", &FORMATS);
        let quality = spin("Quality", 90.0, 1.0, 100.0, 1.0);
        let size = combo("Size", &SIZES);
        let pixels = spin("Pixels", 2048.0, 16.0, 65_535.0, 1.0);
        let width = spin("Width", 1920.0, 16.0, 65_535.0, 1.0);
        let height = spin("Height", 1080.0, 16.0, 65_535.0, 1.0);
        let metadata = combo("Metadata", &METADATA.map(|(name, _)| name));
        let mark = adw::EntryRow::builder().title("Watermark Text").build();
        let corner = combo("Corner", &CORNERS.map(|(name, _)| name));
        let opacity = spin("Opacity", 60.0, 5.0, 100.0, 5.0);
        opacity.set_subtitle("Percent");
        let template = first.map(|first| {
            let entry = adw::EntryRow::builder()
                .title("Name Template")
                .text(BATCH_TEMPLATE)
                .build();
            let example = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .margin_top(6)
                .css_classes(["caption", "dimmed"])
                .build();
            (entry, example, first)
        });
        format
            .bind_property("selected", &quality, "visible")
            .transform_to(|_, selected: u32| Some(selected == 0))
            .sync_create()
            .build();
        size.bind_property("selected", &pixels, "visible")
            .transform_to(|_, selected: u32| Some(selected == 1 || selected == 2))
            .sync_create()
            .build();
        for row in [&width, &height] {
            size.bind_property("selected", row, "visible")
                .transform_to(|_, selected: u32| Some(selected == 3))
                .sync_create()
                .build();
        }
        for row in [corner.upcast_ref::<gtk::Widget>(), opacity.upcast_ref()] {
            mark.bind_property("text", row, "sensitive")
                .transform_to(|_, text: String| Some(!text.trim().is_empty()))
                .sync_create()
                .build();
        }
        let output = Rc::new(Output {
            folder: Rc::new(RefCell::new(folder)),
            preset,
            delete,
            names: RefCell::default(),
            folder_row,
            format,
            quality,
            size,
            pixels,
            width,
            height,
            metadata,
            mark,
            corner,
            opacity,
            template,
            mark_shape: Cell::new((Watermark::default().size, Watermark::default().margin)),
            ticket: Cell::new(0),
            soon: RefCell::default(),
            window: Rc::downgrade(window),
        });
        output.fill_presets(None);
        output.connect(window, &save);
        output.example();
        output
    }

    fn connect(self: &Rc<Self>, window: &Rc<Window>, save: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.preset.connect_selected_notify(move |_| {
            if let Some(output) = weak.upgrade() {
                output.pick();
            }
        });
        let weak = Rc::downgrade(self);
        save.connect_clicked(move |_| {
            if let Some(output) = weak.upgrade() {
                output.save_preset();
            }
        });
        let weak = Rc::downgrade(self);
        self.delete.connect_clicked(move |_| {
            if let Some(output) = weak.upgrade() {
                output.delete_preset();
            }
        });
        let choose = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Choose a Folder")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        self.folder_row.add_suffix(&choose);
        self.folder_row.set_activatable_widget(Some(&choose));
        let (weak, parent) = (Rc::downgrade(self), window.window.downgrade());
        choose.connect_clicked(move |_| {
            let Some(output) = weak.upgrade() else {
                return;
            };
            let file = gio::File::for_path(&*output.folder.borrow());
            let weak = Rc::downgrade(&output);
            gtk::FileDialog::builder()
                .title("Choose a Folder")
                .initial_folder(&file)
                .build()
                .select_folder(
                    parent.upgrade().as_ref(),
                    gio::Cancellable::NONE,
                    // Dismissing the chooser answers an error, which changes nothing.
                    move |picked| {
                        if let (Some(output), Some(path)) =
                            (weak.upgrade(), picked.ok().and_then(|f| f.path()))
                        {
                            output.folder_row.set_subtitle(&abbreviate(&path));
                            output.folder.replace(path);
                        }
                    },
                );
        });
        if let Some((entry, _, _)) = &self.template {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(output) = weak.upgrade() {
                    output.example_soon();
                }
            });
            let weak = Rc::downgrade(self);
            self.format.connect_selected_notify(move |_| {
                if let Some(output) = weak.upgrade() {
                    output.example_soon();
                }
            });
        }
    }

    /// Add the rows to `page`, the preset first, `rows` heading the file's group and the
    /// watermark last.
    pub fn add_to(&self, page: &adw::PreferencesPage, rows: &[&gtk::Widget]) {
        let preset = adw::PreferencesGroup::new();
        preset.add(&self.preset);
        // The template in a group of its own, so its example reads as its own.
        let template = adw::PreferencesGroup::builder()
            .visible(self.template.is_some())
            .build();
        if let Some((entry, example, _)) = &self.template {
            template.add(entry);
            template.add(example);
        }
        let file = adw::PreferencesGroup::new();
        for row in rows {
            file.add(*row);
        }
        file.add(&self.folder_row);
        let format = adw::PreferencesGroup::new();
        for row in [
            self.format.upcast_ref::<gtk::Widget>(),
            self.quality.upcast_ref(),
            self.size.upcast_ref(),
            self.pixels.upcast_ref(),
            self.width.upcast_ref(),
            self.height.upcast_ref(),
            self.metadata.upcast_ref(),
        ] {
            format.add(row);
        }
        let mark = adw::PreferencesGroup::builder().title("Watermark").build();
        mark.add(&self.mark);
        mark.add(&self.corner);
        mark.add(&self.opacity);
        for group in [preset, template, file, format, mark] {
            page.add(&group);
        }
    }

    pub fn format(&self) -> Format {
        match self.format.selected() {
            1 => Format::Png,
            2 => Format::Tiff,
            _ => Format::Jpeg {
                quality: self.quality.value().round() as u8,
            },
        }
    }

    /// The preset the rows say, named `name`.
    fn preset(&self, name: &str) -> ExportPreset {
        let pixels = |row: &adw::SpinRow| row.value().round() as u32;
        let size = match self.size.selected() {
            1 => Some(Size::LongEdge {
                pixels: pixels(&self.pixels),
            }),
            2 => Some(Size::ShortEdge {
                pixels: pixels(&self.pixels),
            }),
            3 => Some(Size::Fit {
                width: pixels(&self.width),
                height: pixels(&self.height),
            }),
            _ => None,
        };
        let text = self.mark.text().trim().to_string();
        let (mark_size, margin) = self.mark_shape.get();
        let watermark = (!text.is_empty()).then(|| Watermark {
            text,
            size: mark_size,
            opacity: (self.opacity.value() / 100.0) as f32,
            corner: CORNERS[(self.corner.selected() as usize).min(3)].1,
            margin,
        });
        let template = match &self.template {
            Some((entry, _, _)) => entry.text().trim().to_string(),
            None => self
                .chosen()
                .map_or_else(|| "{name}".into(), |p| p.template),
        };
        ExportPreset {
            name: name.to_string(),
            format: self.format(),
            size,
            template,
            metadata: METADATA[(self.metadata.selected() as usize).min(2)].1,
            watermark,
        }
    }

    /// The options the rows save with, writing over nothing.
    pub fn options(&self) -> ExportOptions {
        self.preset("").options()
    }

    /// The preset picked, `None` for None.
    fn chosen(&self) -> Option<ExportPreset> {
        let at = self.preset.selected().checked_sub(1)? as usize;
        let name = self.names.borrow().get(at)?.clone();
        let window = self.window.upgrade()?;
        let config = window.shell.config.borrow();
        config
            .export_presets
            .iter()
            .find(|p| p.name == name)
            .cloned()
    }

    /// List the config's presets after None, picking `name` if it is there and None otherwise.
    fn fill_presets(&self, name: Option<&str>) {
        let names: Vec<String> = (self.window.upgrade())
            .map(|w| {
                let config = w.shell.config.borrow();
                config
                    .export_presets
                    .iter()
                    .map(|p| p.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let at = name.and_then(|name| names.iter().position(|n| n == name));
        let labels: Vec<&str> = std::iter::once("None")
            .chain(names.iter().map(String::as_str))
            .collect();
        self.names.replace(names.clone());
        self.preset.set_model(Some(&gtk::StringList::new(&labels)));
        self.preset.set_selected(at.map_or(0, |at| at as u32 + 1));
        // The selection may not have moved, which tells nothing.
        self.pick();
    }

    /// Fill the rows from the preset picked, or with what a save does without one.
    fn pick(&self) {
        let chosen = self.chosen();
        self.delete.set_sensitive(chosen.is_some());
        let preset = chosen.unwrap_or_else(|| ExportPreset {
            name: String::new(),
            format: ExportOptions::default().format,
            size: None,
            template: BATCH_TEMPLATE.to_string(),
            metadata: Metadata::All,
            watermark: None,
        });
        match preset.format {
            Format::Jpeg { quality } => {
                self.format.set_selected(0);
                self.quality.set_value(f64::from(quality));
            }
            Format::Png => self.format.set_selected(1),
            Format::Tiff => self.format.set_selected(2),
        }
        match preset.size {
            None => self.size.set_selected(0),
            Some(Size::LongEdge { pixels }) => {
                self.size.set_selected(1);
                self.pixels.set_value(f64::from(pixels));
            }
            Some(Size::ShortEdge { pixels }) => {
                self.size.set_selected(2);
                self.pixels.set_value(f64::from(pixels));
            }
            Some(Size::Fit { width, height }) => {
                self.size.set_selected(3);
                self.width.set_value(f64::from(width));
                self.height.set_value(f64::from(height));
            }
        }
        let at = METADATA.iter().position(|(_, m)| *m == preset.metadata);
        self.metadata.set_selected(at.unwrap_or(0) as u32);
        let mark = preset.watermark.unwrap_or_default();
        self.mark.set_text(&mark.text);
        let at = CORNERS.iter().position(|(_, c)| *c == mark.corner);
        self.corner.set_selected(at.unwrap_or(0) as u32);
        self.opacity
            .set_value((f64::from(mark.opacity) * 100.0).round());
        self.mark_shape.set((mark.size, mark.margin));
        if let Some((entry, _, _)) = &self.template {
            entry.set_text(&preset.template);
        }
    }

    /// Ask for a name and save the rows as a preset under it, in place of one of that name.
    fn save_preset(self: &Rc<Self>) {
        let entry = gtk::Entry::builder()
            .placeholder_text("Name")
            .text(self.chosen().map(|p| p.name).unwrap_or_default())
            .activates_default(true)
            .build();
        let dialog = adw::AlertDialog::builder()
            .heading("Save Export Preset")
            .body("The format, size, metadata, watermark and name template, kept in the config")
            .extra_child(&entry)
            .close_response("cancel")
            .default_response("save")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("save", "_Save")]);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("save", !entry.text().trim().is_empty());
        entry.connect_changed(glib::clone!(
            #[weak]
            dialog,
            move |entry| dialog.set_response_enabled("save", !entry.text().trim().is_empty())
        ));
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let name = entry.text().trim().to_string();
            let Some(output) = weak
                .upgrade()
                .filter(|_| response == "save" && !name.is_empty())
            else {
                return;
            };
            output.store(output.preset(&name));
        });
        dialog.present(Some(&self.preset));
    }

    /// Keep `preset` in the config, in place of the one of its name, and pick it.
    pub(crate) fn store(&self, preset: ExportPreset) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let name = preset.name.clone();
        window.shell.update(move |c| {
            match c.export_presets.iter_mut().find(|p| p.name == preset.name) {
                Some(old) => *old = preset,
                None => c.export_presets.push(preset),
            }
        });
        self.fill_presets(Some(&name));
    }

    /// Ask before the preset picked is deleted, as a toast's Undo could not be reached behind
    /// the dialog, then delete it.
    fn delete_preset(self: &Rc<Self>) {
        let Some(name) = self.chosen().map(|p| p.name) else {
            return;
        };
        let dialog = adw::AlertDialog::builder()
            .heading("Delete Export Preset?")
            .body(format!("{name} will be taken out of the config"))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("delete", "_Delete")]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        dialog.connect_response(None, move |_, response| {
            let Some(output) = weak.upgrade().filter(|_| response == "delete") else {
                return;
            };
            if let Some(window) = output.window.upgrade() {
                window
                    .shell
                    .update(|c| c.export_presets.retain(|p| p.name != name));
            }
            output.fill_presets(None);
        });
        dialog.present(Some(&self.preset));
    }

    /// Plan the template's example once typing pauses for [`SETTLE`].
    fn example_soon(self: &Rc<Self>) {
        if let Some(id) = self.soon.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(SETTLE, move || {
            if let Some(output) = weak.upgrade() {
                output.soon.take();
                output.example();
            }
        });
        self.soon.replace(Some(id));
    }

    /// Show the name the template gives the first photo, or in the error colour why it gives
    /// none, planned on a worker as a batch names it.
    fn example(self: &Rc<Self>) {
        let Some((_, _, first)) = &self.template else {
            return;
        };
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let (first, opts) = (first.clone(), self.options());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let named = off_thread("template", move || {
                export::destinations(&[first], Path::new(""), &opts).pop()
            })
            .await
            .flatten();
            let Some(output) = weak.upgrade().filter(|o| o.ticket.get() == ticket) else {
                return;
            };
            let Some((_, example, _)) = &output.template else {
                return;
            };
            match named {
                Some(Ok(name)) => {
                    example.set_label(&format!("The first photo becomes {}", name.display()));
                    example.remove_css_class("error");
                }
                Some(Err(e)) => {
                    example.set_label(&e.to_string());
                    example.add_css_class("error");
                }
                None => example.set_label(""),
            }
        });
    }

    /// Pick the preset `name`, as the preset export drill does.
    #[cfg(feature = "bench")]
    pub fn pick_preset(&self, name: &str) {
        self.fill_presets(Some(name));
    }
}
