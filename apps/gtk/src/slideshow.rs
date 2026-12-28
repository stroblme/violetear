//! The slideshow (`F5`): the grid's selection, or the loupe's or compare's photos while that view
//! is in front, or the grid's whole list from the current photo where that is one photo or none,
//! shown one photo at a time fullscreen on black, crossfading to the next after the interval
//! Preferences sets.
//!
//! It is a window of its own over the main one, so ending it leaves the main window as it was.
//! Each photo is decoded at the monitor's size on a worker with its edits rendered through the
//! engine, as the loupe shows it, and the photos either side of the one shown are decoded while
//! it shows, so a crossfade waits only on a photo that takes longer than the interval. Space
//! pauses, Left and Right step, Escape ends it, and the pointer hides after a moment still.
//! Videos are left out.

use crate::decodes;
use crate::item::Item;
use crate::source::Source;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use violetear_core::develop::{LensInfo, Params, Pipeline};
use violetear_core::{Kind, decode};

/// How long the pointer and the close button stay once the pointer stops.
const POINTER: Duration = Duration::from_secs(2);
/// The longest crossfade, held to half the interval for a short one.
const FADE_MS: u32 = 600;

thread_local! {
    /// The slideshow showing, which its window's handlers reach weakly.
    static SHOWING: RefCell<Option<Rc<Slideshow>>> = const { RefCell::new(None) };
}

/// A photo of the slideshow: its file, and the adjustments and lens it is rendered with.
#[derive(Clone)]
struct Slide {
    /// The library it is in, which fetches it where it is elsewhere.
    library: Arc<Source>,
    rel: String,
    params: Params,
    lens: LensInfo,
}

pub struct Slideshow {
    window: gtk::Window,
    /// Two pictures shown in turn, the next photo going into the one hidden.
    stack: gtk::Stack,
    pictures: [gtk::Picture; 2],
    /// Says the slideshow is paused, that videos were left out or that a photo cannot be shown.
    notice: gtk::Label,
    close: gtk::Revealer,
    slides: Vec<Slide>,
    interval: Duration,
    /// The longest side each photo is decoded at, the monitor's.
    edge: u32,
    /// The photo shown, by its place in `slides`.
    at: Cell<usize>,
    /// What is decoded, of the photo shown and those either side, by place, or why it cannot be.
    decoded: RefCell<HashMap<usize, Result<gdk::Texture, String>>>,
    asked: RefCell<HashSet<usize>>,
    /// The photo to show once its decode lands, since its turn came first.
    waiting: Cell<Option<usize>>,
    paused: Cell<bool>,
    /// What the first photo's notice says, that videos were left out.
    first_note: RefCell<Option<String>>,
    timer: RefCell<Option<glib::SourceId>>,
    /// Hides the pointer once it has been still for [`POINTER`].
    still: RefCell<Option<glib::SourceId>>,
    /// When each photo was put up, and whether its decode was ready by its turn.
    #[cfg(feature = "bench")]
    transitions: RefCell<Vec<(std::time::Instant, bool)>>,
}

/// Start the slideshow on the photos the view in front shows or the grid selects
/// (`Window::viewed`), or on the grid's photos from the current one where that is one photo or
/// none.
pub fn start(window: &Rc<Window>) {
    if let Some(show) = SHOWING.with_borrow(Clone::clone) {
        return show.window.present();
    }
    let (Some(grid), Some(library)) = (window.grid(), window.library()) else {
        return;
    };
    let selected = window.viewed();
    let (items, first) = match selected.len() {
        2.. => (selected, None),
        _ => (grid.items().collect(), window.current().first().cloned()),
    };
    let (videos, items): (Vec<Item>, Vec<Item>) =
        (items.into_iter()).partition(|item| item.photo().kind == Kind::Video);
    if items.is_empty() {
        return window.toast("No photos to show");
    }
    let at = (first.and_then(|first| items.iter().position(|i| *i == first))).unwrap_or(0);
    let slides = (items.iter())
        .map(|item| Slide {
            library: library.clone(),
            rel: item.rel(),
            params: window.edit.params(&item.rel()),
            lens: LensInfo::from(&item.photo().exif),
        })
        .collect();
    let seconds = window.shell.config.borrow().slideshow_interval_s;
    let show = Slideshow::new(window, slides, interval(seconds));
    show.first_note.replace(match videos.len() {
        0 => None,
        1 => Some("A video is left out".to_string()),
        n => Some(format!("{n} videos are left out")),
    });
    SHOWING.set(Some(show.clone()));
    // The loupe stays on screen under the slideshow, so its video would play on.
    if let Some(loupe) = window.loupe() {
        loupe.pause_video();
    }
    show.window.present();
    show.show(at);
}

