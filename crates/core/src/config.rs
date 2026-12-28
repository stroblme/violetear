//! `~/.config/violetear/config.toml`, after accent's config.
//!
//! The file is read at startup, watched while violetear runs and written back through `toml_edit`,
//! so a write changes only the keys violetear changed and the user's comments, order and formatting
//! stay as they wrote them. [`ConfigFile`] remembers the text it last read or wrote, which is how
//! a hand edit is told from violetear's own write coming back, and it never writes over a change it
//! has not taken in.
//!
//! ```toml
//! theme = "solarized"
//! focus_mode = false
//! auto_advance = true
//! trash_stacks = false
//! cull_partners = true
//! autoplay_videos = false
//! stacks = true
//! content_search = false
//! grid_size = 168
//! import_template = "{year}/{year}-{month}-{day}/{name}"
//! import_move = false
//! burst_gap_s = 1.0
//! similar_distance = 10
//! slideshow_interval_s = 4.0
//! remote_cache_gib = 2
//! recent_libraries = ["/home/me/Pictures", "/home/me/Scans"]
//! last_library = "/home/me/Pictures"
//!
//! [quality]
//! blur = 1.0
//! clipped = 0.25
//! dark = 0.15
//! bright = 0.85
//!
//! [presets.Warm]
//! exposure = 0.3
//! white_balance = { temperature = 0.2 }
//!
//! [[smart_album]]
//! name = "Best of the year"
//! query = "rating:>=4 taken:last-1-year"
//!
//! [[export_preset]]
//! name = "Web"
//! format = "jpeg"
//! quality = 85
//! size = "long_edge"
//! pixels = 2048
//! template = "{name}-web"
//! metadata = "no_gps"
//!
//! [[nextcloud]]
//! server = "https://cloud.example"
//! login = "me@example.org"
//! user = "me"
//! folders = ["Photos"]
//!
//! [[camera]]
//! address = "192.168.1.20"
//! user = "Ab12Cd34"
//! fingerprint = "SHA256:Ny5qNrDmZtx3ppDoC3wxqN9oHpaOd2/R1zk9bbFIXJA"
//! ```
//!
//! A recent library is a folder's path, or the address of a library elsewhere, as
//! `ssh://host/srv/photos` or a Nextcloud folder's WebDAV address.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::develop::Params;
use crate::export::ExportPreset;
use crate::quality::Thresholds;
use crate::{Error, Result};

/// How many libraries [`Config::recent_libraries`] keeps.
pub const RECENT: usize = 10;

/// The colour scheme: libadwaita's three, and Solarized over them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Light or dark as the system says.
    #[default]
    System,
    Light,
    Dark,
    /// Solarized's light or dark half, as the system says.
    Solarized,
}

/// What `config.toml` sets. A key the file leaves out has its default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: Theme,
    /// Fade the header bars, the tab bar and the sidebar while photos are stepped through from
    /// the keyboard. On by default.
    pub focus_mode: bool,
    /// Show the next photo after one is culled in the loupe, compare or survey. Off by default.
    pub auto_advance: bool,
    /// Move every photo of a closed stack to the Trash with its top. On by default.
    pub trash_stacks: bool,
    /// Reach a photo's RAW+JPEG partners with a cull or an Info edit in the duplicates and
    /// quality tabs. On by default.
    pub cull_partners: bool,
    /// Play a video as the loupe shows it, muted until one is unmuted. On by default.
    pub autoplay_videos: bool,
    /// Show a stack as one cell in the grid, as the header's Stacks toggle says. On by default.
    pub stacks: bool,
    /// Find photos by what they show, which takes the model's files in the cache too. Off by
    /// default, and on only once they were downloaded.
    pub content_search: bool,
    /// How wide a grid cell's thumbnail is in logical pixels, one of the steps the grid's zoom
    /// takes. 168 by default.
    pub grid_size: u32,
    /// The name template the last import filed its photos by (`rename::Template`).
    pub import_template: String,
    /// Whether the last import moved its photos, deleting each source once it was copied.
    pub import_move: bool,
    /// The longest gap in seconds between two shots of one camera in one folder that stacks
    /// them as a burst (`stack`).
    pub burst_gap_s: f64,
    /// The most bits two photos' pHashes may differ in for them to be similar (`similar`).
    pub similar_distance: u32,
    /// How long the slideshow shows each photo, in seconds.
    pub slideshow_interval_s: f64,
    /// How many GiB the copies fetched from each host or WebDAV server take at most, those used
    /// least recently going first.
    pub remote_cache_gib: u32,
    /// The libraries opened before, newest first and at most [`RECENT`] of them.
    pub recent_libraries: Vec<PathBuf>,
    /// The library reopened at startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_library: Option<PathBuf>,
    /// What the quality scan calls blurred or badly exposed. Tables go last, after every plain
    /// key.
    pub quality: Thresholds,
    /// Saved adjustments by name, which the editor applies to a photo or a batch, each written
    /// with only what differs from the defaults.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", serialize_with = "lean")]
    pub presets: BTreeMap<String, Params>,
    /// Saved searches, each run over the whole library.
    #[serde(rename = "smart_album", skip_serializing_if = "Vec::is_empty")]
    pub smart_albums: Vec<SmartAlbum>,
    /// Saved ways to export (`export::ExportPreset`).
    #[serde(rename = "export_preset", skip_serializing_if = "Vec::is_empty")]
    pub export_presets: Vec<ExportPreset>,
    /// The Nextcloud accounts signed in, whose app passwords the keyring keeps.
    #[serde(rename = "nextcloud", skip_serializing_if = "Vec::is_empty")]
    pub nextcloud: Vec<NextcloudAccount>,
    /// The cameras remembered for Wi-Fi, whose passwords the keyring keeps.
    #[serde(rename = "camera", skip_serializing_if = "Vec::is_empty")]
    pub cameras: Vec<WifiCamera>,
    /// What violetear keeps for each library, by its path or address as the recent libraries name
    /// it, after accent's per-vault tables.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub libraries: BTreeMap<String, LibraryConfig>,
}

