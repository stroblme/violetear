//! Name templates, shared by import and batch rename: text with tokens in braces, such as
//! `{year}/{year}-{month}-{day}/{camera}_{seq:4}`.
//!
//! A template names a file up to its extension, which every file keeps, so a RAW+JPEG pair named
//! by one template keeps being a pair and its sidecars keep finding it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Datelike as _, Local, NaiveDateTime, Timelike as _};
use rayon::prelude::*;

use super::{Disk, Files};
use crate::photo::{Exif, Kind};
use crate::{Error, Result};

/// One piece of a template: literal text or the value a token names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Name,
    Ext,
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Camera,
    /// The sequence number zero-padded to this many digits.
    Seq(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Template(Vec<Part>);

/// The tokens a window offers to insert, as they are written, the sequence padded to three digits.
/// `{ext}` is left out, since every name keeps its extension anyway.
pub const TOKENS: [&str; 9] = [
    "{name}", "{seq:3}", "{year}", "{month}", "{day}", "{hour}", "{minute}", "{second}", "{camera}",
];

/// What a template's tokens name for one photo and its partners.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fields {
    /// The file's name without its extension.
    pub name: String,
    /// The capture time, from EXIF or else the file's mtime.
    pub taken: NaiveDateTime,
    /// The fraction of that second, `None` where the EXIF tells none, which no token names.
    pub fraction: Option<String>,
    /// The camera's model as EXIF spells it, empty where none is named.
    pub camera: String,
    /// The place in capture order, from 1.
    pub seq: usize,
}

impl Template {
    /// Read `text`, refusing a token it does not know and a `{` without its `}`.
    ///
    /// A trailing `.{ext}` is the extension every name keeps anyway, so it is left out, and
    /// `{name}.{ext}` names a file as `{name}` does.
    pub fn parse(text: &str) -> Result<Template> {
        let mut parts = Vec::new();
        let mut rest = text.strip_suffix(".{ext}").unwrap_or(text);
        while let Some(open) = rest.find('{') {
            if open > 0 {
                parts.push(Part::Text(rest[..open].to_string()));
            }
            let close = rest[open..]
                .find('}')
                .ok_or_else(|| Error::Template(format!("{text} has a {{ without its }}")))?
                + open;
            let token = &rest[open + 1..close];
            parts.push(match token {
                "name" => Part::Name,
                "ext" => Part::Ext,
                "year" => Part::Year,
                "month" => Part::Month,
                "day" => Part::Day,
                "hour" => Part::Hour,
                "minute" => Part::Minute,
                "second" => Part::Second,
                "camera" => Part::Camera,
                "seq" => Part::Seq(0),
                _ => match token.strip_prefix("seq:").and_then(|n| n.parse().ok()) {
                    Some(width) => Part::Seq(width),
                    None => return Err(Error::Template(format!("{{{token}}} is not a token"))),
                },
            });
            rest = &rest[close + 1..];
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.to_string()));
        }
        Ok(Template(parts))
    }

    /// Whether the template makes folders, which only an import may.
    pub fn has_folders(&self) -> bool {
        (self.0.iter()).any(|part| matches!(part, Part::Text(text) if text.contains('/')))
    }

    /// Whether the template numbers its files by `{seq}`.
    pub fn counts(&self) -> bool {
        self.0.iter().any(|part| matches!(part, Part::Seq(_)))
    }

    /// The path `fields` make for a file with the extension `ext`, relative and with `/` between
    /// folders, `-{suffix}` going before the extension unless it is 0.
    ///
    /// A path with an empty part or one starting with a dot is refused, which an empty, absolute
    /// or `..` path has and a hidden name the library would never list.
    pub fn render(&self, fields: &Fields, ext: &str, suffix: u32) -> Result<String> {
        let mut out = String::new();
        let time = fields.taken;
        for part in &self.0 {
            // Writing into a String cannot fail.
            let _ = match part {
                Part::Text(text) => write!(out, "{text}"),
                Part::Name => write!(out, "{}", fields.name),
                Part::Ext => write!(out, "{ext}"),
                Part::Year => write!(out, "{:04}", time.year()),
                Part::Month => write!(out, "{:02}", time.month()),
                Part::Day => write!(out, "{:02}", time.day()),
                Part::Hour => write!(out, "{:02}", time.hour()),
                Part::Minute => write!(out, "{:02}", time.minute()),
                Part::Second => write!(out, "{:02}", time.second()),
                Part::Camera => write!(out, "{}", camera(&fields.camera)),
                Part::Seq(width) => write!(out, "{:0width$}", fields.seq),
            };
        }
        if suffix > 0 {
            let _ = write!(out, "-{suffix}");
        }
        let _ = write!(out, ".{ext}");
        if out.split('/').any(|p| p.is_empty() || p.starts_with('.')) {
            return Err(Error::Template(format!(
                "the template makes {out}, whose folders and name must neither be empty nor start with a dot"
            )));
        }
        Ok(out)
    }
}

