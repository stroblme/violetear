//! The rows a save shares, in Save As and in the batch dialog: an export preset to start from,
//! the folder, the format and a JPEG's quality, the size, what metadata goes along and a
//! watermark, with Save as Preset… and Delete beside the preset.
//!
//! Picking a preset fills the rows, which stay editable, and None puts back what a save does
//! without one, while the dialog starts at the preset the library's last save picked. The batch
//! dialog adds the preset's name template, with the name it gives the first photo planned on a
//! worker as it is typed. Each save is planned so, and the dialog's button reads Overwrite where
//! it would write over a file, which only that plan lets it do.

use super::save::numbered;
use crate::start::{abbreviate, named_row};
use crate::window::Window;
use crate::work::{Later, off_thread};
use adw::prelude::*;
use colibri_core::Error;
use colibri_core::export::{
    self, Corner, ExportOptions, ExportPreset, Format, Metadata, NameFields, Size, Watermark,
};
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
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
/// How long typing in the template pauses before its example is planned again.
const SETTLE: Duration = Duration::from_millis(200);

/// Where the export preset last saved with in `window`'s library is kept, with the session's other
/// state of that library and not in the config, `None` for a window with no library.
fn preset_file(window: &Window) -> Option<PathBuf> {
    let library = window.library().filter(|_| !window.loose.get())?;
    Some(crate::palette::state_file(
        Path::new(&library.address()),
        "export-preset",
    ))
}

/// The export preset last saved with in `window`'s library, which may have been deleted since.
fn remembered(window: &Window) -> Option<String> {
    let name = std::fs::read_to_string(preset_file(window)?).ok()?;
    Some(name.trim().to_string()).filter(|name| !name.is_empty())
}

/// What a save writes.
pub enum Target {
    /// Save As's one photo under the name typed, which starts as `.0`, from its file here, `None`
    /// in a library elsewhere.
    One(String, Option<PathBuf>),
    /// The batch's photos, each named by the template.
    Batch(Vec<PathBuf>),
}

/// The folder, the name or template and the extension a save is planned by.
type Plan = (PathBuf, String, &'static str);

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
    /// The watermark's colour, a button on its row.
    color_row: adw::ActionRow,
    color: gtk::ColorDialogButton,
    target: Target,
    /// Save As's name or the batch's name template, and under it the name the batch gives its
    /// first photo, or why a save gives none.
    name: adw::EntryRow,
    example: gtk::Label,
    /// The dialog's Save button, which reads Overwrite where the save would write over a file.
    save: gtk::Button,
    /// The newest plan landed, and whether its save would write over a file.
    planned: RefCell<Option<(Plan, bool)>>,
    /// Says under the preset that a preset saves in sRGB, while one is picked for a photo in a
    /// colour space of its own (`own_space`), which Save As learns once the dialog is up.
    space: gtk::Label,
    own_space: Cell<bool>,
    /// What the batch's names are made from, read by the first plan for all while the dialog is
    /// open.
    fields: Arc<NameFields>,
    /// The watermark's size and margin, kept from the preset picked, as no row edits them.
    mark_shape: Cell<(f32, f32)>,
    /// Counts the plans asked for, so only the newest lands.
    ticket: Cell<u64>,
    soon: Later,
    window: Weak<Window>,
}

