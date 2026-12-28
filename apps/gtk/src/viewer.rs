//! One photo fitted to its view until zoomed, as accent's image tab shows an image, which the
//! loupe and each side of compare show.
//!
//! A zoom counts the file's own pixels, 100 % being one of them to one of the display's, and a
//! zoom past what the preview holds decodes the photo whole. Ctrl+scroll and a pinch zoom through
//! the owner's hook, so compare can zoom both sides at once, and a press and drag moves a zoomed
//! photo. The owner may draw over the photo (`add_overlay`) and show something of its own in
//! place of the decode (`on_show_as`), as the loupe shows an edit.
//!
//! A decode that takes a moment shows a spinner in the photo's place (`loading.rs`), while a whole
//! decode for a zoom keeps the preview up as it is. Where the owner wants it, as the loupe and
//! compare do, a photo still decoding shows a stand-in in its place instead (`standin.rs`), and a
//! blurred one fades into the photo as it lands.

use crate::decodes::{self, Decodes, Dropped, Shown};
use crate::item::Item;
use crate::loading::{self, Wait};
use crate::standin::{self, StandIn};
use crate::tile::set_class;
use crate::zoom::{self, stepped_zoom};
use adw::prelude::*;
use gtk::{gdk, glib, graphene};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use violetear_core::Kind;

/// A zoom, `None` for fitted, and the point of the photo in the middle of the view ([`Centre`]).
pub type View = (Option<f64>, Centre);

/// The point of the photo in the middle of the view, as fractions of its width and height, `None`
/// along an axis the photo fits in, where it sits in the middle and has no point to give.
pub type Centre = [Option<f64>; 2];

/// The page that shows the spinner while the photo's decode takes a moment.
const LOADING: &str = "loading";

/// The class of the picture while it draws a stand-in, and the one while that is a thumbnail,
/// which is blurred (`css`).
const STANDING: &str = "violetear-standing";
const BLURRED: &str = "violetear-blurred";

/// What a view shows of a photo's decode, `None` for nothing yet.
type ShowAs = Box<dyn Fn(&Item, Shown) -> Option<Shown>>;

/// Whether a photo may show a stand-in while it decodes.
type StandIns = Box<dyn Fn(&Item) -> bool>;

pub struct Viewer {
    /// The photo in its scroller, a spinner while its decode takes a moment, or a status page
    /// saying why it cannot be shown.
    pub page: gtk::Stack,
    /// The scroller with whatever the owner draws over it, the size and place of the scroller.
    stage: gtk::Overlay,
    scroller: gtk::ScrolledWindow,
    /// The photo's place in the scroller, the zoom's size while zoomed and the view's while
    /// fitted, with the picture laid over it, as a picture's own natural size is its texture's
    /// and would take the view's whole width or height where a zoom asks for less.
    sizer: gtk::Overlay,
    picture: gtk::Picture,
    failed: adw::StatusPage,
    /// The preview's decode on its way.
    wait: Wait,
    /// Where the pointer is over the view, what Ctrl+scroll zooms around.
    pointer: Rc<Cell<Option<(f64, f64)>>>,
    decodes: Rc<Decodes>,
    item: RefCell<Option<Item>>,
    /// The zoom asked for, `None` while fitted.
    zoom: Cell<Option<f64>>,
    /// The zoom and the point of the photo in the middle of the view that the photo shown takes
    /// as it is first drawn, as a step in the loupe keeps the view of the photo before it.
    next: Cell<Option<(f64, [f64; 2])>>,
    /// Told each time a photo is put up, fitted.
    on_shown: RefCell<Option<Box<dyn Fn()>>>,
    /// Told each time the photo is drawn at a zoom, fitted included, for the status bar.
    on_zoomed: RefCell<Option<Box<dyn Fn()>>>,
    show_as: RefCell<Option<ShowAs>>,
    /// Which photos may show a stand-in while they decode, none unless the owner says.
    stand_ins: RefCell<Option<StandIns>>,
    /// What stands in for the photo until its decode lands.
    stand_in: RefCell<Option<StandIn>>,
    /// Lets go of the read of a stand-in on its way.
    reading: RefCell<Dropped>,
    /// The widgets drawn over parts of the photo, each with its part as fractions of the photo's
    /// width and height, `[left, top, right, bottom]`, shown only while it has one and the photo
    /// is zoomed.
    on_photo: RefCell<Vec<(gtk::Widget, Option<[f64; 4]>)>>,
    /// The size the zoomed photo is drawn at, `None` while it is fitted.
    drawn: Cell<Option<(i32, i32)>>,
}