/// `model` made safe for a file name on any disk: what a FAT card, exFAT or SMB cannot hold in a
/// name becomes `_`, and no model at all is `unknown`.
fn camera(model: &str) -> String {
    if model.is_empty() {
        return "unknown".to_string();
    }
    model
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

/// One photo and its partners: the files of one folder that share a stem, as a RAW+JPEG camera
/// writes them, which a template names alike.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    /// Rendered formats first, then by name.
    pub files: Vec<PathBuf>,
    pub fields: Fields,
}

/// `photos` grouped by folder and stem, in capture order, each with the fields its template names.
///
/// A group's capture time and camera come from the first of its files whose EXIF has a capture
/// time, a JPEG before its RAW as the cheaper read, and else from its first file's mtime with no
/// camera, so a CR3, whose EXIF does not read, takes its JPEG's. Ties in capture time go by path,
/// so a sequence is the same every time. The groups are read on rayon's pool, a thread per core.
pub(crate) fn groups(photos: Vec<PathBuf>) -> Result<Vec<Group>> {
    groups_in(photos, &Disk)
}

/// [`groups`] of photos that are `on` a server or the disk.
pub(crate) fn groups_in(photos: Vec<PathBuf>, on: &impl Files) -> Result<Vec<Group>> {
    groups_by(photos, |photo| on.exif(photo), |photo| on.mtime(photo))
}

/// [`groups`] of photos whose EXIF `exif` tells, and whose mtime `mtime`.
pub(crate) fn groups_by(
    photos: Vec<PathBuf>,
    exif: impl Fn(&Path) -> Option<Exif> + Sync,
    mtime: impl Fn(&Path) -> Result<SystemTime> + Sync,
) -> Result<Vec<Group>> {
    let mut by_stem: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();
    for photo in photos {
        let folder = photo.parent().unwrap_or(Path::new("")).to_path_buf();
        by_stem
            .entry((folder, stem(&photo)))
            .or_default()
            .push(photo);
    }
    let mut groups = by_stem
        .into_par_iter()
        .map(|((_, name), mut files)| {
            files.sort_by_key(|f| (Kind::of(f) != Some(Kind::Image), f.clone()));
            let told = |f: &PathBuf| {
                let exif = exif(f)?;
                Some((exif.taken?, exif.fraction, exif.model))
            };
            let (taken, fraction, camera) = match files.iter().find_map(told) {
                Some(found) => found,
                None => {
                    let modified = DateTime::<Local>::from(mtime(&files[0])?);
                    (modified.naive_local(), None, String::new())
                }
            };
            Ok(Group {
                files,
                fields: Fields {
                    name,
                    taken,
                    fraction,
                    camera,
                    seq: 0,
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    groups.sort_by(|a, b| (a.fields.taken, &a.files).cmp(&(b.fields.taken, &b.files)));
    for (i, group) in groups.iter_mut().enumerate() {
        group.fields.seq = i + 1;
    }
    Ok(groups)
}

/// The file name of `path` without its extension.
pub(crate) fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

/// The extension of `path`, as it is spelt.
pub(crate) fn ext(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_renders_every_token_and_refuses_what_names_no_file() {
        let fields = Fields {
            name: "IMG_0042".into(),
            taken: NaiveDateTime::parse_from_str("2025-08-03 06:04:09", "%Y-%m-%d %H:%M:%S")
                .unwrap(),
            fraction: None,
            camera: "Canon EOS R6/II: \"mk2\"".into(),
            seq: 7,
        };
        let render = |template: &str, suffix| {
            Template::parse(template).and_then(|t| t.render(&fields, "CR3", suffix))
        };
        for (template, suffix, expected) in [
            ("{name}", 0, "IMG_0042.CR3"),
            ("{name}", 2, "IMG_0042-2.CR3"),
            ("{name}.{ext}", 1, "IMG_0042-1.CR3"),
            ("{year}/{month}/{day}", 0, "2025/08/03.CR3"),
            ("{hour}{minute}{second}", 0, "060409.CR3"),
            ("{camera}", 0, "Canon EOS R6_II_ _mk2_.CR3"),
            ("{ext}/{seq}", 0, "CR3/7.CR3"),
            ("trip_{seq:3}", 1, "trip_007-1.CR3"),
        ] {
            assert_eq!(
                render(template, suffix).as_deref(),
                Ok(expected),
                "{template}"
            );
        }
        let unknown = Fields {
            camera: String::new(),
            ..fields.clone()
        };
        let t = Template::parse("{camera}/{name}").unwrap();
        assert_eq!(
            t.render(&unknown, "mp4", 0).as_deref(),
            Ok("unknown/IMG_0042.mp4")
        );
        assert!(t.has_folders());
        assert!(!Template::parse("{year}-{name}").unwrap().has_folders());
        for token in TOKENS {
            assert!(Template::parse(token).is_ok(), "{token}");
        }

        for template in [
            "{nme}",
            "{seq:x}",
            "{year",
            "",
            "/{name}",
            "../{name}",
            "{year}//{name}",
            "{name}/",
            ".{name}",
        ] {
            assert!(
                matches!(render(template, 0), Err(Error::Template(_))),
                "{template}"
            );
        }
    }
}