/// What violetear keeps for one library, a `[libraries."<path or address>"]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryConfig {
    /// The folders hidden from the grid, relative to the library, sorted, whose photos a listing
    /// of a folder above them leaves out (`Query::hiding`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

/// A Nextcloud account, a `[[nextcloud]]` table, whose app password lives in the keyring and
/// never here. A library on it is the WebDAV address of one of its folders among the recent
/// libraries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextcloudAccount {
    /// The server's address without a trailing slash, as `https://cloud.example`.
    pub server: String,
    /// The login name the app password goes with.
    pub login: String,
    /// The user's id, which names the folder of their files and may differ from the login name.
    pub user: String,
    /// The folders opened as libraries, from the account's files, `""` being all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
}

/// A camera reached over Wi-Fi, a `[[camera]]` table, whose password lives in the keyring and
/// never here, and whose key violetear's own known_hosts keeps beside this fingerprint of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiCamera {
    /// Its address on the network, as typed.
    pub address: String,
    /// The user its Access Authen. Info shows.
    pub user: String,
    /// The fingerprint of its SSH key, as the camera shows it.
    pub fingerprint: String,
}

/// A saved search, a `[[smart_album]]` table, whose query runs over the whole library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartAlbum {
    pub name: String,
    /// The search, as `Query::parse` reads it.
    pub query: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: Theme::System,
            focus_mode: true,
            auto_advance: false,
            trash_stacks: true,
            cull_partners: true,
            autoplay_videos: true,
            stacks: true,
            content_search: false,
            grid_size: 168,
            import_template: "{year}/{year}-{month}-{day}/{name}".to_string(),
            import_move: false,
            burst_gap_s: 1.0,
            // The generated library's unrelated photos lie 16 bits apart or more.
            similar_distance: 10,
            slideshow_interval_s: 4.0,
            remote_cache_gib: 2,
            recent_libraries: Vec::new(),
            last_library: None,
            quality: Thresholds::default(),
            presets: BTreeMap::new(),
            smart_albums: Vec::new(),
            export_presets: Vec::new(),
            nextcloud: Vec::new(),
            cameras: Vec::new(),
            libraries: BTreeMap::new(),
        }
    }
}

/// `presets` with only the values that differ from the defaults, so a preset reads as what it
/// changes, each value written as the f32 it is. Every level of [`Params`] reads with its
/// defaults, so the rest comes back as it was, and a preset of defaults is an empty table.
fn lean<S: serde::Serializer>(
    presets: &BTreeMap<String, Params>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    use serde::ser::Error as _;
    let value = |p: &Params| toml::Value::try_from(p).map_err(S::Error::custom);
    let default = value(&Params::default())?;
    let mut lean = BTreeMap::new();
    for (name, params) in presets {
        lean.insert(name, without(value(params)?, &default));
    }
    lean.serialize(serializer)
}

/// `value` without the table keys whose value `default` shares, down through the tables and
/// through arrays of the default's length, element by element so each keeps its place.
fn without(value: toml::Value, default: &toml::Value) -> toml::Value {
    use toml::Value::{Array, Float, Table};
    // What a value with no default is compared with, which takes nothing out of it.
    let none = Table(toml::Table::new());
    match (value, default) {
        (Table(table), Table(default)) => Table(
            (table.into_iter())
                .filter(|(key, v)| default.get(key) != Some(v))
                .map(|(key, v)| {
                    let d = default.get(&key).unwrap_or(&none);
                    (key, without(v, d))
                })
                .collect(),
        ),
        (Array(items), Array(default)) if items.len() == default.len() => Array(
            items
                .into_iter()
                .zip(default)
                .map(|(v, d)| without(v, d))
                .collect(),
        ),
        (Array(items), _) => Array(items.into_iter().map(|v| without(v, &none)).collect()),
        // The shortest text that reads back as the same f32, `0.3` and not `0.30000001192…`.
        (Float(f), _) => Float((f as f32).to_string().parse().unwrap_or(f)),
        (v, _) => v,
    }
}

impl Config {
    /// Put `root` first among the recent libraries, once and at most [`RECENT`] of them, and make
    /// it the one reopened at startup.
    pub fn touch_library(&mut self, root: &Path) {
        self.recent_libraries.retain(|p| p != root);
        self.recent_libraries.insert(0, root.to_path_buf());
        self.recent_libraries.truncate(RECENT);
        self.last_library = Some(root.to_path_buf());
    }

