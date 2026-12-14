//! `colibri-cli`, colibri without its window, for scripts and agents in a terminal.
//!
//! `query` and `meta` read a library's index once a walk has brought it up to date, `meta set`
//! writes sidecars through `Library::set_meta` as the app does, and `edit` renders photos with a
//! set of adjustments and saves them through `export`, since the app holds its edits in memory.
//! Each command prints a table, or one JSON object a line with `--json`. An error exits with 1
//! and a line on stderr, and a usage error with 2, as clap does. `serve` is the server a window
//! on another machine uploads over ssh, answering JSON-RPC on stdin and stdout.

mod edit;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use colibri_core::develop::{Params, looks};
use colibri_core::{Event, Flag, Label, Library, Meta, Photo, Query};
use serde::Serialize;

#[derive(Parser)]
#[command(
    name = "colibri-cli",
    version,
    about = "Search, cull and edit a colibri library without the window"
)]
struct Cli {
    /// Print one JSON object a line in place of a table.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the photos a search matches, by capture time.
    Query {
        /// The library's root folder.
        library: PathBuf,
        /// Words and qualifiers as the app's search reads them, such as
        /// `rating:>=4 tag:beach taken:2026 -flag:reject`, quoted for the shell.
        query: Vec<String>,
        /// Search only this folder and those below it, named from the library root.
        #[arg(long)]
        folder: Option<String>,
    },
    /// Print photos' metadata, or change it with `meta set`.
    #[command(
        args_conflicts_with_subcommands = true,
        subcommand_negates_reqs = true,
        arg_required_else_help = true
    )]
    Meta {
        #[command(subcommand)]
        set: Option<MetaCmd>,
        #[command(flatten)]
        photos: Option<Photos>,
    },
    /// Render photos with a set of adjustments and save them, with their EXIF and sidecars.
    Edit(edit::Args),
    /// Print the default adjustments as TOML, every key `edit --set` can name.
    Params,
    /// List the built-in looks `edit --look` applies.
    Looks,
    /// List the presets in the config, which `edit --preset` applies.
    Presets,
    /// Serve a library as JSON-RPC on stdin and stdout, for a window on another machine that
    /// reaches this one over ssh. It ends when stdin closes, and logs to stderr only.
    Serve {
        /// The library's root folder.
        library: PathBuf,
    },
}

/// Photos of a library, by their paths from its root.
#[derive(clap::Args)]
struct Photos {
    /// The library's root folder.
    library: PathBuf,
    /// Photos by their paths from the library root.
    #[arg(required = true, value_name = "PATH")]
    rels: Vec<String>,
}

#[derive(Subcommand)]
enum MetaCmd {
    /// Change photos' metadata in their sidecars, as the app writes it, and print it.
    Set {
        #[command(flatten)]
        photos: Photos,
        #[command(flatten)]
        change: Change,
    },
}

/// What `meta set` changes, each field left as it is where its flag is not given.
#[derive(clap::Args)]
struct Change {
    /// 1 to 5 stars, or 0 for none. Stars lift a reject.
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
    rating: Option<u8>,
    /// A reject takes the stars.
    #[arg(long, value_enum)]
    flag: Option<FlagArg>,
    #[arg(long, value_enum)]
    label: Option<LabelArg>,
    /// Add a tag, nested with `/` as in `places/beach`.
    #[arg(long)]
    tag: Vec<String>,
    /// Take a tag away.
    #[arg(long)]
    untag: Vec<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    caption: Option<String>,
}

