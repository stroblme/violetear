//! What `config.toml` sets, only the theme so far.

/// The colour scheme: libadwaita's three, and Solarized over them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// Light or dark as the system says.
    #[default]
    System,
    Light,
    Dark,
    /// Solarized's light or dark half, as the system says.
    Solarized,
}