    /// The folders hidden from the grid of the library at `address`.
    pub fn hidden(&self, address: &str) -> &[String] {
        self.libraries.get(address).map_or(&[], |l| &l.hidden)
    }

    /// Hide the folder `rel` of the library at `address` from the grid, or show it again, the
    /// library's table going once it holds nothing.
    pub fn set_hidden(&mut self, address: &str, rel: &str, hidden: bool) {
        let library = self.libraries.entry(address.to_string()).or_default();
        match (
            library.hidden.binary_search_by(|h| h.as_str().cmp(rel)),
            hidden,
        ) {
            (Err(at), true) => library.hidden.insert(at, rel.to_string()),
            (Ok(at), false) => {
                library.hidden.remove(at);
            }
            _ => {}
        }
        if *library == LibraryConfig::default() {
            self.libraries.remove(address);
        }
    }

    /// Take `root` out of the recent libraries, and out of startup if it was the last one open.
    pub fn forget_library(&mut self, root: &Path) {
        self.recent_libraries.retain(|p| p != root);
        if self.last_library.as_deref() == Some(root) {
            self.last_library = None;
        }
    }
}

/// `config.toml` on disk, and the text violetear last read from it or wrote to it.
pub struct ConfigFile {
    path: PathBuf,
    known: Option<String>,
}

/// A change to `config.toml` taken in by [`ConfigFile::reread`].
#[derive(Debug)]
pub struct Reread {
    pub config: Config,
    /// Whether it holds a change of violetear's the file does not, and so still wants a save.
    pub unwritten: bool,
}

impl Default for ConfigFile {
    /// `config.toml` in violetear's config directory.
    fn default() -> Self {
        ConfigFile::at(crate::paths::config_dir().join("config.toml"))
    }
}

impl ConfigFile {
    /// The config file at `path`, not read yet.
    pub fn at(path: PathBuf) -> ConfigFile {
        ConfigFile { path, known: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The config, or the defaults for a file that is missing or does not parse, so a mistake in
    /// a hand edit never stops violetear starting. A file that does not parse is moved aside to
    /// `config.toml.broken` first, so the next save cannot write the defaults over it, and the
    /// error says what was wrong with it.
    pub fn load(&mut self) -> (Config, Option<Error>) {
        let read = on_disk(&self.path).and_then(|text| match text {
            Some(text) => parse(&text, &self.path).map(|config| (config, Some(text))),
            None => Ok((Config::default(), None)),
        });
        let e = match read {
            Ok((config, text)) => {
                self.known = text;
                return (config, None);
            }
            Err(e) => e,
        };
        self.known = None;
        let aside = self.path.with_extension("toml.broken");
        match std::fs::rename(&self.path, &aside) {
            Ok(()) => tracing::warn!(
                "{e}; using defaults, the file is kept as {}",
                aside.display()
            ),
            Err(re) => tracing::warn!("{e}; using defaults, and cannot move it aside: {re}"),
        }
        (Config::default(), Some(e))
    }

    /// Write `config`, unless the file holds a change violetear has not taken in yet
    /// ([`reread`](Self::reread)): then nothing is written and the answer is `false`. That is
    /// what keeps a hand edit, or a file that no longer parses, from being written over.
    pub fn save(&mut self, config: &Config) -> Result<bool> {
        // An error rather than `None`: a file that cannot be read is not a file that is not
        // there, and the defaults must never land over bytes nobody has seen.
        let on_disk = on_disk(&self.path)?;
        if on_disk.is_some() && on_disk != self.known {
            return Ok(false);
        }
        let text = edited(on_disk.as_deref(), config).map_err(|e| unreadable(&self.path, e))?;
        // Nothing moved, so the user's file is left as it is.
        if on_disk.as_ref() == Some(&text) {
            return Ok(true);
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
        }
        crate::fs::write(&self.path, text.as_bytes(), None)?;
        self.known = Some(text);
        Ok(true)
    }

    /// Take in a change someone else made to the file: its config, with whatever violetear changed
    /// in `ours` since it last read or wrote the file kept on top, key by key. Where both changed
    /// one key the file wins, since that is what someone just typed, and the log names the key.
    /// `None` when the file holds nothing new, and an error when it does not parse, when nothing
    /// is taken in and [`save`](Self::save) keeps refusing until it does.
    pub fn reread(&mut self, ours: &Config) -> Result<Option<Reread>> {
        let text = on_disk(&self.path)?;
        let Some(file) = theirs(text.as_deref(), self.known.as_deref(), &self.path)? else {
            return Ok(None);
        };
        // What violetear last had on disk, which is what both sides moved on from.
        let base = (self.known.as_deref())
            .and_then(|known| parse(known, &self.path).ok())
            .unwrap_or_default();
        let value = |c: &Config| toml::Value::try_from(c).map_err(|e| unreadable(&self.path, e));
        let (base, ours, file) = (value(&base)?, value(ours)?, value(&file)?);
        let mut lost = Vec::new();
        let merged = merge(Some(&base), Some(&ours), Some(&file), "", &mut lost)
            .ok_or_else(|| Error::Config("merging config.toml".to_string()))?;
        for key in lost {
            tracing::warn!(
                "config.toml: `{key}` was changed by hand and here at once; the file's value is kept"
            );
        }
        self.known = text;
        Ok(Some(Reread {
            unwritten: merged != file,
            config: merged.try_into().map_err(|e| unreadable(&self.path, e))?,
        }))
    }

    /// The keys of the file as last read that this violetear does not keep, as a newer one may
    /// have written, which a write drops: those missing from its config read and written back,
    /// as violetear-cli finds a preset's. A preset is written back whole, since `lean` leaves out
    /// the defaults it reads back all the same.
    pub fn unknown(&self) -> Vec<String> {
        let text = self.known.as_deref().unwrap_or_default();
        let (Ok(given), Ok(config)) = (text.parse::<toml::Table>(), toml::from_str::<Config>(text))
        else {
            return Vec::new();
        };
        let Ok(toml::Value::Table(mut kept)) = toml::Value::try_from(&config) else {
            return Vec::new();
        };
        let whole = (config.presets.iter())
            .filter_map(|(name, params)| Some((name.clone(), toml::Value::try_from(params).ok()?)));
        kept.insert("presets".to_string(), toml::Value::Table(whole.collect()));
        missing(&toml::Value::Table(given), &toml::Value::Table(kept), "")
    }
}

/// The keys of `given` that `kept` lacks, down through its tables and arrays, each by its path
/// from `at`, quoted where it is no bare TOML key.
pub fn missing(given: &toml::Value, kept: &toml::Value, at: &str) -> Vec<String> {
    use toml::Value::{Array, Table};
    let path = |key: &str| {
        let bare = (key.chars()).all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        let key = if bare {
            key.to_string()
        } else {
            format!("{key:?}")
        };
        if at.is_empty() {
            key
        } else {
            format!("{at}.{key}")
        }
    };
    match (given, kept) {
        (Table(given), Table(kept)) => (given.iter())
            .flat_map(|(key, value)| match kept.get(key) {
                Some(kept) => missing(value, kept, &path(key)),
                None => vec![path(key)],
            })
            .collect(),
        (Array(given), Array(kept)) => (given.iter().zip(kept).enumerate())
            .flat_map(|(i, (given, kept))| missing(given, kept, &path(&i.to_string())))
            .collect(),
        _ => Vec::new(),
    }
}

/// `text` as a config, `path` only naming it in the error.
fn parse(text: &str, path: &Path) -> Result<Config> {
    toml::from_str(text).map_err(|e| unreadable(path, e))
}

/// The file's text, or `None` if it is not there. A file that cannot be read or is not UTF-8 is
/// an error, so its unknown contents are never written over.
fn on_disk(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(path.display(), e)),
    }
}

