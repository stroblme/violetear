//! `edit`, photos rendered with a set of adjustments and saved through `export` as the app saves
//! them, the EXIF and the sidecar going along, since the app holds its own edits in memory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use clap::builder::PossibleValuesParser;
#[cfg(feature = "mcp")]
use rmcp::schemars;
use serde::Serialize;
use toml::Value;
use violetear_core::Kind;
use violetear_core::config::{Config, ConfigFile, missing};
use violetear_core::develop::{Params, looks};
use violetear_core::export::{self, ExportOptions, Format, NameFields};

#[derive(clap::Args)]
pub struct Args {
    /// The photos to edit, in or out of a library.
    #[arg(required = true, value_name = "FILE")]
    pub files: Vec<PathBuf>,
    /// The folder to save into, made where it is missing, each photo named after its source.
    /// Two photos saved under one name, or a photo over itself, are refused before anything is
    /// saved.
    #[arg(long, required_unless_present = "overwrite")]
    pub out: Option<PathBuf>,
    /// Write over the files of those names already in --out.
    #[arg(long, conflicts_with = "overwrite")]
    pub replace: bool,
    /// Save over the originals in their own formats, which needs --yes.
    #[arg(long, conflicts_with_all = ["out", "format"], requires = "yes")]
    pub overwrite: bool,
    /// Confirm --overwrite.
    #[arg(long, requires = "overwrite")]
    pub yes: bool,
    /// A preset from the config, as `violetear-cli presets` lists them, applied first. A key of it
    /// that no adjustment has, as a newer violetear may write, is passed over with a warning.
    #[arg(long, value_name = "NAME")]
    pub preset: Option<String>,
    /// Adjustments as TOML in the form `violetear-cli params` prints, laid over the preset, so a
    /// key the file leaves out keeps the preset's value or else its default. A misspelt key is
    /// refused.
    #[arg(long, value_name = "FILE")]
    pub params: Option<PathBuf>,
    /// A built-in look, applied over the adjustments.
    #[arg(long, ignore_case = true,
          value_parser = PossibleValuesParser::new(looks().iter().map(|look| look.name)))]
    pub look: Option<String>,
    /// Set one adjustment last, by its dotted path in `violetear-cli params`, as in `exposure=0.5`,
    /// `tone.contrast=0.2` or `color.mixer.0.hue=0.1`, within its slider's range, from -1 to 1
    /// for most and from -5 to 5 EV for exposure. An unset crop is set whole, as in
    /// `geometry.crop={x=0.1, y=0, width=0.8, height=1}`, and `geometry.crop=none` unsets it.
    #[arg(long = "set", value_name = "KEY=VALUE", value_parser = assignment)]
    pub sets: Vec<(String, String)>,
    #[arg(long, value_enum, default_value_t = FormatArg::Jpeg)]
    pub format: FormatArg,
    /// The JPEG quality, from 1 to 100.
    #[arg(long, default_value_t = 90, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub quality: u8,
}

#[derive(Clone, Copy, Default, ValueEnum)]
#[cfg_attr(
    feature = "mcp",
    derive(serde::Deserialize, schemars::JsonSchema),
    serde(rename_all = "lowercase")
)]
pub enum FormatArg {
    #[default]
    Jpeg,
    Png,
    Tiff,
}

impl Args {
    /// The format `--out` saves in.
    pub fn format(&self) -> Format {
        match self.format {
            FormatArg::Jpeg => Format::Jpeg {
                quality: self.quality,
            },
            FormatArg::Png => Format::Png,
            FormatArg::Tiff => Format::Tiff,
        }
    }
}

/// `key=value`, split at the first `=`.
fn assignment(text: &str) -> Result<(String, String), String> {
    let (key, value) = text.split_once('=').ok_or("expected KEY=VALUE")?;
    Ok((key.to_string(), value.to_string()))
}

/// One saved photo as `edit` prints it.
#[derive(Serialize)]
struct Saved {
    source: PathBuf,
    saved: PathBuf,
}