impl Output {
    /// The rows of a save of `target` into `folder`, which `save` saves by.
    pub fn new(
        window: &Rc<Window>,
        folder: PathBuf,
        target: Target,
        save: &gtk::Button,
    ) -> Rc<Output> {
        let preset = adw::ComboRow::builder().title("Export Preset").build();
        let keep = gtk::Button::builder()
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
        preset.add_suffix(&keep);
        preset.add_suffix(&delete);
        let folder_row = named_row("Folder", &abbreviate(&folder));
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
        let color = gtk::ColorDialogButton::builder()
            .dialog(
                &gtk::ColorDialog::builder()
                    .title("Watermark Color")
                    .with_alpha(false)
                    .build(),
            )
            .rgba(&gdk::RGBA::WHITE)
            .valign(gtk::Align::Center)
            .build();
        let color_row = adw::ActionRow::builder().title("Color").build();
        color_row.add_suffix(&color);
        color_row.set_activatable_widget(Some(&color));
        let (title, text) = match &target {
            Target::One(name, _) => ("Name", name.clone()),
            Target::Batch(_) => ("Name Template", ExportOptions::default().template),
        };
        let name = adw::EntryRow::builder().title(title).text(text).build();
        // Save As shows it only to say why it cannot save.
        let example = gtk::Label::builder()
            .visible(matches!(target, Target::Batch(_)))
            .xalign(0.0)
            .wrap(true)
            .margin_top(6)
            .css_classes(["caption", "dimmed"])
            .build();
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
        for row in [
            corner.upcast_ref::<gtk::Widget>(),
            opacity.upcast_ref(),
            color_row.upcast_ref(),
        ] {
            mark.bind_property("text", row, "sensitive")
                .transform_to(|_, text: String| Some(!text.trim().is_empty()))
                .sync_create()
                .build();
        }
        let space = gtk::Label::builder()
            .label("Presets save in sRGB, and None keeps the photo’s own color space.")
            .visible(false)
            .xalign(0.0)
            .wrap(true)
            .margin_top(6)
            .css_classes(["caption", "dimmed"])
            .build();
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
            color_row,
            color,
            target,
            name,
            example,
            save: save.clone(),
            planned: RefCell::default(),
            space,
            own_space: Cell::new(false),
            fields: Arc::default(),
            mark_shape: Cell::new((Watermark::default().size, Watermark::default().margin)),
            ticket: Cell::new(0),
            soon: Later::default(),
            window: Rc::downgrade(window),
        });
        output.fill_presets(remembered(window).as_deref());
        if let Target::One(name, Some(source)) = &output.target {
            let text = format!("{name}{}", output.numbered(source));
            output.name.set_text(&text);
        }
        output.connect(window, &keep);
        output.plan();
        output
    }

    fn connect(self: &Rc<Self>, window: &Rc<Window>, keep: &gtk::Button) {
        let weak = Rc::downgrade(self);
        self.preset.connect_selected_notify(move |_| {
            if let Some(output) = weak.upgrade() {
                output.pick();
                output.note_space();
            }
        });
        let weak = Rc::downgrade(self);
        keep.connect_clicked(move |_| {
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
            // The default `edited` is made by the first save, so the chooser opens above it.
            let folder = output.folder.borrow().clone();
            let there = folder.ancestors().find(|p| p.is_dir()).unwrap_or(&folder);
            let file = gio::File::for_path(there);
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
                            output.plan();
                        }
                    },
                );
        });
        let weak = Rc::downgrade(self);
        self.name.connect_changed(move |_| {
            if let Some(output) = weak.upgrade() {
                output.plan_soon();
            }
        });
        let weak = Rc::downgrade(self);
        self.format.connect_selected_notify(move |_| {
            if let Some(output) = weak.upgrade() {
                output.plan_soon();
            }
        });
    }

    /// Add the rows to `page`, the preset first, the name heading the file's group, a template in
    /// a group of its own so its example reads as its own, and the watermark last.
    pub fn add_to(&self, page: &adw::PreferencesPage) {
        let preset = adw::PreferencesGroup::new();
        preset.add(&self.preset);
        preset.add(&self.space);
        let batch = matches!(self.target, Target::Batch(_));
        let template = adw::PreferencesGroup::builder().visible(batch).build();
        let file = adw::PreferencesGroup::new();
        let named = if batch { &template } else { &file };
        named.add(&self.name);
        file.add(&self.folder_row);
        named.add(&self.example);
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
        mark.add(&self.color_row);
        for group in [preset, template, file, format, mark] {
            page.add(&group);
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
        let rgba = self.color.rgba();
        let watermark = (!text.is_empty()).then(|| Watermark {
            text,
            size: mark_size,
            opacity: (self.opacity.value() / 100.0) as f32,
            corner: CORNERS[(self.corner.selected() as usize).min(3)].1,
            margin,
            color: [rgba.red(), rgba.green(), rgba.blue()].map(|v| (v * 255.0).round() as u8),
        });
        let template = match &self.target {
            Target::Batch(_) => self.name.text().trim().to_string(),
            Target::One(..) => self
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

    /// Take whether the photo is in a colour space of its own, which a preset turns into sRGB.
    pub fn knows_space(&self, own: bool) {
        self.own_space.set(own);
        self.note_space();
    }

    fn note_space(&self) {
        let shown = self.own_space.get() && self.preset.selected() > 0;
        self.space.set_visible(shown);
    }

    /// The options the rows save with, in sRGB where an export preset is picked and in the
    /// original's own space otherwise, writing over files only where the newest plan, made for
    /// the folder, name and format the rows say now, found the save would.
    pub fn options(&self) -> ExportOptions {
        let mut opts = self.preset("").options();
        opts.srgb = self.chosen().is_some();
        opts.overwrite =
            matches!(&*self.planned.borrow(), Some((plan, true)) if *plan == self.wanted());
        opts
    }

    /// Where Save As saves, `None` for a batch or while no name is typed.
    pub fn dest(&self) -> Option<PathBuf> {
        let (folder, name, ext) = self.wanted();
        let one = matches!(self.target, Target::One(..)) && !name.is_empty();
        one.then(|| folder.join(format!("{name}.{ext}")))
    }

    /// The folder, the name or template and the extension the rows say now.
    fn wanted(&self) -> Plan {
        let name = self.name.text().trim().to_string();
        (
            self.folder.borrow().clone(),
            name,
            self.format().extensions()[0],
        )
    }

    /// What follows the name of the photo at `source` in the one the save starts at
    /// ([`numbered`]).
    fn numbered(&self, source: &Path) -> String {
        let (folder, _, ext) = self.wanted();
        numbered(source, &folder, ext)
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
            template: ExportOptions::default().template,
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
        let [r, g, b] = mark.color.map(|v| f32::from(v) / 255.0);
        self.color.set_rgba(&gdk::RGBA::new(r, g, b, 1.0));
        self.mark_shape.set((mark.size, mark.margin));
        if let Target::Batch(sources) = &self.target {
            let mut template = preset.template;
            // Named after itself alone, a photo beside itself would be saved over itself.
            if template == ExportOptions::default().template {
                template += &sources
                    .first()
                    .map(|s| self.numbered(s))
                    .unwrap_or_default();
            }
            self.name.set_text(&template);
        }
    }

    /// Ask for a name and save the rows as a preset under it, in place of one of that name.
    fn save_preset(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let dialog = crate::albums::ask_name(
            "Save Export Preset",
            "",
            &self.chosen().map(|p| p.name).unwrap_or_default(),
            "_Save",
            self.names.borrow().clone(),
            |name| !name.is_empty(),
            move |name| {
                if let Some(output) = weak.upgrade() {
                    output.store(output.preset(&name));
                }
            },
        );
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
            .heading(format!("Delete the Export Preset {name}?"))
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

    /// Plan the save once typing pauses for [`SETTLE`].
    fn plan_soon(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.soon.after(SETTLE, move || {
            if let Some(output) = weak.upgrade() {
                output.plan();
            }
        });
    }

    /// Plan the save on a worker as it would name its files, then say Overwrite on the button
    /// where it would write over one, and show the name the batch gives its first photo, or in
    /// the error colour why it gives none or why the save would write a photo over itself, which
    /// leaves Save As nothing to save.
    fn plan(self: &Rc<Self>) {
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let wanted = self.wanted();
        let (folder, name, ext) = wanted.clone();
        let opts = self.preset("").options();
        let (one, sources) = match &self.target {
            Target::One(_, source) => (true, source.iter().cloned().collect()),
            Target::Batch(sources) => (false, sources.clone()),
        };
        let fields = self.fields.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let planned = off_thread("plan", move || {
                let dests = match one {
                    false => export::destinations(&sources, &fields, &folder, &opts),
                    true if name.is_empty() => Vec::new(),
                    true => {
                        let dest = folder.join(format!("{name}.{ext}"));
                        match sources.first().is_some_and(|s| export::same_file(s, &dest)) {
                            true => vec![Err(Error::Itself(name))],
                            false => vec![Ok(dest)],
                        }
                    }
                };
                let taken = dests.iter().flatten().any(|dest| export::taken(dest));
                // A photo saved over itself is said before the first photo's name.
                let shown = (dests.iter().find(|d| matches!(d, Err(Error::Itself(_)))))
                    .or(dests.first())
                    .cloned();
                (shown, taken)
            });
            let Some((shown, taken)) = planned.await else {
                return;
            };
            let Some(output) = weak.upgrade().filter(|o| o.ticket.get() == ticket) else {
                return;
            };
            let folder = wanted.0.clone();
            output.planned.replace(Some((wanted, taken)));
            output
                .save
                .set_label(if taken { "_Overwrite" } else { "_Save" });
            let (said, error) = match shown {
                Some(Ok(dest)) => {
                    let name = dest.strip_prefix(&folder).unwrap_or(&dest).display();
                    (format!("The first photo becomes {name}"), false)
                }
                Some(Err(Error::Itself(_))) if one => (
                    "Use Overwrite Original for the photo itself".to_string(),
                    true,
                ),
                Some(Err(e)) => (e.to_string(), true),
                None => (String::new(), false),
            };
            output.example.set_label(&said);
            output.example.set_visible(!one || error);
            match error {
                true => output.example.add_css_class("error"),
                false => output.example.remove_css_class("error"),
            }
            output.save.set_sensitive(!(one && error));
        });
    }

    /// Keep the preset picked, or None, for the next save in the library, as the save starts. A
    /// name that cannot be kept is only said in the log, as it is a convenience.
    pub fn remember(&self) {
        let Some(file) = self.window.upgrade().as_deref().and_then(preset_file) else {
            return;
        };
        let name = self.chosen().map(|p| p.name).unwrap_or_default();
        let written = (file.parent().map_or(Ok(()), std::fs::create_dir_all))
            .and_then(|()| std::fs::write(&file, name));
        if let Err(e) = written {
            tracing::warn!("Cannot keep the export preset in {}: {e}", file.display());
        }
    }

    /// The preset picked, or `None` for None, for the preset export drill.
    #[cfg(feature = "bench")]
    pub fn picked(&self) -> Option<String> {
        self.chosen().map(|p| p.name)
    }

    /// The note under the preset where it shows, as the preset export drill reads it.
    #[cfg(feature = "bench")]
    pub fn space_note(&self) -> Option<String> {
        self.space.is_visible().then(|| self.space.label().into())
    }

    /// Pick the preset `name`, as the preset export drill does.
    #[cfg(feature = "bench")]
    pub fn pick_preset(&self, name: &str) {
        self.fill_presets(Some(name));
    }
}