/// The file's config when its `text` is not the `known` one violetear last read or wrote.
fn theirs(text: Option<&str>, known: Option<&str>, path: &Path) -> Result<Option<Config>> {
    match text {
        Some(text) if Some(text) != known => parse(text, path).map(Some),
        _ => Ok(None),
    }
}

/// `config` as the text of `config.toml`: `file`, the text on disk, with only the keys whose value
/// `config` changed rewritten, added or removed, so the comments, order and formatting of the
/// rest stay as the user wrote them. With no file yet, or one that does not read as a config, the
/// whole config pretty-printed.
fn edited(file: Option<&str>, config: &Config) -> std::result::Result<String, String> {
    let pretty = toml::to_string_pretty(config).map_err(|e| e.to_string())?;
    let table = |c: &Config| match toml::Value::try_from(c) {
        Ok(toml::Value::Table(table)) => Some(table),
        _ => None,
    };
    let base = file.and_then(|f| toml::from_str::<Config>(f).ok());
    let (Some(file), Some(was), Some(now)) = (file, base.as_ref().and_then(table), table(config))
    else {
        return Ok(pretty);
    };
    let mut doc: toml_edit::DocumentMut = file.parse().map_err(|e| format!("{e}"))?;
    let fresh: toml_edit::DocumentMut = pretty.parse().map_err(|e| format!("{e}"))?;
    update(doc.as_table_mut(), &was, &now, fresh.as_table());
    Ok(doc.to_string())
}