/// Save each of `args.files` with the adjustments the flags name, and answer where each went in
/// their order. Once `stop` says so as a photo is done, no further one of a batch is started.
pub fn save(
    args: &Args,
    stop: impl Fn() -> bool + Sync,
) -> Result<Vec<violetear_core::Result<PathBuf>>> {
    // A RAW's start at its baseline, as in the Edit pane.
    let (rendered, raw) = (params(args, Kind::Image)?, params(args, Kind::Raw)?);
    let params = |file: &Path| match Kind::of(file) {
        Some(Kind::Raw) => raw.clone(),
        _ => rendered.clone(),
    };
    let opts = |format| ExportOptions {
        format,
        overwrite: args.overwrite || args.replace,
        ..ExportOptions::default()
    };
    let results = match &args.out {
        Some(out) => {
            let format = args.format();
            refuse_clashes(&args.files, out, &opts(format))?;
            std::fs::create_dir_all(out)
                .with_context(|| format!("cannot make the folder {}", out.display()))?;
            let go = AtomicBool::new(false);
            let done = |_| {
                if stop() {
                    go.store(true, Ordering::Relaxed);
                }
            };
            export::export_batch(&args.files, params, out, &opts(format), &go, done)
        }
        None => (args.files.iter())
            .map(|file| {
                let format = Format::of(file, args.quality).ok_or_else(|| {
                    let ext = (file.extension().and_then(|e| e.to_str())).unwrap_or("");
                    violetear_core::Error::Encode(format!(
                        "violetear saves JPEG, PNG and TIFF, not .{}",
                        ext.to_ascii_lowercase()
                    ))
                })?;
                export::export(file, &params(file), file, &opts(format)).map(|()| file.clone())
            })
            .collect(),
    };
    Ok(results)
}

/// Save each of `args.files` with the adjustments the flags name, and say what was saved. A
/// photo that fails says why on stderr after the others are saved, and the exit code is 1.
pub fn run(args: &Args, json: bool) -> Result<ExitCode> {
    let results = save(args, || false)?;
    let mut saved = Vec::new();
    let mut failed = false;
    for (source, result) in args.files.iter().zip(results) {
        match result {
            Ok(path) => saved.push(Saved {
                source: source.clone(),
                saved: path,
            }),
            Err(e) => {
                eprintln!("violetear-cli: cannot save {}: {e}", source.display());
                failed = true;
            }
        }
    }
    crate::print(json, &["SOURCE", "SAVED"], &saved, |s| {
        vec![
            s.source.display().to_string(),
            s.saved.display().to_string(),
        ]
    })?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Refuse a batch into `out` that would save two of `files` as one file, or one of them over
/// itself (`export::destinations`), before anything is saved.
fn refuse_clashes(files: &[PathBuf], out: &Path, opts: &ExportOptions) -> Result<()> {
    let dests = export::destinations(files, &NameFields::default(), out, opts);
    for (i, (file, dest)) in files.iter().zip(&dests).enumerate() {
        let dest = match dest {
            Ok(dest) => dest,
            Err(violetear_core::Error::Itself(_)) => bail!(
                "cannot save {} over itself, which --overwrite --yes does",
                file.display()
            ),
            Err(_) => continue,
        };
        if let Some(first) = dests[..i]
            .iter()
            .position(|d| d.as_ref().ok() == Some(dest))
        {
            let first = files[first].display();
            bail!(
                "cannot save {first} and {} both as {}",
                file.display(),
                dest.display()
            );
        }
    }
    Ok(())
}

/// The adjustments the flags name for a photo of `kind`, from its baseline, the preset's in its
/// place, then the file's over them, then the look, then each `--set`.
pub fn params(args: &Args, kind: Kind) -> Result<Params> {
    let mut params = Params::baseline(kind);
    if let Some(name) = &args.preset {
        let preset = (presets()?.remove(name)).ok_or_else(|| {
            anyhow!("cannot apply the preset {name}: the config has no such preset")
        })?;
        // As the Edit pane lays a preset onto a photo, in place of its baseline.
        params = preset.portable();
    }
    if let Some(path) = &args.params {
        let cannot = || format!("cannot read the adjustments in {}", path.display());
        let text = std::fs::read_to_string(path).with_context(cannot)?;
        let file: Value = toml::from_str(&text).map_err(|e| unreadable(cannot(), &text, &e))?;
        let mut tree = Value::try_from(&params)?;
        lay(&mut tree, file.clone());
        params = (tree.try_into())
            .map_err(|e: toml::de::Error| anyhow!("{}: {}", cannot(), e.message()))?;
        // A misspelt key is refused, as `--set` refuses one.
        let unknown = missing(&file, &Value::try_from(&params)?, "");
        if !unknown.is_empty() {
            bail!(
                "{}: the adjustments have no {}",
                cannot(),
                unknown.join(", ")
            );
        }
    }
    if let Some(name) = &args.look {
        let look = (looks().iter())
            .find(|look| look.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| anyhow!("cannot apply the look {name}: there is no such look"))?;
        look.lay(&mut params);
    }
    for (key, value) in &args.sets {
        params = set(&params, key, value)?;
    }
    Ok(params)
}

/// The config as `what` in it is needed, and its text, read here and not through
/// `ConfigFile::load`, which moves a file that does not parse aside.
pub fn config(what: &str) -> Result<(Config, String)> {
    let file = ConfigFile::default();
    let cannot = || format!("cannot read {what} in {}", file.path().display());
    let text = match std::fs::read_to_string(file.path()) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(cannot),
    };
    let config = toml::from_str(&text).map_err(|e| unreadable(cannot(), &text, &e))?;
    Ok((config, text))
}