impl Viewer {
    pub fn new(decodes: &Rc<Decodes>) -> Rc<Viewer> {
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::ScaleDown)
            .can_shrink(true)
            .css_classes(["violetear-picture"])
            .build();
        let sizer = gtk::Overlay::builder().hexpand(true).vexpand(true).build();
        sizer.add_overlay(&picture);
        let scroller = gtk::ScrolledWindow::builder().child(&sizer).build();
        let failed = adw::StatusPage::builder()
            .icon_name("image-missing-symbolic")
            .title("Can’t Show This Photo Yet")
            .build();
        // Drawn over the scroller rather than inside it, so a zoomed photo never makes what is
        // drawn over it as large as itself.
        let stage = gtk::Overlay::builder().child(&scroller).build();
        let pointer = zoom::track_pointer(&stage);
        let page = gtk::Stack::builder()
            .transition_duration(loading::FADE_MS)
            .build();
        page.add_named(&stage, Some("photo"));
        page.add_named(&failed, Some("failed"));
        page.add_named(&loading::spinner(), Some(LOADING));
        let viewer = Rc::new(Viewer {
            page,
            stage,
            scroller,
            sizer,
            picture,
            failed,
            wait: Wait::default(),
            pointer,
            decodes: decodes.clone(),
            item: RefCell::default(),
            zoom: Cell::new(None),
            next: Cell::new(None),
            on_shown: RefCell::default(),
            on_zoomed: RefCell::default(),
            show_as: RefCell::default(),
            stand_ins: RefCell::default(),
            stand_in: RefCell::default(),
            reading: RefCell::default(),
            on_photo: RefCell::default(),
            drawn: Cell::new(None),
        });
        viewer.drag_to_pan();
        // A stand-in at the zoom a step kept stays around its point as the view is resized, once
        // the view is laid out, as a scroll in the middle of that is lost.
        for side in [viewer.scroller.hadjustment(), viewer.scroller.vadjustment()] {
            let weak = Rc::downgrade(&viewer);
            side.connect_page_size_notify(move |_| {
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(viewer) = weak.upgrade() {
                        viewer.draw_stand_in();
                    }
                });
            });
        }
        viewer
    }

    /// Zoom through `zoom(to, at)` on Ctrl+scroll and on a pinch, `at` being the point to keep
    /// where it is.
    pub fn on_zoom(self: &Rc<Self>, zoom: impl Fn(Option<f64>, Option<(f64, f64)>) + 'static) {
        let zoom = Rc::new(zoom);
        // Over the whole stage, so a wheel over the space around a fitted photo zooms too, and so
        // does one over what is drawn over it.
        let (weak, pointer, wheel) = (Rc::downgrade(self), self.pointer.clone(), zoom.clone());
        zoom::zoom_on_wheel(&self.stage, move |out| {
            if let Some(to) = weak.upgrade().and_then(|v| v.stepped(out)) {
                wheel(Some(to), pointer.get());
            }
        });
        let from = Rc::downgrade(self);
        zoom::zoom_on_pinch(
            &self.stage,
            move || from.upgrade().and_then(|v| v.zoom_now()).unwrap_or(1.0),
            move |to, at| zoom(Some(to), Some(at)),
        );
    }

    /// Draw `widget` over the photo, the size and place of its view.
    pub fn add_overlay(&self, widget: &impl IsA<gtk::Widget>) {
        self.stage.add_overlay(widget);
    }

    /// Draw `widget` over the photo, moving and scaling with it, over the part of it
    /// [`Self::place_on_photo`] gives, and nowhere until then.
    pub fn add_on_photo(&self, widget: &impl IsA<gtk::Widget>) {
        widget.set_can_target(false);
        widget.set_visible(false);
        self.sizer.add_overlay(widget);
        self.on_photo
            .borrow_mut()
            .push((widget.clone().upcast(), None));
    }

    /// Draw `widget` over `part` of the photo, `[left, top, right, bottom]` as fractions of its
    /// width and height, or nowhere with `None`.
    pub fn place_on_photo(&self, widget: &impl IsA<gtk::Widget>, part: Option<[f64; 4]>) {
        let widget = widget.upcast_ref::<gtk::Widget>();
        for (w, at) in self.on_photo.borrow_mut().iter_mut() {
            if w == widget {
                *at = part;
            }
        }
        self.lay_on_photo();
    }

    /// Lay the widgets over their parts of the photo at the size it is drawn at.
    fn lay_on_photo(&self) {
        let p = &self.picture;
        for (widget, part) in self.on_photo.borrow().iter() {
            let (Some([l, t, r, b]), Some((w, h))) = (part, self.drawn.get()) else {
                widget.set_visible(false);
                continue;
            };
            let x = |f: f64| (f * f64::from(w)).round() as i32;
            let y = |f: f64| (f * f64::from(h)).round() as i32;
            widget.set_margin_start(p.margin_start() + x(*l));
            widget.set_margin_end(p.margin_end() + w - x(*r));
            widget.set_margin_top(p.margin_top() + y(*t));
            widget.set_margin_bottom(p.margin_bottom() + h - y(*b));
            widget.set_visible(true);
        }
    }

    /// The part of the zoomed photo in view, `[left, top, right, bottom]` as fractions of its
    /// width and height, `None` while it is fitted or not laid out.
    pub fn in_view(&self) -> Option<[f64; 4]> {
        self.drawn.get()?;
        let b = self.picture.compute_bounds(&self.scroller)?;
        let (x, y, w, h) = (
            f64::from(b.x()),
            f64::from(b.y()),
            f64::from(b.width()),
            f64::from(b.height()),
        );
        let (vw, vh) = (
            f64::from(self.scroller.width()),
            f64::from(self.scroller.height()),
        );
        let part = [-x / w, -y / h, (vw - x) / w, (vh - y) / h].map(|f| f.clamp(0.0, 1.0));
        (w > 0.0 && h > 0.0 && part[2] > part[0] && part[3] > part[1]).then_some(part)
    }

    /// Show what `show_as` makes of each photo's decode in its place, `None` for nothing yet.
    pub fn on_show_as(&self, show_as: impl Fn(&Item, Shown) -> Option<Shown> + 'static) {
        self.show_as.replace(Some(Box::new(show_as)));
    }

    /// Show a stand-in for a photo still decoding where `wanted` says it may have one.
    pub fn on_stand_in(&self, wanted: impl Fn(&Item) -> bool + 'static) {
        self.stand_ins.replace(Some(Box::new(wanted)));
    }

    pub fn picture(&self) -> &gtk::Picture {
        &self.picture
    }

    /// Whether the photo is zoomed rather than fitted.
    pub fn zoomed(&self) -> bool {
        self.zoom.get().is_some()
    }

    /// Call `shown` each time a photo is put up, fitted.
    pub fn on_shown(&self, shown: impl Fn() + 'static) {
        self.on_shown.replace(Some(Box::new(shown)));
    }

    /// Call `zoomed` each time the photo is drawn at a zoom, fitted included.
    pub fn on_zoomed(&self, zoomed: impl Fn() + 'static) {
        self.on_zoomed.replace(Some(Box::new(zoomed)));
    }

    /// The zoom asked for, `None` within while fitted, and `None` while no photo is shown.
    pub fn zoom(&self) -> Option<Option<f64>> {
        matches!(self.shown(), Some(Shown::Photo { .. })).then(|| self.zoom.get())
    }

    /// Call `panned` whenever the photo moves in its view, by a drag, a scroll or a zoom.
    pub fn on_panned(&self, panned: impl Fn() + 'static) {
        let panned = Rc::new(panned);
        for adjustment in [self.scroller.hadjustment(), self.scroller.vadjustment()] {
            let panned = panned.clone();
            adjustment.connect_value_changed(move |_| panned());
        }
    }

    /// A press and drag moves a zoomed photo under the pointer. A touchscreen's drag is the
    /// scroller's own already.
    fn drag_to_pan(&self) {
        let drag = gtk::GestureDrag::new();
        let start = Rc::new(Cell::new((0.0, 0.0)));
        let (began, scroller) = (start.clone(), self.scroller.clone());
        drag.connect_drag_begin(move |gesture, _, _| {
            let source = gesture.current_event_device().map(|d| d.source());
            if source == Some(gdk::InputSource::Touchscreen) {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            }
            began.set((
                scroller.hadjustment().value(),
                scroller.vadjustment().value(),
            ));
        });
        let scroller = self.scroller.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            let (x, y) = start.get();
            scroller.hadjustment().set_value(x - dx);
            scroller.vadjustment().set_value(y - dy);
        });
        self.scroller.add_controller(drag);
    }

    pub fn item(&self) -> Option<Item> {
        self.item.borrow().clone()
    }

    /// Show `item`, fitted, from what is decoded already or once its decode lands, blank or its
    /// stand-in until then and a spinner once the decode has taken a moment.
    pub fn show(self: &Rc<Self>, item: &Item) {
        self.show_at(item, (None, [None; 2]));
    }

    /// Show `item` as [`Self::show`] does, at `view`'s zoom around the same point, as fractions
    /// of its width and height, where `view` is zoomed, and centred along a side the photo of
    /// `view` fitted along.
    pub fn show_at(self: &Rc<Self>, item: &Item, (zoom, centre): View) {
        self.item.replace(Some(item.clone()));
        self.zoom.set(None);
        self.next
            .set(zoom.map(|zoom| (zoom, centre.map(|c| c.unwrap_or(0.5)))));
        self.leave_stand_in();
        // Ended at once where the photo is decoded already, unless the owner has nothing to show
        // for it yet.
        self.start_wait();
        if self.decoded().is_some() {
            return self.display();
        }
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.page.set_visible_child_name("photo");
        let held = item.thumbnail();
        if let Some(thumbnail) = &held {
            self.stand_in_with(item, thumbnail, true);
        }
        self.decodes.decode(item, self.edge());
        let Some(source) = self.decodes.source().filter(|_| self.wants_stand_in(item)) else {
            return;
        };
        let dropped = self.reading.borrow().clone();
        let (weak, item) = (Rc::downgrade(self), item.clone());
        glib::spawn_future_local(async move {
            let read = standin::read(source, &item, held.is_none(), dropped.clone()).await;
            let viewer = weak.upgrade().filter(|_| !dropped.load(Ordering::Relaxed));
            if let (Some((texture, blurred)), Some(viewer)) = (read, viewer) {
                viewer.stand_in_with(&item, &texture, blurred);
            }
        });
    }

    /// Whether the owner wants a stand-in for `item` while it decodes.
    fn wants_stand_in(&self, item: &Item) -> bool {
        (self.stand_ins.borrow().as_ref()).is_some_and(|wanted| wanted(item))
    }

    /// Have `texture` stand in for `item`, the photo shown, until its decode lands. It is the
    /// photo, only softer, so no spinner covers it.
    fn stand_in_with(&self, item: &Item, texture: &gdk::Texture, blurred: bool) {
        let Some(stand_in) =
            StandIn::new(item, texture, blurred, self.edge()).filter(|_| self.wants_stand_in(item))
        else {
            return;
        };
        self.stand_in.replace(Some(stand_in));
        self.draw_stand_in();
        self.put_up("photo");
    }

    /// Let go of what stands in for the photo, and of the read of more.
    fn leave_stand_in(&self) {
        self.stand_in.take();
        self.reading.take().store(true, Ordering::Relaxed);
        set_class(&self.picture, STANDING, false);
        set_class(&self.picture, BLURRED, false);
    }

    /// Draw the stand-in where the photo will be drawn, fitted as its preview will be, or at the
    /// zoom a step kept, around its point.
    fn draw_stand_in(&self) {
        let stand_in = self.stand_in.borrow();
        let Some(stand_in) = stand_in.as_ref() else {
            return;
        };
        set_class(&self.picture, STANDING, true);
        set_class(&self.picture, BLURRED, stand_in.blurred);
        self.picture.set_paintable(Some(&stand_in.paintable));
        let fit = self.fit_of(stand_in.size, stand_in.full);
        let kept =
            (self.next.get()).and_then(|(zoom, centre)| Some((zoom::held(zoom, fit)?, centre)));
        let Some((zoom, centre)) = kept else {
            return self.lay_fitted();
        };
        let size = self.lay_zoomed(stand_in.full, zoom);
        let length = (f64::from(size.0), f64::from(size.1));
        zoom::keep_under(&self.scroller, length, size, self.middle());
        self.set_centre(centre.map(Some));
    }

    /// The middle of the view.
    fn middle(&self) -> (f64, f64) {
        let (w, h) = (self.scroller.width(), self.scroller.height());
        (f64::from(w) / 2.0, f64::from(h) / 2.0)
    }

    /// Put the spinner up in the photo's place once the wait has taken a moment.
    fn start_wait(&self) {
        let page = self.page.downgrade();
        self.wait.start(move || {
            if let Some(page) = page.upgrade() {
                page.set_visible_child_name(LOADING);
            }
        });
    }

    /// Hold `item` as the one shown without decoding it, as the loupe plays a video in its place,
    /// keeping `view` for the photo shown after it, as a step across a video keeps the zoom.
    pub fn hold(&self, item: &Item, (zoom, centre): View) {
        self.item.replace(Some(item.clone()));
        self.zoom.set(None);
        self.next
            .set(zoom.map(|zoom| (zoom, centre.map(|c| c.unwrap_or(0.5)))));
        self.wait.done();
        self.leave_stand_in();
        self.picture.set_paintable(None::<&gdk::Paintable>);
    }

    /// Put up the decode of `rel` that has landed, if it is the photo shown: a preview fitted, or
    /// the photo whole in place of its preview at the zoom it has.
    pub fn landed(&self, rel: &str, whole: bool) {
        if !self.item().is_some_and(|i| i.rel() == rel) {
            return;
        }
        match whole {
            true => self.repaint(),
            false => self.display(),
        }
    }

    /// Draw what [`Self::shown`] gives again, at the zoom it has.
    pub fn repaint(&self) {
        self.set_zoom(self.zoom.get(), None);
        self.settle();
    }

    /// Show what is decoded for the photo, fitted, and tell the owner, who may have nothing to
    /// show for it until later. A stand-in's blur fades away from the photo as it is drawn.
    fn display(&self) {
        self.leave_stand_in();
        match self.decoded() {
            Some(Shown::Photo { .. }) => self.set_zoom(None, None),
            Some(Shown::Failed(why)) => {
                (self.failed).set_description(Some(&glib::markup_escape_text(&why)));
            }
            None => return,
        }
        self.settle();
        if let Some(shown) = self.on_shown.borrow().as_ref() {
            shown();
        }
    }

    /// End the wait with what the view shows of the photo, crossfading from the spinner where it
    /// is up. A decoded photo the owner has nothing to show for yet, as an edit before its first
    /// render, waits as a decode does, blank and then a spinner, so it never flashes as it was.
    fn settle(&self) {
        let page = match self.shown() {
            Some(Shown::Photo { .. }) => "photo",
            Some(Shown::Failed(_)) => "failed",
            None if matches!(self.decoded(), Some(Shown::Photo { .. })) => {
                if !self.wait.on() {
                    self.start_wait();
                }
                if self.page.visible_child_name().as_deref() != Some(LOADING) {
                    self.page.set_visible_child_name("photo");
                }
                return;
            }
            None => return,
        };
        self.put_up(page);
    }

    /// Put the `page` of the photo up and end the wait for it, crossfading from the spinner where
    /// it is up.
    fn put_up(&self, page: &str) {
        let fade = match self.page.visible_child_name().as_deref() {
            Some(LOADING) => gtk::StackTransitionType::Crossfade,
            _ => gtk::StackTransitionType::None,
        };
        self.page.set_visible_child_full(page, fade);
        self.wait.done();
    }

    fn decoded(&self) -> Option<Shown> {
        self.item().and_then(|item| self.decodes.get(&item.rel()))
    }

    /// What the view draws of the photo: its decode, or what the owner makes of it.
    pub fn shown(&self) -> Option<Shown> {
        let item = self.item()?;
        let decoded = self.decodes.get(&item.rel())?;
        match (self.show_as.borrow().as_ref(), &decoded) {
            (Some(show_as), Shown::Photo { .. }) => show_as(&item, decoded),
            _ => Some(decoded),
        }
    }

    /// The longest side the photo's preview is decoded at.
    pub fn edge(&self) -> u32 {
        decodes::edge(&self.page)
    }

    /// The zoom the photo is drawn at: the one asked for, or the one fitting it gave.
    pub fn zoom_now(&self) -> Option<f64> {
        self.zoom.get().or_else(|| self.fit())
    }

    /// The zoom that fits the photo in the view, never past the size it is laid out at
    /// ([`Self::laid`]), reckoned from the view's room less the room the loupe's tools leave, as a
    /// zoomed photo's picture is the zoom's size.
    fn fit(&self) -> Option<f64> {
        let Some(Shown::Photo { texture, full, .. }) = self.shown() else {
            return None;
        };
        let laid = self.laid(&texture);
        let size = (laid.intrinsic_width(), laid.intrinsic_height());
        self.fit_of((f64::from(size.0), f64::from(size.1)), full)
    }

    /// `texture` as the view lays it out: a RAW's picture smaller than its photo at the photo's
    /// size, where its stand-in was, and any other at its own, as is what the owner shows in its
    /// place, which may be cropped.
    fn laid(&self, texture: &gdk::Texture) -> gdk::Paintable {
        let raw = (self.item()).filter(|item| item.photo().kind == Kind::Raw);
        let raw = raw.filter(|_| self.show_as.borrow().is_none());
        let full = raw.and_then(|item| decodes::upright(&item.photo().exif));
        let (w, h) = (texture.width() as f32, texture.height() as f32);
        let grown = full.map_or(1.0, |full| (full.0 as f32 / w).min(full.1 as f32 / h));
        if grown <= 1.0 {
            return texture.clone().upcast();
        }
        let size = graphene::Size::new(w * grown, h * grown);
        let snapshot = gtk::Snapshot::new();
        snapshot.append_texture(
            texture,
            &graphene::Rect::new(0.0, 0.0, w * grown, h * grown),
        );
        (snapshot.to_paintable(Some(&size))).unwrap_or_else(|| texture.clone().upcast())
    }

    /// The zoom that fits a photo of `full` pixels in its file, whose preview is `(tw, th)`, as
    /// [`Self::fit`] reckons it.
    fn fit_of(&self, (tw, th): (f64, f64), full: (i32, i32)) -> Option<f64> {
        let p = &self.picture;
        let (rw, rh) = (
            f64::from(self.scroller.width() - p.margin_start() - p.margin_end()),
            f64::from(self.scroller.height() - p.margin_top() - p.margin_bottom()),
        );
        let fitted = (rw / tw).min(rh / th).min(1.0);
        Some(tw * fitted * f64::from(self.picture.scale_factor()) / f64::from(full.0.max(1)))
    }

    /// The zoom a step in, or out with `out`, goes to from the one the photo is drawn at.
    pub fn stepped(&self, out: bool) -> Option<f64> {
        self.zoom_now().map(|zoom| stepped_zoom(zoom, out))
    }

    /// Draw the photo at `zoom`, or fitted with `None`, as a key or a command asks, which a photo
    /// still decoding takes as it lands in place of the zoom a step kept for it.
    pub fn ask_zoom(&self, zoom: Option<f64>) {
        if !matches!(self.shown(), Some(Shown::Photo { .. })) {
            let centre = self.next.get().map_or([0.5; 2], |(_, centre)| centre);
            self.next.set(zoom.map(|zoom| (zoom, centre)));
        }
        self.set_zoom(zoom, None);
    }

    /// Draw the photo at `zoom`, or fitted with `None`, keeping what is under `at`, or the middle
    /// of the view, where it is. A zoom past the preview's pixels decodes the photo whole.
    pub fn set_zoom(&self, zoom: Option<f64>, at: Option<(f64, f64)>) {
        self.draw_zoom(zoom, at);
        if let Some(zoomed) = self.on_zoomed.borrow().as_ref() {
            zoomed();
        }
    }

    fn draw_zoom(&self, zoom: Option<f64>, at: Option<(f64, f64)>) {
        let Some(Shown::Photo {
            texture,
            full,
            more,
            ..
        }) = self.shown()
        else {
            self.drawn.set(None);
            self.lay_on_photo();
            match self.stand_in.borrow().is_some() {
                true => self.draw_stand_in(),
                false => self.picture.set_paintable(None::<&gdk::Paintable>),
            }
            return;
        };
        // The zoom drawn at before, which a zoom keeps the point under `at` from, none before the
        // picture is laid out.
        let was = self.zoom_now().filter(|was| *was > 0.0);
        let laid = self.laid(&texture);
        if self.picture.paintable().as_ref() != Some(&laid) {
            self.picture.set_paintable(Some(&laid));
        }
        let next = self.next.take();
        let zoom = next.map_or(zoom, |(zoom, _)| Some(zoom));
        let zoom = zoom.and_then(|zoom| zoom::held(zoom, self.fit()));
        self.zoom.set(zoom);
        let Some(zoom) = zoom else {
            self.lay_fitted();
            self.drawn.set(None);
            self.lay_on_photo();
            return;
        };
        let size = self.lay_zoomed(full, zoom);
        let scale = f64::from(self.picture.scale_factor());
        let side = |n: i32, zoom: f64| (f64::from(n) * zoom / scale).round();
        let was = was.map_or((f64::from(size.0), f64::from(size.1)), |was| {
            (side(full.0, was), side(full.1, was))
        });
        self.drawn.set(Some(size));
        self.lay_on_photo();
        let at = at.unwrap_or_else(|| self.middle());
        zoom::keep_under(&self.scroller, was, size, at);
        if let Some((_, centre)) = next {
            self.set_centre(centre.map(Some));
        }
        if more
            && f64::from(full.0) * zoom > f64::from(texture.width())
            && let Some(item) = self.item()
        {
            self.decodes.decode_whole(&item);
        }
    }

    /// Lay the picture out over the view, which it follows, never enlarged.
    fn lay_fitted(&self) {
        self.picture.set_content_fit(gtk::ContentFit::ScaleDown);
        self.sizer.set_halign(gtk::Align::Fill);
        self.sizer.set_valign(gtk::Align::Fill);
        self.sizer.set_size_request(-1, -1);
    }

    /// Lay the picture out at `zoom` of a photo `full` pixels large in its file, answering the
    /// size it is drawn at.
    fn lay_zoomed(&self, full: (i32, i32), zoom: f64) -> (i32, i32) {
        let scale = f64::from(self.picture.scale_factor());
        let side = |n: i32| (f64::from(n) * zoom / scale).round() as i32;
        let size = (side(full.0), side(full.1));
        self.picture.set_content_fit(gtk::ContentFit::Fill);
        self.sizer.set_halign(gtk::Align::Center);
        self.sizer.set_valign(gtk::Align::Center);
        // The room the loupe leaves around the photo for its tools lies outside the zoom's size.
        let p = &self.picture;
        self.sizer.set_size_request(
            size.0 + p.margin_start() + p.margin_end(),
            size.1 + p.margin_top() + p.margin_bottom(),
        );
        size
    }

    /// The point of the photo in the middle of the view.
    pub fn centre(&self) -> Centre {
        [self.scroller.hadjustment(), self.scroller.vadjustment()].map(|a| {
            (a.upper() > a.page_size()).then(|| (a.value() + a.page_size() / 2.0) / a.upper())
        })
    }

    /// Scroll so that `centre` is in the middle of the view, or as near as the photo's edges let
    /// it be, along each axis it gives a point for. The photo stays where it is along the others,
    /// so a side of compare whose photo fits along one never pulls the other side's back to the
    /// middle of it.
    pub fn set_centre(&self, centre: Centre) {
        let axes = [self.scroller.hadjustment(), self.scroller.vadjustment()];
        for (a, c) in axes.into_iter().zip(centre) {
            if let Some(c) = c {
                a.set_value(c * a.upper() - a.page_size() / 2.0);
            }
        }
    }

    /// The zoom and the centre, or those the photo shown takes as it is first drawn.
    pub fn view(&self) -> View {
        match self.next.get() {
            Some((zoom, centre)) => (Some(zoom), centre.map(Some)),
            None => (self.zoom.get(), self.centre()),
        }
    }

    /// Draw the photo at `view`'s zoom around its centre, or its stand-in until it lands there.
    pub fn set_view(&self, (zoom, centre): View) {
        if self.shown().is_none() {
            (self.next).set(zoom.map(|zoom| (zoom, centre.map(|c| c.unwrap_or(0.5)))));
        }
        self.set_zoom(zoom, None);
        self.set_centre(centre);
    }

    /// Let go of the photo, and of its zoom, as the view's tab closes.
    pub fn clear(&self) {
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.leave_stand_in();
        self.item.take();
        self.zoom.set(None);
        self.drawn.set(None);
        self.lay_on_photo();
        self.next.set(None);
        self.wait.done();
    }

    /// Whether the spinner is up in the photo's place, for `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn spinning(&self) -> bool {
        self.page.visible_child_name().as_deref() == Some(LOADING)
    }

    /// The point of the view at `at`, fractions of its width and height, in the window's
    /// coordinates, where `VIOLETEAR_BENCH_ZOOM` puts the pointer.
    #[cfg(feature = "bench")]
    pub fn spot(&self, at: (f64, f64)) -> Option<(f64, f64)> {
        let root = self.stage.root()?;
        let (w, h) = (
            f64::from(self.stage.width()),
            f64::from(self.stage.height()),
        );
        let point = gtk::graphene::Point::new((w * at.0) as f32, (h * at.1) as f32);
        let point = self.stage.compute_point(&root, &point)?;
        Some((f64::from(point.x()), f64::from(point.y())))
    }

    /// Where the pointer is over the view, for `VIOLETEAR_BENCH_ZOOM`.
    #[cfg(feature = "bench")]
    pub fn pointer(&self) -> Option<(f64, f64)> {
        self.pointer.get()
    }

    /// The picture that stands in for the photo, for `VIOLETEAR_BENCH_LOADING`.
    #[cfg(feature = "bench")]
    pub fn standing(&self) -> Option<gdk::Texture> {
        self.stand_in.borrow().as_ref().map(|s| s.texture.clone())
    }

    /// The point of the photo under the pointer, as fractions of its width and height, the size
    /// the photo is drawn at and the size of the view, for `VIOLETEAR_BENCH_ZOOM`.
    #[cfg(feature = "bench")]
    pub fn under_pointer(&self) -> Option<[(f64, f64); 3]> {
        let (x, y) = self.pointer.get()?;
        let [(x0, y0), (dw, dh)] = self.placed()?;
        Some([((x - x0) / dw, (y - y0) / dh), (dw, dh), self.room()])
    }

    /// The corner of the photo, or of its stand-in, in the view and the size it is drawn at.
    #[cfg(feature = "bench")]
    pub fn placed(&self) -> Option<[(f64, f64); 2]> {
        let paintable = self.picture.paintable()?;
        let bounds = self.picture.compute_bounds(&self.stage)?;
        let (w, h) = (f64::from(bounds.width()), f64::from(bounds.height()));
        let (pw, ph) = (
            f64::from(paintable.intrinsic_width()),
            f64::from(paintable.intrinsic_height()),
        );
        // Filled while zoomed, else fitted and centred, never enlarged.
        let (sx, sy) = match self.picture.content_fit() {
            gtk::ContentFit::Fill => (w / pw, h / ph),
            _ => {
                let s = (w / pw).min(h / ph).min(1.0);
                (s, s)
            }
        };
        let (dw, dh) = (pw * sx, ph * sy);
        let corner = (
            f64::from(bounds.x()) + (w - dw) / 2.0,
            f64::from(bounds.y()) + (h - dh) / 2.0,
        );
        Some([corner, (dw, dh)])
    }

    /// The size of the view, for `VIOLETEAR_BENCH_COMPARE`.
    #[cfg(feature = "bench")]
    pub fn room(&self) -> (f64, f64) {
        let scroller = &self.scroller;
        (f64::from(scroller.width()), f64::from(scroller.height()))
    }

    /// Move the photo by `dx`, `dy` in the view, as a drag would, for `VIOLETEAR_BENCH_COMPARE`.
    #[cfg(feature = "bench")]
    pub fn pan(&self, dx: f64, dy: f64) {
        let (h, v) = (self.scroller.hadjustment(), self.scroller.vadjustment());
        h.set_value(h.value() + dx);
        v.set_value(v.value() + dy);
    }
}

/// A thumbnail's blur, set at once, and the fade from it as the photo lands, after accent's
/// crossfade. A preview takes the thumbnail's place without one, as a fade would only keep it soft.
pub fn css() -> String {
    format!(
        ".violetear-picture {{ transition: filter {}ms ease-out; }} \
         .violetear-picture.{STANDING} {{ transition-duration: 0ms; }} \
         .violetear-picture.{BLURRED} {{ filter: blur(24px); }}",
        loading::FADE_MS
    )
}