/// Bring the table `doc` from `was` to `now`, both the config's values as it reads them, taking
/// a changed or new key from `fresh`, the same table pretty-printed. A changed value keeps the
/// comment and space around it, a key whose value did not change is left as written or left out
/// where the file left it out, and a key the config does not hold goes.
fn update(
    doc: &mut dyn toml_edit::TableLike,
    was: &toml::Table,
    now: &toml::Table,
    fresh: &dyn toml_edit::TableLike,
) {
    let gone: Vec<String> = doc
        .iter()
        .map(|(key, _)| key.to_string())
        .filter(|key| !now.contains_key(key))
        .collect();
    for key in gone {
        doc.remove(&key);
    }
    let empty = toml::Table::new();
    for (key, value) in now {
        let before = was.get(key);
        let Some(new) = fresh.get(key) else {
            continue;
        };
        // Down into a table the file has, to prune it too, or into one it lacks that changed.
        if let toml::Value::Table(now) = value
            && doc
                .get(key)
                .map_or(before != Some(value), toml_edit::Item::is_table_like)
        {
            if doc.get(key).is_none() {
                let mut table = toml_edit::Table::new();
                // A header only where it holds no keys of its own, as an empty preset.
                table.set_implicit(!now.is_empty());
                doc.insert(key, toml_edit::Item::Table(table));
            }
            let was = match before {
                Some(toml::Value::Table(was)) => was,
                _ => &empty,
            };
            let old = doc
                .get_mut(key)
                .and_then(toml_edit::Item::as_table_like_mut);
            if let (Some(old), Some(new)) = (old, new.as_table_like()) {
                update(old, was, now, new);
            }
            continue;
        }
        if before == Some(value) {
            continue;
        }
        if let (Some(toml::Value::Array(was)), toml::Value::Array(now)) = (before, value)
            && let Some(toml_edit::Item::ArrayOfTables(old)) = doc.get_mut(key)
            && let toml_edit::Item::ArrayOfTables(new) = new
        {
            update_tables(old, was, now, new);
            continue;
        }
        match doc.get_mut(key) {
            Some(old) => {
                let decor = old.as_value().map(|v| v.decor().clone());
                *old = placed(new.clone());
                if let (Some(decor), Some(value)) = (decor, old.as_value_mut()) {
                    *value.decor_mut() = decor;
                }
            }
            None => {
                doc.insert(key, placed(new.clone()));
            }
        }
    }
}

/// Bring the list of tables `doc` from `was` to `now` as [`update`] does a table, each table that
/// did not change left as written. The app changes, adds or removes one at a time.
// ponytail: tables are told apart by their place, so of two changes in one write, as after saves
// that failed, one may take the comments of the table that stood there.
fn update_tables(
    doc: &mut toml_edit::ArrayOfTables,
    was: &[toml::Value],
    now: &[toml::Value],
    fresh: &toml_edit::ArrayOfTables,
) {
    let same = |(was, now): &(&toml::Value, &toml::Value)| was == now;
    let start = was.iter().zip(now).take_while(same).count();
    let ends = was[start..].iter().rev().zip(now[start..].iter().rev());
    let end = ends.take_while(same).count();
    let (gone, new) = (start..was.len() - end, start..now.len() - end);
    if gone.len() == new.len() {
        for at in new {
            if let (Some(table), Some(fresh)) = (doc.get_mut(at), fresh.get(at))
                && let (toml::Value::Table(was), toml::Value::Table(now)) = (&was[at], &now[at])
            {
                update(table, was, now, fresh);
            }
        }
        return;
    }
    let first = doc.get(0).and_then(toml_edit::Table::position);
    for _ in gone {
        doc.remove(start);
    }
    for at in new {
        if let Some(table) = fresh.get(at).cloned()
            && let Ok(mut table) = placed(toml_edit::Item::Table(table)).into_table()
        {
            // A table without a place is written after the one before it, which the first lacks.
            if at == 0 {
                table.set_position(first);
            }
            doc.insert(at, table);
        }
    }
}

/// `item` with no place of its own in the document, so the tables in it are written after the
/// table they now follow rather than where the pretty-printed config had them.
fn placed(mut item: toml_edit::Item) -> toml_edit::Item {
    fn unplace(item: &mut toml_edit::Item) {
        match item {
            toml_edit::Item::Table(table) => {
                table.set_position(None);
                for (_, item) in table.iter_mut() {
                    unplace(item);
                }
            }
            toml_edit::Item::ArrayOfTables(tables) => {
                for table in tables.iter_mut() {
                    table.set_position(None);
                    for (_, item) in table.iter_mut() {
                        unplace(item);
                    }
                }
            }
            _ => {}
        }
    }
    unplace(&mut item);
    item
}

/// Three-way merge of two configs that both moved on from `base`, as TOML values, key by key down
/// through the tables: a key the file (`theirs`) changed takes the file's value, every other key
/// keeps violetear's. A key both changed differently is pushed to `lost` by its dotted path, `at`
/// being where this value sits. `None` stands for a key that is absent.
fn merge(
    base: Option<&toml::Value>,
    ours: Option<&toml::Value>,
    theirs: Option<&toml::Value>,
    at: &str,
    lost: &mut Vec<String>,
) -> Option<toml::Value> {
    use toml::Value::Table;
    // A table on one side and nothing on the other is that table emptied there, so its keys still
    // merge one by one, while whether it is there at all, as an empty preset is, merges as a key.
    let there = match theirs.is_some() == base.is_some() {
        true => ours.is_some(),
        false => theirs.is_some(),
    };
    let empty = Table(toml::Table::new());
    let (ours, theirs) = match (ours, theirs) {
        (Some(Table(_)), None) => (ours, Some(&empty)),
        (None, Some(Table(_))) => (Some(&empty), theirs),
        sides => sides,
    };
    if let (Some(Table(o)), Some(Table(t))) = (ours, theirs) {
        let b = match base {
            Some(Table(b)) => b.clone(),
            _ => toml::Table::new(),
        };
        let keys: std::collections::BTreeSet<&String> =
            b.keys().chain(o.keys()).chain(t.keys()).collect();
        let merged: toml::Table = keys
            .into_iter()
            .filter_map(|k| {
                let at = match at {
                    "" => k.clone(),
                    at => format!("{at}.{k}"),
                };
                Some((k.clone(), merge(b.get(k), o.get(k), t.get(k), &at, lost)?))
            })
            .collect();
        return (there || !merged.is_empty()).then_some(Table(merged));
    }
    if theirs == base {
        return ours.cloned();
    }
    if ours != base && ours != theirs {
        lost.push(at.to_string());
    }
    theirs.cloned()
}