/// The presets in the config.
pub fn presets() -> Result<BTreeMap<String, Params>> {
    let (config, text) = config("the presets")?;
    // A key no adjustment has, as a newer violetear may write, is passed over as the app passes it
    // over, and said so.
    let raw: toml::Table = toml::from_str(&text)?;
    for (name, preset) in &config.presets {
        if let Some(given) = raw.get("presets").and_then(|presets| presets.get(name)) {
            for key in missing(given, &Value::try_from(preset)?, "") {
                let file = ConfigFile::default();
                let path = file.path().display();
                eprintln!(
                    "violetear-cli: {path}: the preset {name}'s unknown key {key} is passed over"
                );
            }
        }
    }
    Ok(config.presets)
}

/// `e` in `text` after `what`, its message and line alone, without the snippet of the file that
/// spans several lines.
fn unreadable(what: String, text: &str, e: &toml::de::Error) -> anyhow::Error {
    let line = (e.span()).map(|s| text[..s.start].matches('\n').count() + 1);
    let at = line.map(|n| format!(" at line {n}")).unwrap_or_default();
    anyhow!("{what}{at}: {}", e.message())
}

/// `over` laid onto `tree` table by table, a value of any other kind replacing the one under it.
fn lay(tree: &mut Value, over: Value) {
    match (tree, over) {
        (Value::Table(tree), Value::Table(over)) => {
            for (key, value) in over {
                match tree.get_mut(&key) {
                    Some(under) => lay(under, value),
                    None => drop(tree.insert(key, value)),
                }
            }
        }
        (tree, over) => *tree = over,
    }
}

/// `params` with the value at the dotted `key` replaced by `value`, read as TOML or else as a
/// string, its numbers in the ranges of the Edit pane's sliders. `geometry.crop=none` unsets the
/// crop.
fn set(params: &Params, key: &str, value: &str) -> Result<Params> {
    // ponytail: the crop is the one adjustment that can be unset, for which TOML has no value. A
    // `none` for any key once another is.
    if (key, value) == ("geometry.crop", "none") {
        let mut params = params.clone();
        params.geometry.crop = None;
        return Ok(params);
    }
    let no_key = |key: &str| anyhow!("cannot set {key}: the adjustments have no such key");
    let value = (toml::from_str::<toml::Table>(&format!("v = {value}")).ok())
        .and_then(|mut t| t.remove("v"))
        .unwrap_or_else(|| Value::String(value.to_string()));
    let mut tree = Value::try_from(params)?;
    *at(&mut tree, key, true).ok_or_else(|| no_key(key))? = value.clone();
    let params: Params = (tree.try_into())
        .map_err(|e: toml::de::Error| anyhow!("cannot set {key}: {}", e.message()))?;
    // Serde passes over a key `Params` does not have, so a misspelt one would set nothing.
    let mut kept = Value::try_from(&params)?;
    let kept = at(&mut kept, key, false).ok_or_else(|| no_key(key))?;
    if let Some(inner) = missing(&value, kept, key).first() {
        return Err(no_key(inner));
    }
    // Checked as given, since the f32 it became may lie a hair outside a range's end.
    in_range(key, &value)?;
    Ok(params)
}

