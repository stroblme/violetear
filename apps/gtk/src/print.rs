//! Printing (`Ctrl+P`): the current photos through `GtkPrintOperation`, one photo a page, each
//! page turned to the photo's shape and the photo fitted to its printable area and centred, or
//! cropped to fill it as the dialog's Layout tab may ask.
//!
//! A page is drawn once the dialog has said which printer and paper. `draw-page` defers its
//! drawing while the core renders the photo whole with its edits on a worker, shrunk to the
//! printable area at the printer's resolution and never under 300 dpi (core `print`), and draws
//! it with cairo as it lands. An export to a PDF draws the same pages without a dialog, which is
//! how the print drill tests it under Xvfb.

use crate::decodes;
use crate::item::Item;
use crate::source::Source;
use crate::statusbar::Operation;
use crate::window::Window;
use crate::work::off_thread;
use colibri_core::develop::{Params, geometry};
use colibri_core::{decode, print};
use gtk::prelude::*;
use gtk::{cairo, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// The least resolution a photo is rendered at, since a PDF's 72 points to the inch are its unit
/// and not a resolution.
const DPI: f64 = 300.0;

thread_local! {
    /// The printer and settings last printed with, which the next print starts from.
    static SETTINGS: RefCell<Option<gtk::PrintSettings>> = const { RefCell::new(None) };
    /// Whether the last print filled its pages.
    static FILL: Cell<bool> = const { Cell::new(false) };
}

/// A photo to print.
struct Page {
    /// The library it is in, which fetches it where it is elsewhere.
    library: Arc<Source>,
    rel: String,
    name: String,
    params: Params,
    /// Whether the photo, as its edits leave it, is wider than tall.
    landscape: bool,
}

/// Print the current photos, asking where and how in the print dialog.
pub fn print(window: &Rc<Window>) {
    if let Some(op) = operation(window, &window.current(), None) {
        run(window, &op, gtk::PrintOperationAction::PrintDialog);
    }
}

/// Run `op` as `action`, saying why if it cannot start. An export to a PDF runs to its end
/// before this returns, and a print once the dialog is answered.
pub fn run(window: &Window, op: &gtk::PrintOperation, action: gtk::PrintOperationAction) {
    if let Err(e) = op.run(action, Some(&window.window)) {
        window.toast(&format!("Cannot print: {}", e.message()));
    }
}

/// The operation that prints `items`, one a page, filling each page with `fill` or as the last
/// print did, which says how it went in `done`. RAW, HEIF and video files are left out, and with
/// nothing left there is none.
pub fn operation(
    window: &Rc<Window>,
    items: &[Item],
    fill: Option<bool>,
) -> Option<gtk::PrintOperation> {
    let library = window.library()?;
    let (printable, left): (Vec<&Item>, Vec<&Item>) =
        (items.iter()).partition(|item| decode::decodes(item.rel().as_ref()));
    if printable.is_empty() {
        window.toast(match items.is_empty() {
            true => "Select the photos to print first",
            false => "Cannot print RAW, HEIF or video files yet",
        });
        return None;
    }
    let pages: Rc<Vec<Page>> = Rc::new(
        (printable.iter())
            .map(|item| page(window, item, &library))
            .collect(),
    );
    let job = match pages.len() {
        1 => pages[0].name.clone(),
        n => format!("{n} Photos"),
    };
    let op = gtk::PrintOperation::builder()
        .n_pages(pages.len() as i32)
        .job_name(job)
        .unit(gtk::Unit::Points)
        .allow_async(true)
        .custom_tab_label("Layout")
        .build();
    if let Some(settings) = SETTINGS.with_borrow(Clone::clone) {
        op.set_print_settings(Some(&settings));
    }
    let fill = Rc::new(Cell::new(fill.unwrap_or(FILL.get())));
    let failed: Rc<RefCell<Vec<String>>> = Rc::default();
    let turned = pages.clone();
    op.connect_request_page_setup(move |_, _, n, setup| {
        if let Some(page) = turned.get(n as usize) {
            setup.set_orientation(match page.landscape {
                true => gtk::PageOrientation::Landscape,
                false => gtk::PageOrientation::Portrait,
            });
        }
    });
    let chosen = fill.clone();
    op.connect_create_custom_widget(move |_| {
        let tab = layout(&chosen);
        // GTK takes over a reference to what the handler returns, while gtk4-rs 0.11 hands it a
        // pointer it does not own, so one reference is given up here for GTK to hold.
        std::mem::forget(tab.clone());
        Some(tab.upcast())
    });
    // The operation bar fills by the pages drawn.
    let busy: Rc<RefCell<Option<Operation>>> = Rc::default();
    let (held, weak) = (busy.clone(), Rc::downgrade(window));
    op.connect_begin_print(move |_, _| {
        held.replace(weak.upgrade().map(|w| w.busy.start()));
    });
    let held = busy.clone();
    op.connect_end_print(move |_, _| drop(held.take()));
    let (drawn, filled, failures) = (pages.clone(), fill.clone(), failed.clone());
    op.connect_draw_page(move |op, context, n| {
        if let Some(page) = drawn.get(n as usize) {
            if let Some(busy) = &*busy.borrow() {
                busy.fill(f64::from(n) / drawn.len() as f64);
            }
            draw_page(op, context, page, filled.get(), &failures);
        }
    });
    let weak = Rc::downgrade(window);
    op.connect_done(move |op, result| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        match result {
            gtk::PrintOperationResult::Error => {
                let why = op.error().map(|e| e.message().to_string());
                window.toast(&format!("Cannot print: {}", why.unwrap_or_default()));
            }
            gtk::PrintOperationResult::Apply => {
                SETTINGS.set(op.print_settings());
                FILL.set(fill.get());
            }
            _ => {}
        }
        if let Some(why) = failed.borrow().first() {
            window.toast(why);
        }
    });
    match left.len() {
        0 => {}
        1 => window.toast("Left out one file colibri cannot print yet"),
        n => window.toast(&format!("Left out {n} files colibri cannot print yet")),
    }
    Some(op)
}