impl Slideshow {
    fn new(window: &Window, slides: Vec<Slide>, interval: Duration) -> Rc<Slideshow> {
        let pictures = [(); 2].map(|_| {
            gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Contain)
                .build()
        });
        let fade = FADE_MS.min(interval.as_millis() as u32 / 2);
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(fade)
            .build();
        for picture in &pictures {
            stack.add_child(picture);
        }
        let notice = gtk::Label::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(24)
            .visible(false)
            .can_target(false)
            .css_classes(["osd", "violetear-badge", "heading"])
            .build();
        // Never the keyboard's, so Space pauses rather than press it.
        let button = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("End Slideshow")
            .can_focus(false)
            .css_classes(["osd", "circular"])
            .build();
        let close = gtk::Revealer::builder()
            .child(&button)
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(12)
            .margin_end(12)
            .build();
        let overlay = gtk::Overlay::builder().child(&stack).build();
        overlay.add_overlay(&notice);
        overlay.add_overlay(&close);
        let win = gtk::Window::builder()
            .title("Slideshow")
            .transient_for(&window.window)
            .destroy_with_parent(true)
            .child(&overlay)
            .build();
        win.add_css_class("violetear-slideshow");
        // Sized to the monitor too, where no window manager makes it fullscreen.
        let display = WidgetExt::display(&window.window);
        let monitor = (window.window.surface()).and_then(|s| display.monitor_at_surface(&s));
        match monitor {
            Some(monitor) => {
                let area = monitor.geometry();
                win.set_default_size(area.width(), area.height());
                win.fullscreen_on_monitor(&monitor);
            }
            None => win.fullscreen(),
        }
        let show = Rc::new(Slideshow {
            window: win,
            stack,
            pictures,
            notice,
            close,
            slides,
            interval,
            edge: decodes::edge(&window.window),
            at: Cell::new(0),
            decoded: RefCell::default(),
            asked: RefCell::default(),
            waiting: Cell::new(None),
            paused: Cell::new(false),
            first_note: RefCell::default(),
            timer: RefCell::default(),
            still: RefCell::default(),
            #[cfg(feature = "bench")]
            transitions: RefCell::default(),
        });
        show.connect(&button);
        show.hide_pointer();
        show
    }

    fn connect(self: &Rc<Self>, button: &gtk::Button) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(show) if show.key(key) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.window.add_controller(keys);
        // GTK also reports motion when what lies under a pointer at rest changes, so only an
        // event that moved the pointer counts.
        let motion = gtk::EventControllerMotion::new();
        let (weak, last) = (Rc::downgrade(self), Cell::new(None));
        motion.connect_motion(move |_, x, y| {
            if last.replace(Some((x, y))) != Some((x, y))
                && let Some(show) = weak.upgrade()
            {
                show.show_pointer();
            }
        });
        self.window.add_controller(motion);
        let win = self.window.downgrade();
        button.connect_clicked(move |_| {
            if let Some(win) = win.upgrade() {
                win.close();
            }
        });
        // Let go of the slideshow as its window goes, by Escape, the button or the main window,
        // each of which unmaps it.
        let weak = Rc::downgrade(self);
        self.window.connect_unmap(move |_| {
            if let Some(show) = weak.upgrade() {
                for source in [show.timer.take(), show.still.take()].into_iter().flatten() {
                    source.remove();
                }
            }
            SHOWING.take();
        });
    }

    /// Escape ends the slideshow, Space pauses it and Left and Right step.
    fn key(self: &Rc<Self>, key: gdk::Key) -> bool {
        use gdk::Key;
        match key {
            Key::Escape => self.window.close(),
            Key::space | Key::KP_Space => self.toggle_pause(),
            Key::Left | Key::KP_Left => self.step(-1),
            Key::Right | Key::KP_Right => self.step(1),
            _ => return false,
        }
        true
    }

    /// Show the photo `by` places on, round from the last to the first.
    fn step(self: &Rc<Self>, by: isize) {
        let n = self.slides.len() as isize;
        self.show((self.at.get() as isize + by).rem_euclid(n) as usize);
    }

    /// Show the photo at `at` once it is decoded, crossfading from the one before, decode those
    /// either side and give it the interval.
    fn show(self: &Rc<Self>, at: usize) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        self.at.set(at);
        let decoded = self.decoded.borrow().get(&at).cloned();
        let Some(decoded) = decoded else {
            self.waiting.set(Some(at));
            self.decode(at);
            return;
        };
        #[cfg(feature = "bench")]
        (self.transitions.borrow_mut())
            .push((std::time::Instant::now(), self.waiting.get() != Some(at)));
        self.waiting.set(None);
        let visible = self.stack.visible_child();
        let hidden = (self.pictures.iter())
            .find(|p| visible.as_ref() != Some(p.upcast_ref()))
            .expect("two pictures, one shown");
        hidden.set_paintable(decoded.as_ref().ok());
        self.stack.set_visible_child(hidden);
        let failed = decoded.err().map(|why| {
            let rel = &self.slides[at].rel;
            let name = rel.rsplit('/').next().unwrap_or(rel);
            format!("Can’t show {name}: {why}")
        });
        let note = failed.or_else(|| self.first_note.take());
        self.say(note.as_deref());
        self.ahead();
        self.schedule();
    }

    /// Step on once the interval is up, unless paused.
    fn schedule(self: &Rc<Self>) {
        if self.paused.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(self.interval, move || {
            if let Some(show) = weak.upgrade() {
                show.timer.take();
                show.step(1);
            }
        });
        self.timer.replace(Some(timer));
    }

    fn toggle_pause(self: &Rc<Self>) {
        let paused = !self.paused.get();
        self.paused.set(paused);
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        self.say(None);
        if !paused && self.waiting.get().is_none() {
            self.schedule();
        }
    }

    /// Say that the slideshow is paused, else `note`, else nothing.
    fn say(&self, note: Option<&str>) {
        let text = if self.paused.get() {
            Some("Paused")
        } else {
            note
        };
        self.notice.set_label(text.unwrap_or_default());
        self.notice.set_visible(text.is_some());
    }

    /// Decode the photos either side of the one shown, the next first, and let go of the rest.
    fn ahead(self: &Rc<Self>) {
        let (at, n) = (self.at.get(), self.slides.len());
        let (next, before) = ((at + 1) % n, (at + n - 1) % n);
        (self.decoded.borrow_mut()).retain(|i, _| [at, next, before].contains(i));
        self.decode(next);
        self.decode(before);
    }

    /// Decode the photo at `at` on a worker, unless it is held or on its way, and show it as it
    /// lands if its turn has come.
    fn decode(self: &Rc<Self>, at: usize) {
        if self.decoded.borrow().contains_key(&at) || !self.asked.borrow_mut().insert(at) {
            return;
        }
        let (slide, edge) = (self.slides[at].clone(), self.edge);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let rendered = off_thread("slideshow", move || render(&slide, edge)).await;
            let Some(show) = weak.upgrade() else {
                return;
            };
            show.asked.borrow_mut().remove(&at);
            let rendered = rendered.unwrap_or_else(|| Err("its decoder stopped".to_string()));
            show.decoded.borrow_mut().insert(at, rendered);
            if show.waiting.get() == Some(at) {
                show.show(at);
            }
        });
    }

    /// Show the pointer and the close button until the pointer has been still a moment.
    fn show_pointer(self: &Rc<Self>) {
        self.window.set_cursor(None);
        self.close.set_reveal_child(true);
        if let Some(still) = self.still.take() {
            still.remove();
        }
        let weak = Rc::downgrade(self);
        let still = glib::timeout_add_local_once(POINTER, move || {
            if let Some(show) = weak.upgrade() {
                show.still.take();
                show.hide_pointer();
            }
        });
        self.still.replace(Some(still));
    }

    fn hide_pointer(&self) {
        self.window.set_cursor_from_name(Some("none"));
        self.close.set_reveal_child(false);
    }

    /// The window, for `VIOLETEAR_BENCH_SLIDESHOW`'s picture.
    #[cfg(feature = "bench")]
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    /// Crossfade over three seconds, so a picture taken meanwhile catches one, for
    /// `VIOLETEAR_BENCH_SLIDESHOW=hold`.
    #[cfg(feature = "bench")]
    pub fn slow_fade(&self) {
        self.stack.set_transition_duration(3000);
    }

    /// When each photo was put up and whether its decode was ready by its turn, for
    /// `VIOLETEAR_BENCH_SLIDESHOW`.
    #[cfg(feature = "bench")]
    pub fn transitions(&self) -> Vec<(std::time::Instant, bool)> {
        self.transitions.borrow().clone()
    }
}

