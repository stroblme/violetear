//! The camera's AF frames over the live view, a click on it that focuses there and the button that
//! gives the focus back to the camera (user decision 2026-12-23).
//!
//! The frames are drawn into each live-view frame's own paintable, so they stand on the picture
//! wherever it is fitted, and only their lines follow the size it shows at.

use super::{Camera, Command, lock};
use colibri_camera::AfFrame;
use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};
use std::rc::Rc;

/// How thick an AF frame's line is on screen, and its dark edge on either side, so it reads on any
/// scene.
const LINE: f64 = 2.0;
const EDGE: f64 = 1.0;
const DARK: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 0.55);
const FOCUSED: gdk::RGBA = gdk::RGBA::new(0.2, 0.9, 0.35, 1.0);

/// What the tab last asked of the point the camera focuses at.
pub(super) enum Point {
    /// Focus there, fractions of the live view's image from its top left.
    At(f64, f64),
    /// Leave the focus to the camera again.
    Cancel,
}

/// A live-view frame, decoded.
pub(super) struct Live {
    pub texture: gdk::Texture,
    pub af: Vec<AfFrame>,
    /// Whether the camera has focus, which turns its AF frames green.
    pub focused: bool,
}

/// Where a picture of `size` lies fitted into `area`, as its left, top, width and height.
fn fitted(area: (f64, f64), size: (f64, f64)) -> [f64; 4] {
    let scale = (area.0 / size.0).min(area.1 / size.1);
    let (w, h) = (size.0 * scale, size.1 * scale);
    [(area.0 - w) / 2.0, (area.1 - h) / 2.0, w, h]
}

/// The picture `live` with the button over it that cancels the point, hidden while none holds.
pub(super) fn view(live: &gtk::Picture) -> (gtk::Overlay, gtk::Button) {
    let name = "Let the Camera Choose the Focus";
    let cancel = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .tooltip_text(name)
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .margin_top(12)
        .margin_end(12)
        .visible(false)
        .css_classes(["osd", "circular"])
        .build();
    cancel.update_property(&[gtk::accessible::Property::Label(name)]);
    let view = gtk::Overlay::builder()
        .child(live)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    view.add_overlay(&cancel);
    (view, cancel)
}

impl Camera {
    /// Focus at a click on the live view and cancel the point by its button.
    pub(super) fn connect_point(self: &Rc<Self>) {
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        // A double click focuses once.
        click.connect_pressed(move |_, n, x, y| {
            if let Some(camera) = weak.upgrade().filter(|_| n == 1)
                && let Some((x, y)) = camera.point_at(x, y)
            {
                camera.ask_point(Point::At(x, y));
            }
        });
        self.live.add_controller(click);
        let weak = Rc::downgrade(self);
        self.cancel.connect_clicked(move |_| {
            if let Some(camera) = weak.upgrade() {
                camera.ask_point(Point::Cancel);
            }
        });
    }

    /// Leave `point` for the session, which hears of one only where it took the last, so of those
    /// asked while it still focuses only the newest counts.
    fn ask_point(&self, point: Point) {
        if lock(&self.slot.borrow().point).replace(point).is_none() {
            self.ask(Command::Point);
        }
    }

    /// Where the live view's image lies in its picture.
    fn image(&self) -> Option<[f64; 4]> {
        let image = self.live.paintable()?;
        let size = (image.intrinsic_width(), image.intrinsic_height());
        let area = (self.live.width(), self.live.height());
        let of = |(w, h): (i32, i32)| (f64::from(w), f64::from(h));
        Some(fitted(of(area), of(size)))
    }

    /// The point of the live view's image under `x`, `y` of its picture, as fractions of it, none
    /// on the bars beside it.
    fn point_at(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let [left, top, width, height] = self.image()?;
        let at = ((x - left) / width, (y - top) / height);
        let on = |at: f64| (0.0..=1.0).contains(&at);
        (on(at.0) && on(at.1)).then_some(at)
    }

    /// `live` with its AF frames over it, their lines as thick on screen whatever its size.
    pub(super) fn framed(&self, live: &Live) -> gdk::Paintable {
        let texture = live.texture.upcast_ref::<gdk::Paintable>();
        let (w, h) = (texture.intrinsic_width(), texture.intrinsic_height());
        let (w, h) = (f64::from(w), f64::from(h));
        let area = (f64::from(self.live.width()), f64::from(self.live.height()));
        // Nothing until the picture is laid out.
        let scale = fitted(area, (w, h))[2] / w;
        if live.af.is_empty() || scale <= 0.0 {
            return texture.clone();
        }
        let snapshot = gtk::Snapshot::new();
        texture.snapshot(&snapshot, w, h);
        let colour = if live.focused {
            FOCUSED
        } else {
            gdk::RGBA::WHITE
        };
        for af in &live.af {
            for (line, colour) in [(LINE + 2.0 * EDGE, DARK), (LINE, colour)] {
                let line = line / scale;
                // Centred on the frame's edge.
                let (fw, fh) = (af.width * w + line, af.height * h + line);
                let (x, y) = (af.x * w - fw / 2.0, af.y * h - fh / 2.0);
                let rect = graphene::Rect::new(x as f32, y as f32, fw as f32, fh as f32);
                let outline = gsk::RoundedRect::from_rect(rect, 0.0);
                snapshot.append_border(&outline, &[line as f32; 4], &[colour; 4]);
            }
        }
        let size = graphene::Size::new(w as f32, h as f32);
        (snapshot.to_paintable(Some(&size))).unwrap_or_else(|| texture.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::fitted;

    #[test]
    fn a_picture_lies_centred_between_the_bars_its_shape_leaves() {
        assert_eq!(
            fitted((1200.0, 800.0), (600.0, 800.0)),
            [300.0, 0.0, 600.0, 800.0]
        );
        assert_eq!(
            fitted((300.0, 400.0), (600.0, 400.0)),
            [0.0, 100.0, 300.0, 200.0]
        );
    }
}