/// `item` as a page: its file, its edits and the shape they leave it.
fn page(window: &Window, item: &Item, library: &Arc<Source>) -> Page {
    let rel = item.rel();
    let params = window.edit.params(&rel);
    // A photo whose size is unknown prints upright.
    let (w, h) = decodes::upright(&item.photo().exif).unwrap_or((2, 3));
    let (w, h) = geometry::frame_size(w as u32, h as u32, &params.geometry);
    Page {
        library: library.clone(),
        name: rel.rsplit('/').next().unwrap_or(&rel).to_string(),
        rel,
        params,
        landscape: w > h,
    }
}

/// The Layout tab: whether each photo fits its page or fills it.
fn layout(fill: &Rc<Cell<bool>>) -> gtk::Box {
    let heading = gtk::Label::builder()
        .label("Each Photo")
        .halign(gtk::Align::Start)
        .css_classes(["heading"])
        .build();
    let fit = gtk::CheckButton::with_label("Fit in the page");
    let fills = gtk::CheckButton::with_label("Fill the page, cropping the edges");
    fills.set_group(Some(&fit));
    fit.set_active(!fill.get());
    fills.set_active(fill.get());
    let fill = fill.clone();
    fills.connect_toggled(move |button| fill.set(button.is_active()));
    let tab = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(12)
        .margin_end(12)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    tab.append(&heading);
    tab.append(&fit);
    tab.append(&fills);
    tab
}

/// Draw `page` on the page `context` holds once the core has rendered it on a worker, at the
/// printer's resolution but never under [`DPI`], noting in `failed` why it could not be.
fn draw_page(
    op: &gtk::PrintOperation,
    context: &gtk::PrintContext,
    page: &Page,
    fill: bool,
    failed: &Rc<RefCell<Vec<String>>>,
) {
    op.set_defer_drawing();
    let resolution = op.print_settings().map_or(0, |s| s.resolution());
    let dpi = DPI.max(f64::from(resolution)).max(context.dpi_x());
    tracing::debug!(context = context.dpi_x(), resolution, dpi, "drawing a page");
    let pixels = |points: f64| (points / 72.0 * dpi).round().max(1.0) as u32;
    let area = (pixels(context.width()), pixels(context.height()));
    let (library, rel, params) = (page.library.clone(), page.rel.clone(), page.params.clone());
    let (op, context, failed) = (op.clone(), context.clone(), failed.clone());
    let name = page.name.clone();
    glib::spawn_future_local(async move {
        let rendered = off_thread("print", move || {
            let path = library.file(&rel).map_err(|e| e.to_string())?;
            let printed = print::render(&path, &params, area, fill).map_err(|e| e.to_string())?;
            Ok::<_, String>((printed.width, printed.height, on_paper(&printed.rgba)))
        })
        .await;
        let drawn = match rendered {
            Some(Ok(image)) => paint(&context, image, fill).map_err(|e| e.to_string()),
            Some(Err(e)) => Err(e),
            None => Err("its renderer stopped".to_string()),
        };
        if let Err(why) = drawn {
            failed
                .borrow_mut()
                .push(format!("Cannot print {name}: {why}"));
        }
        op.draw_page_finish();
    });
}

/// Straight RGBA as cairo's opaque RGB, its pixels laid over the white of the paper.
fn on_paper(rgba: &[u8]) -> Vec<u8> {
    let (pixels, _) = rgba.as_chunks::<4>();
    (pixels.iter())
        .flat_map(|&[r, g, b, a]| {
            let over = |c: u8| {
                let (c, a) = (u32::from(c), u32::from(a));
                (c * a + 255 * (255 - a) + 127) / 255
            };
            (0xff00_0000 | over(r) << 16 | over(g) << 8 | over(b)).to_ne_bytes()
        })
        .collect()
}

/// Draw `image`, its width, height and cairo RGB bytes, fitted to the printable area or covering
/// it with `fill`, centred and cut at the area's edges.
fn paint(
    context: &gtk::PrintContext,
    (width, height, bytes): (u32, u32, Vec<u8>),
    fill: bool,
) -> Result<(), cairo::Error> {
    let (w, h) = (width as i32, height as i32);
    let surface = cairo::ImageSurface::create_for_data(bytes, cairo::Format::Rgb24, w, h, w * 4)?;
    let cr = context.cairo_context();
    let (pw, ph) = (context.width(), context.height());
    let (x, y) = (pw / f64::from(width), ph / f64::from(height));
    let scale = match fill {
        true => x.max(y),
        false => x.min(y),
    };
    cr.save()?;
    cr.rectangle(0.0, 0.0, pw, ph);
    cr.clip();
    cr.translate(
        (pw - f64::from(width) * scale) / 2.0,
        (ph - f64::from(height) * scale) / 2.0,
    );
    cr.scale(scale, scale);
    cr.set_source_surface(&surface, 0.0, 0.0)?;
    cr.paint()?;
    cr.restore()
}

#[cfg(test)]
mod tests {
    use super::on_paper;

    #[test]
    fn a_pixel_is_laid_over_white_paper() {
        let bgrx = |p: [u8; 4]| u32::from_ne_bytes(on_paper(&p).try_into().unwrap());
        assert_eq!(bgrx([10, 20, 30, 255]), 0xff0a_141e);
        assert_eq!(bgrx([0, 0, 0, 0]), 0xffff_ffff);
        assert_eq!(bgrx([0, 0, 0, 128]), 0xff7f_7f7f);
    }
}