/// Refuse a number in `value`, set at the dotted `key`, outside its [`range`].
fn in_range(key: &str, value: &Value) -> Result<()> {
    let number = match value {
        Value::Table(table) => {
            return (table.iter()).try_for_each(|(k, v)| in_range(&format!("{key}.{k}"), v));
        }
        Value::Array(items) => {
            return (items.iter().enumerate())
                .try_for_each(|(i, v)| in_range(&format!("{key}.{i}"), v));
        }
        Value::Float(number) => *number,
        Value::Integer(number) => *number as f64,
        _ => return Ok(()),
    };
    let (min, max) = range(key);
    if !(min..=max).contains(&number) {
        bail!("cannot set {key} to {number}: it runs from {min} to {max}");
    }
    Ok(())
}

/// The range of the number at the dotted `key`, its slider's in the Edit pane
/// (`apps/gtk/src/edit/sliders.rs`), and 0 to 1 for a crop, a curve's point or a spot.
// ponytail: a copy of the sliders' ranges, since the CLI links no GTK. A table in the core that
// both read, once the two drift.
pub fn range(key: &str) -> (f64, f64) {
    match key {
        "exposure" => (-5.0, 5.0),
        "geometry.straighten" => (-45.0, 45.0),
        // Any number of quarter turns.
        "geometry.rotate" => (0.0, 255.0),
        // From 0.4 to 3 pixels of a 24 MP photo's short edge, 4000 of them.
        "detail.sharpen_radius" => (0.4 / 4000.0, 3.0 / 4000.0),
        "retouch.feather" => (0.0, 0.1),
        "rolloff"
        | "detail.luma_nr"
        | "detail.chroma_nr"
        | "detail.sharpen_amount"
        | "detail.sharpen_threshold" => (0.0, 1.0),
        _ if ["geometry.crop", "curves.", "retouch."]
            .iter()
            .any(|p| key.starts_with(p)) =>
        {
            (0.0, 1.0)
        }
        _ => (-1.0, 1.0),
    }
}

/// The value at the dotted `key` in `tree`, an array's items named by their index. With `make`
/// a table's last key is made where it is missing, as an unset crop's is.
fn at<'a>(tree: &'a mut Value, key: &str, make: bool) -> Option<&'a mut Value> {
    let (first, rest) = match key.split_once('.') {
        Some((first, rest)) => (first, Some(rest)),
        None => (key, None),
    };
    let next = match tree {
        Value::Table(table) => match make && rest.is_none() {
            true => Some(table.entry(first).or_insert(Value::Boolean(false))),
            false => table.get_mut(first),
        },
        Value::Array(items) => items.get_mut(first.parse::<usize>().ok()?),
        _ => None,
    }?;
    match rest {
        Some(rest) => at(next, rest, make),
        None => Some(next),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dotted_key_sets_one_adjustment_and_a_misspelt_one_is_refused() {
        let params = Params::default();
        let hue = set(&params, "color.mixer.2.hue", "0.1").unwrap();
        assert_eq!(hue.color.mixer[2].hue, 0.1);
        let exposure = set(&params, "exposure", "1").unwrap();
        assert_eq!(exposure.exposure, 1.0, "an integer reads as a float");
        let crop = set(&params, "geometry.crop", "{x=0.1, width=0.5}").unwrap();
        assert_eq!(crop.geometry.crop.map(|c| (c.x, c.width)), Some((0.1, 0.5)));
        let uncropped = set(&crop, "geometry.crop", "none").unwrap();
        assert_eq!(uncropped.geometry.crop, None);
        for (key, value) in [
            ("tone.contrst", "0.2"),
            ("color.mixer.8.hue", "0.1"),
            ("geometry.crop.x", "0.1"),
            ("exposure", "bright"),
            ("tone", "{contrst=0.1}"),
            // Out of the sliders' ranges.
            ("tone.contrast", "20"),
            ("exposure", "nan"),
            ("tone", "{contrast=2}"),
            ("geometry.crop", "{x=-0.1}"),
        ] {
            assert!(set(&params, key, value).is_err(), "{key}={value}");
        }
        let misspelt = set(&params, "tone.contrst", "20").unwrap_err().to_string();
        assert!(misspelt.contains("no such key"), "{misspelt}");
    }

    #[test]
    fn a_file_laid_over_a_preset_keeps_what_it_leaves_out() {
        let preset = Params {
            exposure: 1.0,
            ..Params::default()
        };
        let mut tree = Value::try_from(&preset).unwrap();
        lay(&mut tree, toml::from_str("[tone]\ncontrast = 0.2").unwrap());
        let params: Params = tree.try_into().unwrap();
        assert_eq!((params.exposure, params.tone.contrast), (1.0, 0.2));
    }
}