/// The slideshow showing, for `VIOLETEAR_BENCH_SLIDESHOW`.
#[cfg(feature = "bench")]
pub fn showing() -> Option<Rc<Slideshow>> {
    SHOWING.with_borrow(Clone::clone)
}

/// `slide` at most `edge` pixels either way, with its edits rendered as the loupe renders them, a
/// RAW from its development and from its embedded picture only where it does not develop.
fn render(slide: &Slide, edge: u32) -> Result<gdk::Texture, String> {
    let raw = Kind::of(slide.rel.as_ref()) == Some(Kind::Raw);
    let developed = (raw.then(|| slide.library.file(&slide.rel).ok()).flatten())
        .and_then(|file| decode::decode_scaled(&file, edge).ok());
    let (input, distance_m) = match developed {
        Some(developed) => {
            let distance = developed.subject_distance();
            (developed.pixels, distance)
        }
        None => {
            let (texture, pixels, _) = decodes::load(&slide.library, &slide.rel, edge)?;
            match pixels.filter(|_| slide.params != Params::default()) {
                Some((pixels, distance)) => (Arc::unwrap_or_clone(pixels), distance),
                None => return Ok(texture),
            }
        }
    };
    let lens = LensInfo {
        distance_m,
        ..slide.lens.clone()
    };
    let mut pipeline = Pipeline::new(input).with_lens(lens).with_raw(raw);
    Ok(decodes::texture(pipeline.render(&slide.params)))
}