/// A config file that does not parse, or a config that does not serialise, by its path.
fn unreadable(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::Config(format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_in(dir: &tempfile::TempDir) -> ConfigFile {
        ConfigFile::at(dir.path().join("violetear/config.toml"))
    }

    #[test]
    fn a_missing_file_is_the_defaults_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        let (config, broken) = file.load();
        assert!(broken.is_none());
        assert_eq!(config, Config::default());
        assert!(config.focus_mode, "focus mode is on by default");
        assert!(config.stacks, "stacks show by default");
        assert!(!config.content_search, "nothing is downloaded unasked");
        let import = crate::rename::Template::parse(&config.import_template).unwrap();
        assert!(import.has_folders(), "an import files by date");
        assert!(!file.path().exists());
    }

    /// The user's file survives the save that follows a load which could not read it.
    #[test]
    fn a_broken_file_is_kept_aside_from_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        std::fs::write(file.path(), "theme = [ oops").unwrap();
        let (config, broken) = file.load();
        assert!(matches!(broken, Some(Error::Config(_))), "{broken:?}");
        assert_eq!(config, Config::default());
        assert!(file.save(&config).unwrap());
        let aside = dir.path().join("violetear/config.toml.broken");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "theme = [ oops");
    }

    /// violetear's own write changes the keys it changed and nothing else.
    #[test]
    fn a_save_keeps_the_files_comments_order_and_spacing() {
        let text = "# Mine, by hand.\nfocus_mode   = true # for culling\ntheme = \"dark\"\n";
        let mut config: Config = toml::from_str(text).unwrap();
        assert_eq!(
            edited(Some(text), &config).unwrap(),
            text,
            "nothing changed"
        );

        config.focus_mode = false;
        config.touch_library(Path::new("/p"));
        let written = edited(Some(text), &config).unwrap();
        assert!(
            written.starts_with(
                "# Mine, by hand.\nfocus_mode   = false # for culling\ntheme = \"dark\"\n"
            ),
            "{written}"
        );
        assert_eq!(toml::from_str::<Config>(&written).unwrap(), config);
    }

    /// A hand edit made while violetear runs is never written over, and is taken in under
    /// violetear's own change.
    #[test]
    fn a_hand_edit_is_taken_in_under_violetears_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        std::fs::write(file.path(), "theme = \"dark\"\n").unwrap();
        let (mut config, _) = file.load();
        assert!(file.reread(&config).unwrap().is_none(), "nothing new yet");

        config.focus_mode = false;
        std::fs::write(file.path(), "theme = \"light\"\n").unwrap();
        assert!(
            !file.save(&config).unwrap(),
            "the hand edit is not written over"
        );

        let taken = file.reread(&config).unwrap().unwrap();
        assert_eq!(taken.config.theme, Theme::Light);
        assert!(!taken.config.focus_mode);
        assert!(taken.unwritten);
        assert!(file.save(&taken.config).unwrap(), "taken in, so it saves");
        assert!(
            file.reread(&taken.config).unwrap().is_none(),
            "its own write"
        );

        std::fs::write(file.path(), "theme = [ oops").unwrap();
        assert!(file.reread(&taken.config).is_err());
        assert!(
            !file.save(&taken.config).unwrap(),
            "nor a file that does not parse"
        );
    }

    /// A preset is nested tables and arrays of tables, which violetear's own write adds and takes
    /// out key by key around the user's comments, and a hand edit of one is taken in.
    #[test]
    fn presets_save_and_go_around_the_files_comments() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        let text = "# Mine, by hand.\ntheme = \"dark\" # night\n";
        std::fs::write(file.path(), text).unwrap();
        let (mut config, _) = file.load();

        let mut warm = Params {
            exposure: 0.3,
            ..Params::default()
        };
        warm.white_balance.temperature = 0.2;
        warm.color.mixer[2].hue = -0.1;
        warm.curves.master = crate::develop::Curve(vec![[0.0, 0.05], [1.0, 1.0]]);
        config.presets.insert("Warm".to_string(), warm.clone());
        config
            .presets
            .insert("Plain".to_string(), Params::default());
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(written.starts_with(text), "{written}");
        assert!(
            written.contains("exposure = 0.3\n") && !written.contains("rolloff"),
            "only what differs from the defaults, as the f32 it is: {written}"
        );
        assert!(
            written.contains("[presets.Plain]\n") && !written.contains("exposure = 0.0"),
            "a preset of defaults is an empty table: {written}"
        );
        assert_eq!(toml::from_str::<Config>(&written).unwrap(), config);
        // With no file yet, the whole config pretty-printed.
        let fresh = edited(None, &config).unwrap();
        assert!(fresh.contains("[presets.Plain]\n"), "{fresh}");

        config.presets.remove("Warm");
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            written.starts_with(text) && !written.contains("Warm"),
            "{written}"
        );
        assert_eq!(toml::from_str::<Config>(&written).unwrap(), config);

        // A hand edit of a preset, which reads with defaults for what it leaves out.
        std::fs::write(
            file.path(),
            format!("{written}\n[presets.Cool]\nexposure = -0.5\n"),
        )
        .unwrap();
        let taken = file.reread(&config).unwrap().unwrap();
        assert_eq!(taken.config.presets["Cool"].exposure, -0.5);
        assert_eq!(taken.config.presets["Plain"], Params::default());
        assert!(!taken.unwritten);
        // The empty preset taken out by hand goes.
        std::fs::write(file.path(), written.replace("[presets.Plain]\n", "")).unwrap();
        let taken = file.reread(&taken.config).unwrap().unwrap();
        assert!(!taken.config.presets.contains_key("Plain"));
    }

    /// Smart albums are tables after the plain keys, and adding one keeps the file's comments.
    #[test]
    fn a_smart_album_round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        let text = "# Mine.\ntheme = \"dark\" # dim\n\n[[smart_album]]\nname = \"Picks\"\nquery = \"flag:pick\"\n";
        std::fs::write(file.path(), text).unwrap();
        let (mut config, _) = file.load();
        assert_eq!(config.smart_albums[0].query, "flag:pick");

        config.smart_albums.push(SmartAlbum {
            name: "Recent".to_string(),
            query: "taken:last-30-days".to_string(),
        });
        config.focus_mode = false;
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            written.starts_with("# Mine.\ntheme = \"dark\" # dim\n"),
            "{written}"
        );
        let (reread, broken) = ConfigFile::at(file.path().to_path_buf()).load();
        assert!(broken.is_none(), "{written}");
        assert_eq!(reread, config);
    }

    /// The comments above, inside and beside an album stay as it or another one changes, and the
    /// albums stay in their order, whatever tables lie between them.
    #[test]
    fn a_change_to_one_smart_album_leaves_the_rest_of_the_file_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        let text = "[presets.Warm]\nexposure = 0.3\n\n\
                    # The best.\n[[smart_album]]\nname = \"Picks\" # mine\n\
                    # No stars yet.\nquery = \"flag:pick\"\n\n\
                    [presets.Cool]\nexposure = 0.5\n\n\
                    # Last month's.\n[[smart_album]]\nquery   = \"taken:last-30-days\"\nname = \"Recent\"\n";
        std::fs::write(file.path(), text).unwrap();
        let (mut config, _) = file.load();
        let mut changed = |change: &dyn Fn(&mut Vec<SmartAlbum>)| {
            change(&mut config.smart_albums);
            assert!(file.save(&config).unwrap());
            let written = std::fs::read_to_string(file.path()).unwrap();
            let albums = toml::from_str::<Config>(&written).unwrap().smart_albums;
            assert_eq!(albums, config.smart_albums, "{written}");
            written
        };
        let album = |name: &str| SmartAlbum {
            name: name.to_string(),
            query: "rating:5".to_string(),
        };

        let renamed = changed(&|albums| albums[0].name = "Best".to_string());
        assert_eq!(renamed, text.replace("Picks", "Best"));
        let edited = changed(&|albums| albums[1].query = "taken:2026".to_string());
        assert_eq!(edited, renamed.replace("taken:last-30-days", "taken:2026"));
        let added = changed(&|albums| albums.push(album("Last")));
        assert!(added.starts_with(&edited), "{added}");
        // As Undo brings back the first one.
        let first = changed(&|albums| albums.insert(0, album("First")));
        let (above, below) = added.split_once("# The best.").unwrap();
        assert!(
            first.starts_with(above) && first.ends_with(below),
            "{first}"
        );
        assert_eq!(changed(&|albums| drop(albums.remove(0))), added);
        let removed = changed(&|albums| drop(albums.remove(0)));
        assert!(removed.contains("# Last month's.") && !removed.contains("# The best."));
    }

    /// An export preset reads with the defaults of what it leaves out, and adding one keeps the
    /// file's comments.
    #[test]
    fn an_export_preset_round_trips_through_the_file() {
        use crate::export::{Corner, Format, Metadata, Size, Watermark};
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        let text = "# Mine.\ntheme = \"dark\" # dim\n\n[[export_preset]]\nname = \"Archive\"\nformat = \"tiff\"\n";
        std::fs::write(file.path(), text).unwrap();
        let (mut config, broken) = file.load();
        assert!(broken.is_none(), "{broken:?}");
        let archive = &config.export_presets[0];
        assert_eq!((archive.format, archive.size), (Format::Tiff, None));
        assert_eq!(
            (archive.template.as_str(), archive.metadata),
            ("{name}", Metadata::All)
        );

        config.export_presets.push(ExportPreset {
            name: "Web".to_string(),
            format: Format::Jpeg { quality: 85 },
            size: Some(Size::Fit {
                width: 1920,
                height: 1080,
            }),
            template: "{year}/{name}-web".to_string(),
            metadata: Metadata::NoGps,
            watermark: Some(Watermark {
                text: "© Jane Doe".to_string(),
                corner: Corner::TopLeft,
                ..Watermark::default()
            }),
        });
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            written.starts_with("# Mine.\ntheme = \"dark\" # dim\n"),
            "{written}"
        );
        assert!(written.contains("size = \"fit\""), "{written}");
        let (reread, broken) = ConfigFile::at(file.path().to_path_buf()).load();
        assert!(broken.is_none(), "{written}");
        assert_eq!(reread, config);
    }

    /// A Nextcloud account keeps no password, and a library elsewhere stays among the recent
    /// libraries as its address, beside a folder's path.
    #[test]
    fn an_account_and_the_address_of_a_library_elsewhere_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        let mut config = Config::default();
        config.nextcloud.push(NextcloudAccount {
            server: "https://cloud.example".to_string(),
            login: "me@example.org".to_string(),
            user: "me".to_string(),
            folders: vec!["Photos".to_string()],
        });
        config.cameras.push(WifiCamera {
            address: "192.168.1.20".to_string(),
            user: "Ab12Cd34".to_string(),
            fingerprint: "SHA256:Ny5qNrDmZtx3ppDoC3wxqN9oHpaOd2/R1zk9bbFIXJA".to_string(),
        });
        let photos = "https://cloud.example/remote.php/dav/files/me/Photos";
        for library in ["/home/me/Pictures", "ssh://box:2222/srv/photos", photos] {
            config.touch_library(Path::new(library));
        }
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            written.contains(&format!("\"{photos}\""))
                && written.contains("\"ssh://box:2222/srv/photos\""),
            "{written}"
        );
        assert!(!written.contains("password"), "{written}");
        let (reread, broken) = ConfigFile::at(file.path().to_path_buf()).load();
        assert!(broken.is_none(), "{written}");
        assert_eq!(reread, config);
    }

    #[test]
    fn the_slideshow_shows_each_photo_four_seconds_unless_the_file_says_otherwise() {
        assert_eq!(Config::default().slideshow_interval_s, 4.0);
        let config: Config = toml::from_str("slideshow_interval_s = 2.5\n").unwrap();
        assert_eq!(config.slideshow_interval_s, 2.5);
    }

    #[test]
    fn a_library_opened_goes_first_once_and_ten_are_kept() {
        let mut config = Config::default();
        for i in 0..12 {
            config.touch_library(Path::new(&format!("/l{i}")));
        }
        config.touch_library(Path::new("/l5"));
        let recent: Vec<_> = config
            .recent_libraries
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        assert_eq!(recent[..3], ["/l5", "/l11", "/l10"]);
        assert_eq!(recent.len(), RECENT);
        assert_eq!(config.last_library.as_deref(), Some(Path::new("/l5")));

        config.forget_library(Path::new("/l5"));
        assert!(
            !config
                .recent_libraries
                .iter()
                .any(|p| p == Path::new("/l5"))
        );
        assert_eq!(config.last_library, None);
    }

    /// A key this violetear does not read, as a newer one writes, is named at the top, in a table
    /// and in a preset, a preset's default not among them, until a write drops it.
    #[test]
    fn a_newer_violetears_keys_are_named_until_a_write_drops_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        std::fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        let text = "theme = \"dark\"\nzoom_wheel = true\nlast_library = \"/p\"\n\
                    [quality]\nblur = 2.0\nnoise = 0.5\n\
                    [presets.Warm]\nexposure = 0.3\ntone = { contrast = 0.0 }\nglow = 0.5\n\
                    [libraries.\"/p\"]\nhidden = [\"a\"]\npinned = [\"b\"]\n\
                    [[smart_album]]\nname = \"Picks\"\nquery = \"flag:pick\"\n";
        std::fs::write(file.path(), text).unwrap();
        let (mut config, _) = file.load();
        assert_eq!(
            file.unknown(),
            [
                "libraries.\"/p\".pinned",
                "presets.Warm.glow",
                "quality.noise",
                "zoom_wheel"
            ]
        );
        config.focus_mode = false;
        assert!(file.save(&config).unwrap());
        assert_eq!(file.unknown(), Vec::<String>::new());
    }

    /// A library's hidden folders are a table of its own, kept sorted and once each, written
    /// after the plain keys, and the table goes with its last folder.
    #[test]
    fn a_hidden_folder_is_kept_per_library_and_its_table_goes_with_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = file_in(&dir);
        let mut config = Config::default();
        config.set_hidden("/home/me/Pictures", "b/edited", true);
        config.set_hidden("/home/me/Pictures", "a/edited", true);
        config.set_hidden("/home/me/Pictures", "a/edited", true);
        config.set_hidden("ssh://host/photos", "x", true);
        assert_eq!(config.hidden("/home/me/Pictures"), ["a/edited", "b/edited"]);
        assert!(file.save(&config).unwrap());
        let written = std::fs::read_to_string(file.path()).unwrap();
        assert!(
            written.contains("[libraries.\"/home/me/Pictures\"]\nhidden = ["),
            "{written}"
        );
        let (reread, broken) = ConfigFile::at(file.path().to_path_buf()).load();
        assert!(broken.is_none(), "{written}");
        assert_eq!(reread, config);

        config.set_hidden("ssh://host/photos", "x", false);
        assert!(config.hidden("ssh://host/photos").is_empty());
        assert!(!config.libraries.contains_key("ssh://host/photos"));
    }
}
