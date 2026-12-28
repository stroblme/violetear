//! System, Light, Dark and Solarized colour schemes, after accent's.
//!
//! libadwaita supplies the first three. Solarized overrides its CSS variables at application
//! priority, recolouring surfaces and text while user CSS still wins, and GNOME still supplies
//! the accent colour, shades and borders, so the system accent stays the one accent.

use gtk::gdk;
use std::cell::{Cell, RefCell};
use violetear_core::config::Theme;

/// Ethan Schoonover's Solarized light and dark bases: flat background, raised background and text.
/// Flat surfaces use base3/base03; floating surfaces use base2/base02.
const LIGHT_BASE: &str = "#fdf6e3";
const LIGHT_RAISED: &str = "#eee8d5";
const LIGHT_TEXT: &str = "#657b83";
const DARK_BASE: &str = "#002b36";
const DARK_RAISED: &str = "#073642";
const DARK_TEXT: &str = "#839496";

/// libadwaita's own `--view-bg-color` and the text on it, spelled out for VTE and the map's style,
/// which take colours and no CSS variable. Light's text is its translucent colour laid over white,
/// as VTE drops alpha.
const VIEW_LIGHT: &str = "#ffffff";
const VIEW_LIGHT_TEXT: &str = "#333338";
const VIEW_DARK: &str = "#1d1d20";
const VIEW_DARK_TEXT: &str = "#ebebeb";

/// The sixteen ANSI colours in their standard order, the bright ones after, as accent has them.
/// Ayu by Ivan Demchenko (MIT), from `mbadolato/iTerm2-Color-Schemes` (MIT), since VTE's own blue
/// stands at 1.41:1 on the dark background.
const AYU_DARK_ANSI: [&str; 16] = [
    "#11151c", "#ea6c73", "#7fd962", "#f9af4f", "#53bdfa", "#cda1fa", "#90e1c6", "#c7c7c7",
    "#686868", "#f07178", "#aad94c", "#ffb454", "#59c2ff", "#d2a6ff", "#95e6cb", "#ffffff",
];
const AYU_LIGHT_ANSI: [&str; 16] = [
    "#000000", "#ea6c6d", "#6cbf43", "#eca944", "#3199e1", "#9e75c7", "#46ba94", "#bababa",
    "#686868", "#f07171", "#86b300", "#f2ae49", "#399ee6", "#a37acc", "#4cbf99", "#d1d1d1",
];
/// Solarized's own sixteen, the same for both halves, whose background decides which end reads
/// as text.
const SOLARIZED_ANSI: [&str; 16] = [
    "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
    "#002b36", "#cb4b16", "#586e75", "#657b83", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
];

/// Surfaces that take the flat background: the window and everything painted on it.
const FLAT: [&str; 5] = [
    "window",
    "view",
    "headerbar",
    "sidebar",
    "secondary-sidebar",
];
/// The bars that dim when the window loses focus; kept on the same colour, so nothing bands.
const BACKDROP: [&str; 3] = ["headerbar", "sidebar", "secondary-sidebar"];
/// Surfaces that float above the window and are a shade apart from it.
const RAISED: [&str; 4] = ["popover", "dialog", "card", "thumbnail"];

thread_local! {
    /// The Solarized provider and whether it holds the dark half, so the next `apply` can leave
    /// it be or take it off the display again.
    static PROVIDER: RefCell<Option<(gtk::CssProvider, bool)>> = const { RefCell::new(None) };
    /// What the user picked, for `refresh`.
    static CHOICE: Cell<Theme> = const { Cell::new(Theme::System) };
}

/// Apply libadwaita's colour scheme and Solarized's variables when it is picked.
///
/// The provider is swapped only when the theme's half changes: replacing one restyles every
/// widget in every window.
pub fn apply(theme: Theme) {
    CHOICE.set(theme);
    adw::StyleManager::default().set_color_scheme(match theme {
        Theme::Light => adw::ColorScheme::ForceLight,
        Theme::Dark => adw::ColorScheme::ForceDark,
        // Solarized has a light and a dark half and follows the system between them, exactly as
        // the plain system theme does.
        Theme::System | Theme::Solarized => adw::ColorScheme::Default,
    });
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let wanted = (theme == Theme::Solarized).then(|| adw::StyleManager::default().is_dark());
    PROVIDER.with_borrow_mut(|slot| {
        if slot.as_ref().map(|(_, dark)| *dark) == wanted {
            return;
        }
        if let Some((old, _)) = slot.take() {
            gtk::style_context_remove_provider_for_display(&display, &old);
        }
        let Some(dark) = wanted else {
            return;
        };
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css(dark));
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        *slot = Some((provider, dark));
    });
}

/// Switch Solarized's halves after the system turns light or dark; other schemes need nothing.
pub fn refresh() {
    apply(CHOICE.get());
}

/// The view's text and background for the theme in force on its `dark` half, which a terminal
/// and the map take.
pub fn view_colors(dark: bool) -> (&'static str, &'static str) {
    match (CHOICE.get(), dark) {
        (Theme::Solarized, true) => (DARK_TEXT, DARK_BASE),
        (Theme::Solarized, false) => (LIGHT_TEXT, LIGHT_BASE),
        (_, true) => (VIEW_DARK_TEXT, VIEW_DARK),
        (_, false) => (VIEW_LIGHT_TEXT, VIEW_LIGHT),
    }
}

/// A terminal's text, background and sixteen colours for the theme in force on its `dark` half.
pub fn terminal_colors(dark: bool) -> (&'static str, &'static str, &'static [&'static str; 16]) {
    let (text, view) = view_colors(dark);
    let palette = match (CHOICE.get(), dark) {
        (Theme::Solarized, _) => &SOLARIZED_ANSI,
        (_, true) => &AYU_DARK_ANSI,
        (_, false) => &AYU_LIGHT_ANSI,
    };
    (text, view, palette)
}

/// The Solarized variable block. Only backgrounds and their foregrounds: accent, shade and border
/// variables are left to GNOME.
fn css(dark: bool) -> String {
    let (base, raised, text) = match dark {
        true => (DARK_BASE, DARK_RAISED, DARK_TEXT),
        false => (LIGHT_BASE, LIGHT_RAISED, LIGHT_TEXT),
    };
    let mut out = String::from(":root {");
    for name in FLAT {
        out.push_str(&format!(
            " --{name}-bg-color: {base}; --{name}-fg-color: {text};"
        ));
    }
    for name in BACKDROP {
        out.push_str(&format!(" --{name}-backdrop-color: {base};"));
    }
    for name in RAISED {
        out.push_str(&format!(
            " --{name}-bg-color: {raised}; --{name}-fg-color: {text};"
        ));
    }
    out.push_str(" }");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solarized_css_paints_the_window_and_the_surfaces_above_it() {
        let light = css(false);
        assert!(light.contains("--window-bg-color: #fdf6e3;"), "{light}");
        assert!(light.contains("--view-bg-color: #fdf6e3;"), "{light}");
        assert!(light.contains("--popover-bg-color: #eee8d5;"), "{light}");
        assert!(light.contains("--window-fg-color: #657b83;"), "{light}");

        let dark = css(true);
        assert!(dark.contains("--window-bg-color: #002b36;"), "{dark}");
        assert!(dark.contains("--popover-bg-color: #073642;"), "{dark}");
    }

    /// The one-accent rule: nothing here may redefine the system accent.
    #[test]
    fn solarized_css_keeps_the_system_accent() {
        for dark in [false, true] {
            assert!(!css(dark).contains("--accent"));
        }
    }
}