impl Change {
    fn apply(&self, meta: &mut Meta) {
        // The culling keys' rule (`apps/gtk/src/cull.rs`), since a sidecar keeps the stars and a
        // reject both in `xmp:Rating`.
        if let Some(stars) = self.rating {
            meta.rating = (stars > 0).then_some(stars);
            if meta.flag == Flag::Reject {
                meta.flag = Flag::None;
            }
        }
        if let Some(flag) = self.flag {
            meta.flag = match flag {
                FlagArg::None => Flag::None,
                FlagArg::Pick => Flag::Pick,
                FlagArg::Reject => Flag::Reject,
            };
            if meta.flag == Flag::Reject {
                meta.rating = None;
            }
        }
        if let Some(label) = self.label {
            meta.label = match label {
                LabelArg::None => None,
                LabelArg::Red => Some(Label::Red),
                LabelArg::Yellow => Some(Label::Yellow),
                LabelArg::Green => Some(Label::Green),
                LabelArg::Blue => Some(Label::Blue),
                LabelArg::Purple => Some(Label::Purple),
            };
        }
        meta.tags.retain(|t| !self.untag.contains(t));
        for tag in &self.tag {
            if !meta.tags.contains(tag) {
                meta.tags.push(tag.clone());
            }
        }
        if let Some(title) = &self.title {
            meta.title.clone_from(title);
        }
        if let Some(caption) = &self.caption {
            meta.caption.clone_from(caption);
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum FlagArg {
    None,
    Pick,
    Reject,
}

#[derive(Clone, Copy, ValueEnum)]
enum LabelArg {
    None,
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    run(cli.cmd, cli.json).unwrap_or_else(|e| {
        eprintln!("colibri-cli: {e:#}");
        ExitCode::FAILURE
    })
}

fn run(cmd: Cmd, json: bool) -> Result<ExitCode> {
    match cmd {
        Cmd::Query {
            library,
            query,
            folder,
        } => {
            let library = open(&library)?;
            let folder = folder.as_deref().unwrap_or("").trim_matches('/');
            let photos = library
                .photos_under(folder, &Query::parse(&query.join(" ")))
                .context("cannot search the library")?;
            print_photos(&photos, json)?;
        }
        Cmd::Meta {
            set: None,
            photos: Some(photos),
        } => {
            let library = open(&photos.library)?;
            print_photos(&found(&library, &photos.rels)?, json)?;
        }
        Cmd::Meta {
            set: Some(MetaCmd::Set { photos, change }),
            ..
        } => {
            let library = open(&photos.library)?;
            for photo in found(&library, &photos.rels)? {
                let mut meta = photo.meta;
                change.apply(&mut meta);
                (library.set_meta(&photo.rel, &meta))
                    .with_context(|| format!("cannot write the metadata of {}", photo.rel))?;
            }
            print_photos(&found(&library, &photos.rels)?, json)?;
        }
        Cmd::Meta { .. } => unreachable!("clap asks for photos or `set`"),
        Cmd::Edit(args) => return edit::run(&args, json),
        Cmd::Params => {
            let params = Params::default();
            let text = match json {
                true => serde_json::to_string(&params)? + "\n",
                false => toml::to_string_pretty(&params)?,
            };
            std::io::stdout()
                .write_all(text.as_bytes())
                .context("cannot print")?;
        }
        Cmd::Looks => print_names(json, looks().iter().map(|&(name, _)| name))?,
        Cmd::Presets => print_names(json, edit::presets()?.keys().map(String::as_str))?,
        Cmd::Serve { library } => {
            colibri_api::rpc::serve(&library, std::io::stdin(), std::io::stdout())
                .with_context(|| format!("cannot serve the library {}", library.display()))?
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The library at `root` once its worker's walk has brought the index up to date, which costs a
/// stat a photo where the index was current already.
// ponytail: the worker goes on to watch and to analyse, so dropping the library waits for one
// analysis batch. An open that only walks, if that wait ever shows.
fn open(root: &Path) -> Result<Library> {
    let cannot = || format!("cannot open the library {}", root.display());
    let (library, events) = Library::open(root).with_context(cannot)?;
    for event in events {
        match event {
            Event::Walked => return Ok(library),
            Event::WorkerGone(why) => bail!("{}: {why}", cannot()),
            _ => {}
        }
    }
    bail!("{}: its worker stopped before the walk ended", cannot())
}

/// The photos at `rels` as the index holds them.
fn found(library: &Library, rels: &[String]) -> Result<Vec<Photo>> {
    (rels.iter())
        .map(|rel| {
            let folder = rel.rsplit_once('/').map_or("", |(folder, _)| folder);
            let photos = library.photos(folder, &Query::default())?;
            (photos.into_iter().find(|p| &p.rel == rel))
                .ok_or_else(|| colibri_core::Error::NotFound(rel.clone()))
        })
        .collect::<colibri_core::Result<_>>()
        .context("cannot read the metadata")
}

/// One photo as `query` and `meta` print it.
#[derive(Serialize)]
struct Row<'a> {
    rel: &'a str,
    /// As `2025-08-03T06:15:00`, the camera's clock without a zone.
    taken: Option<String>,
    camera: String,
    /// 0 to 5 stars, 0 for none.
    rating: u8,
    flag: &'static str,
    label: &'static str,
    tags: &'a [String],
    title: &'a str,
    caption: &'a str,
}

fn print_photos(photos: &[Photo], json: bool) -> Result<()> {
    let rows: Vec<Row> = (photos.iter())
        .map(|p| Row {
            rel: &p.rel,
            taken: (p.exif.taken).map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string()),
            // As the Info pane names it, the model alone where it starts with the make.
            camera: match p.exif.model.starts_with(&p.exif.make) {
                true => p.exif.model.clone(),
                false => format!("{} {}", p.exif.make, p.exif.model)
                    .trim()
                    .to_string(),
            },
            rating: p.meta.rating.unwrap_or(0),
            flag: match p.meta.flag {
                Flag::None => "none",
                Flag::Pick => "pick",
                Flag::Reject => "reject",
            },
            label: match p.meta.label {
                None => "none",
                Some(Label::Red) => "red",
                Some(Label::Yellow) => "yellow",
                Some(Label::Green) => "green",
                Some(Label::Blue) => "blue",
                Some(Label::Purple) => "purple",
            },
            tags: &p.meta.tags,
            title: &p.meta.title,
            caption: &p.meta.caption,
        })
        .collect();
    let header = [
        "PATH", "TAKEN", "CAMERA", "RATING", "FLAG", "LABEL", "TAGS", "TITLE", "CAPTION",
    ];
    // A table leaves a field blank where it says nothing.
    let blank = |word: &str| if word == "none" { "" } else { word }.to_string();
    print(json, &header, &rows, |r| {
        vec![
            r.rel.to_string(),
            r.taken.clone().unwrap_or_default(),
            r.camera.clone(),
            match r.rating {
                0 => String::new(),
                stars => stars.to_string(),
            },
            blank(r.flag),
            blank(r.label),
            r.tags.join(", "),
            r.title.replace('\n', " "),
            r.caption.replace('\n', " "),
        ]
    })
}

/// A look or a preset as `looks` and `presets` print it.
#[derive(Serialize)]
struct Name<'a> {
    name: &'a str,
}

fn print_names<'a>(json: bool, names: impl Iterator<Item = &'a str>) -> Result<()> {
    let names: Vec<Name> = names.map(|name| Name { name }).collect();
    print(json, &["NAME"], &names, |n| vec![n.name.to_string()])
}

/// `rows` as one JSON object a line, or as a table of their `cells` under `header`.
fn print<T: Serialize>(
    json: bool,
    header: &[&str],
    rows: &[T],
    cells: impl Fn(&T) -> Vec<String>,
) -> Result<()> {
    let mut text = String::new();
    if json {
        for row in rows {
            text += &serde_json::to_string(row)?;
            text.push('\n');
        }
    } else {
        let lines: Vec<Vec<String>> =
            std::iter::once(header.iter().map(|h| h.to_string()).collect())
                .chain(rows.iter().map(cells))
                .collect();
        let mut widths = vec![0; header.len()];
        for line in &lines {
            for (width, cell) in widths.iter_mut().zip(line) {
                *width = (*width).max(cell.chars().count());
            }
        }
        for line in &lines {
            let padded: Vec<String> = (line.iter().zip(&widths))
                .map(|(cell, width)| format!("{cell:width$}"))
                .collect();
            text += padded.join("  ").trim_end();
            text.push('\n');
        }
    }
    std::io::stdout()
        .write_all(text.as_bytes())
        .context("cannot print")
}