/// The config's `slideshow_interval_s` as a slide's time, a tenth of a second for a NaN or one
/// smaller and a minute, where the Preferences row stops, for one larger, since
/// `Duration::from_secs_f64` panics on a NaN, a negative and one too large for a `Duration`.
fn interval(seconds: f64) -> Duration {
    let minute = Duration::from_secs(60);
    Duration::try_from_secs_f64(seconds.max(0.1)).map_or(minute, |slide| slide.min(minute))
}

/// The slideshow's black.
pub fn css() -> &'static str {
    ".violetear-slideshow { background-color: black; }"
}

#[cfg(test)]
mod tests {
    use super::*;
    use violetear_core::Library;

    #[test]
    fn an_interval_stays_within_a_tenth_and_a_minute() {
        assert_eq!(interval(2.5), Duration::from_millis(2500));
        assert_eq!(interval(0.0), Duration::from_millis(100));
        assert_eq!(interval(-1.0), Duration::from_millis(100));
        assert_eq!(interval(f64::NAN), Duration::from_millis(100));
        assert_eq!(interval(f64::INFINITY), Duration::from_secs(60));
        assert_eq!(interval(1e20), Duration::from_secs(60));
    }

    /// The EF 100 mm macro darkens its corners less for a subject at 0.3 m than for one far away,
    /// so the photo whose EXIF states that distance has them brightened less.
    #[test]
    fn a_photos_vignetting_is_corrected_for_the_distance_its_decode_read() {
        let (photos, cache) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        // SubjectDistance alone, a rational at 44 in the Exif directory at 26.
        let mut exif =
            b"MM\0\x2a\0\0\0\x08\0\x01\x87\x69\0\x04\0\0\0\x01\0\0\0\x1a\0\0\0\0".to_vec();
        exif.extend(b"\0\x01\x92\x06\0\x05\0\0\0\x01\0\0\0\x2c\0\0\0\0\0\0\0\x03\0\0\0\x0a");
        for (name, exif) in [("near.jpg", Some(exif)), ("far.jpg", None)] {
            let mut file = std::fs::File::create(photos.path().join(name)).unwrap();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut file);
            if let Some(exif) = exif {
                image::ImageEncoder::set_exif_metadata(&mut encoder, exif).unwrap();
            }
            let grey = image::RgbImage::from_pixel(48, 32, image::Rgb([80; 3]));
            encoder.encode_image(&grey).unwrap();
        }
        let library = Library::open_once_at(photos.path(), cache.path()).unwrap();
        let library = Arc::new(Source::Local(library));
        let corner = |rel: &str| {
            let mut params = Params::default();
            params.lens.enabled = true;
            let slide = Slide {
                library: library.clone(),
                rel: rel.to_string(),
                params,
                lens: LensInfo {
                    make: "Canon".into(),
                    model: "Canon EOS 5D Mark III".into(),
                    lens: "EF100mm f/2.8L Macro IS USM".into(),
                    focal_mm: Some(100.0),
                    aperture: Some(2.8),
                    ..LensInfo::default()
                },
            };
            let mut rgba = vec![0; 48 * 32 * 4];
            render(&slide, 48).unwrap().download(&mut rgba, 48 * 4);
            rgba[0]
        };
        let (near, far) = (corner("near.jpg"), corner("far.jpg"));
        assert!(80 < near && near + 15 < far, "{near} {far}");
    }

    #[test]
    fn a_raw_shows_its_development_with_its_edits() {
        let (photos, cache) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let grey = image::RgbImage::from_pixel(48, 32, image::Rgb([100; 3]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        grey.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        let dng = violetear_core::testing::dng(jpeg.get_ref(), 1, "2025:08:03 06:43:56");
        std::fs::write(photos.path().join("a.dng"), dng).unwrap();
        let library = Library::open_once_at(photos.path(), cache.path()).unwrap();
        let mut slide = Slide {
            library: Arc::new(Source::Local(library)),
            rel: "a.dng".to_string(),
            params: Params::baseline(Kind::Raw),
            lens: LensInfo::default(),
        };
        let shown = |slide: &Slide| {
            let texture = render(slide, 48).unwrap();
            let (width, height) = (texture.width() as usize, texture.height() as usize);
            let mut rgba = vec![0; width * height * 4];
            texture.download(&mut rgba, width * 4);
            rgba[(height / 2 * width + width / 2) * 4]
        };
        // The embedded picture is the grey of 100, which the development lifts by a stop.
        let developed = shown(&slide);
        assert!((130..145).contains(&developed), "{developed}");
        slide.params.exposure -= 1.0;
        let edited = shown(&slide);
        assert!((95..105).contains(&edited), "{edited}");
    }
}
