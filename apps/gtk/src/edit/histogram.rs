//! The histogram of the loupe's render, drawn in the Edit pane and behind the curve.

use colibri_core::develop::Histogram;
use gtk::cairo;
use gtk::prelude::*;

/// Which counts of the histogram to draw, and which curve the curve editor edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// The master curve over the luma counts.
    Luma,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [Channel; 4] = [Channel::Luma, Channel::Red, Channel::Green, Channel::Blue];

    /// GNOME's palette for red, green and blue, and the text colour for luma.
    pub fn colour(self, widget: &impl IsA<gtk::Widget>) -> [f64; 3] {
        match self {
            Channel::Luma => {
                let fg = widget.color();
                [fg.red(), fg.green(), fg.blue()].map(f64::from)
            }
            Channel::Red => [0.878, 0.106, 0.141],
            Channel::Green => [0.180, 0.761, 0.494],
            Channel::Blue => [0.208, 0.518, 0.894],
        }
    }

    fn bins(self, histogram: &Histogram) -> &[u32; 256] {
        match self {
            Channel::Luma => &histogram.luma,
            Channel::Red => &histogram.red,
            Channel::Green => &histogram.green,
            Channel::Blue => &histogram.blue,
        }
    }
}

/// Draw `histogram` into a `width` × `height` area of `widget`: red, green and blue over each
/// other, or with `only` that channel faintly, as the curve's backdrop. Each is scaled to the
/// tallest bin but the two ends, where clipped pixels pile up.
pub fn draw(
    widget: &impl IsA<gtk::Widget>,
    cr: &cairo::Context,
    (x, y, width, height): (f64, f64, f64, f64),
    histogram: &Histogram,
    only: Option<Channel>,
) {
    let (channels, alpha) = match only {
        Some(channel) => (vec![channel], 0.16),
        None => (vec![Channel::Red, Channel::Green, Channel::Blue], 0.45),
    };
    let top = (channels.iter())
        .flat_map(|c| c.bins(histogram)[1..255].iter())
        .max()
        .map_or(1.0, |&n| f64::from(n.max(1)));
    for channel in channels {
        cr.move_to(x, y + height);
        for (i, &n) in channel.bins(histogram).iter().enumerate() {
            let fill = (f64::from(n) / top).min(1.0);
            cr.line_to(x + i as f64 / 255.0 * width, y + height * (1.0 - fill));
        }
        cr.line_to(x + width, y + height);
        cr.close_path();
        let [r, g, b] = channel.colour(widget);
        cr.set_source_rgba(r, g, b, alpha);
        let _ = cr.fill();
    }
}
