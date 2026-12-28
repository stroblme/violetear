//! The histogram of the loupe's render, drawn in the Edit pane and behind the curve.

use gtk::cairo;
use gtk::prelude::*;
use violetear_core::develop::Histogram;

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

    /// GNOME's palette for red, green and blue, and `fg`, the text colour, for luma.
    pub fn colour(self, fg: [f64; 3]) -> [f64; 3] {
        match self {
            Channel::Luma => fg,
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

/// The text colour of `widget`, which luma and what red, green and blue share are drawn in.
pub fn foreground(widget: &impl IsA<gtk::Widget>) -> [f64; 3] {
    let fg = widget.color();
    [fg.red(), fg.green(), fg.blue()].map(f64::from)
}

/// Draw `histogram` into a `width` × `height` area, `fg` being the text colour: red, green and
/// blue added over what all three reach, which is drawn in `fg` as Lightroom and darktable draw
/// it grey, or with `only` that channel faintly, as the curve's backdrop. Each is scaled to the
/// tallest bin but the two ends, where clipped pixels pile up.
pub fn draw(
    cr: &cairo::Context,
    (x, y, width, height): (f64, f64, f64, f64),
    histogram: &Histogram,
    only: Option<Channel>,
    fg: [f64; 3],
) {
    let (channels, alpha) = match only {
        Some(channel) => (vec![channel], 0.16),
        None => (vec![Channel::Red, Channel::Green, Channel::Blue], 0.45),
    };
    let top = (channels.iter())
        .flat_map(|c| c.bins(histogram)[1..255].iter())
        .max()
        .map_or(1.0, |&n| f64::from(n.max(1)));
    // What every channel drawn reaches, which each rises from.
    let floor: [u32; 256] = match only {
        Some(_) => [0; 256],
        None => std::array::from_fn(|i| {
            channels
                .iter()
                .map(|c| c.bins(histogram)[i])
                .min()
                .unwrap_or(0)
        }),
    };
    // From `low` up to `high`, so where two channels rise over the floor together they add up
    // to their mix, whichever is drawn last, in a group of its own so nothing adds to the pane.
    let fill = |high: &[u32; 256], low: &[u32; 256], [r, g, b]: [f64; 3]| {
        let points = (high.iter().enumerate()).chain(low.iter().enumerate().rev());
        for (i, &n) in points {
            let fill = (f64::from(n) / top).min(1.0);
            cr.line_to(x + i as f64 / 255.0 * width, y + height * (1.0 - fill));
        }
        cr.close_path();
        cr.set_source_rgba(r, g, b, alpha);
        let _ = cr.fill();
    };
    cr.push_group();
    cr.set_operator(cairo::Operator::Add);
    if only.is_none() {
        fill(&floor, &[0; 256], fg);
    }
    for channel in channels {
        fill(channel.bins(histogram), &floor, channel.colour(fg));
    }
    let _ = cr.pop_group_to_source();
    let _ = cr.paint();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey photo's channels all reach as high, which reads as the text colour and not as the
    /// channel drawn last.
    #[test]
    fn a_grey_photo_reads_grey() {
        let bins: [u32; 256] = std::array::from_fn(|i| (i * (255 - i)) as u32);
        let grey = Histogram {
            red: bins,
            green: bins,
            blue: bins,
            luma: bins,
        };
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 256, 64).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        draw(&cr, (0.0, 0.0, 256.0, 64.0), &grey, None, [0.0, 0.0, 0.0]);
        drop(cr);
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let at = 60 * stride + 128 * 4;
        let [b, g, r, _] = data[at..at + 4] else {
            unreachable!()
        };
        assert!(r == g && g == b && r < 200, "{r} {g} {b}");
    }
}
