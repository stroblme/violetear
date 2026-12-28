//! Where violetear keeps its own files, by the XDG base directories, so nothing but the user's
//! photos and their sidecars is ever written into a library.

use std::path::{Path, PathBuf};

/// `$var` when it is set to an absolute path, else `~/<home_fallback>`.
fn xdg(var: &str, home_fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(home_fallback)))
        .unwrap_or_else(std::env::temp_dir)
}

/// `~/.config/violetear`, which holds `config.toml`.
pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("violetear")
}

/// `~/.local/state/violetear`, for the sessions.
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("violetear")
}

/// `~/.cache/violetear`, for the index, which can be deleted at any time.
pub fn cache_dir() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join("violetear")
}

/// `~/.cache/thumbnails`, the freedesktop thumbnail cache violetear shares with GNOME Files and
/// Loupe.
pub fn thumbnails_dir() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join("thumbnails")
}
