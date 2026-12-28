//! `violetear-cli`, violetear without its window, for scripts and agents in a terminal.
//!
//! `query` and `meta` read a library's index once a walk has brought it up to date, `meta set`
//! writes sidecars through `Library::set_meta` as the app does, and `edit` renders photos with a
//! set of adjustments and saves them through `export`, since the app holds its edits in memory.
//! Each command prints a table, or one JSON object a line with `--json`. An error exits with 1
//! and a line on stderr, and a usage error with 2, as clap does. `serve` is the server a window
//! on another machine uploads over ssh, answering JSON-RPC on stdin and stdout, and `hold` and
//! `attach` keep the app's terminal shells alive across its windows. `mcp` hands the same library to
//! an AI agent as tools.

mod edit;
mod hold;
#[cfg(feature = "mcp")]
mod mcp;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
#[cfg(feature = "mcp")]
use rmcp::schemars;
use serde::Serialize;
use violetear_core::develop::{Params, looks};
use violetear_core::{Flag, Label, Library, Meta, Photo, Query};

#[derive(Parser)]
#[command(
    name = "violetear-cli",
    version,
    about = "Search, cull and edit a violetear library without the window"
)]
struct Cli {
    /// Print one JSON object a line in place of a table, which leaves out the columns no row
    /// fills and is cut at a terminal's edge.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List the photos a search matches, by capture time, or for a `shows:` the closest first.
    Query {
        /// The library's root folder, then words and qualifiers as the app's search reads them,
        /// such as `rating:>=4 tag:beach taken:2026 -flag:reject`, quoted for the shell. The
        /// library may be left out where `$VIOLETEAR_LIBRARY` names one, as in a violetear
        /// terminal.
        #[arg(value_name = "[LIBRARY] QUERY")]
        args: Vec<OsString>,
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
    /// Serve a library to an AI agent as tools over the Model Context Protocol, on stdin and
    /// stdout. It ends when stdin closes, and logs to stderr only.
    #[cfg(feature = "mcp")]
    Mcp {
        /// The library's root folder, which may be left out where `$VIOLETEAR_LIBRARY` names one,
        /// as in a violetear terminal.
        library: Option<PathBuf>,
        /// Leave out every tool that writes.
        #[arg(long)]
        read_only: bool,
    },
    /// Hold the app's terminal shells, one holder a user and machine. It leaves after the last
    /// shell, or after ten idle seconds where none was started.
    Hold,
    /// Attach this terminal to a held shell, starting the holder and the shell where needed.
    /// Closing the terminal detaches. Exits with the shell's status, 253 where another terminal
    /// takes it over, or 254 on a failure.
    Attach {
        /// The folder a new shell starts in, the current one by default.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Whom a new shell is for, as `held` lists it: the app passes the library's root.
        #[arg(long, default_value = "")]
        owner: String,
        /// Leave a shell that a terminal shows where it is, exiting with 253.
        #[arg(long)]
        unshown: bool,
        id: String,
    },
    /// End a held shell, and an attach still on its way to start it.
    Kill { id: String },
    /// List the held shells as JSON lines.
    Held,
}

/// Photos of a library, by their paths from its root.
#[derive(clap::Args)]
struct Photos {
    /// The library's root folder, then photos by their paths from it. The library may be left out
    /// where `$VIOLETEAR_LIBRARY` names one, as in a violetear terminal.
    #[arg(required = true, value_name = "[LIBRARY] PATH")]
    args: Vec<OsString>,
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
#[cfg_attr(
    feature = "mcp",
    derive(Default, PartialEq, serde::Deserialize, schemars::JsonSchema),
    serde(default, deny_unknown_fields)
)]
struct Change {
    /// 1 to 5 stars, or 0 for none. Stars lift a reject.
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5))]
    #[cfg_attr(feature = "mcp", schemars(range(max = 5)))]
    rating: Option<u8>,
    /// A reject takes the stars.
    #[arg(long, value_enum)]
    flag: Option<FlagArg>,
    #[arg(long, value_enum)]
    label: Option<LabelArg>,
    /// Add a tag, nested with `/` as in `places/beach`.
    #[arg(long)]
    #[cfg_attr(feature = "mcp", serde(rename = "add_tags"))]
    tag: Vec<String>,
    /// Take a tag away.
    #[arg(long)]
    #[cfg_attr(feature = "mcp", serde(rename = "remove_tags"))]
    untag: Vec<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    caption: Option<String>,
    /// An empty one leaves the photo's own.
    #[arg(long)]
    copyright: Option<String>,
}

impl Change {
    fn apply(&self, meta: &mut Meta) {
        if let Some(stars) = self.rating {
            meta.set_rating(stars);
        }
        if let Some(flag) = self.flag {
            meta.set_flag(match flag {
                FlagArg::None => Flag::None,
                FlagArg::Pick => Flag::Pick,
                FlagArg::Reject => Flag::Reject,
            });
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
        if let Some(copyright) = &self.copyright {
            meta.copyright.clone_from(copyright);
        }
    }

    /// Write the change into the sidecars of `photo` and its row.
    fn write(&self, library: &Library, photo: &Photo) -> Result<()> {
        let mut meta = photo.meta.clone();
        self.apply(&mut meta);
        (library.edit_meta(&photo.rel, &photo.meta, &meta))
            .with_context(|| format!("cannot write the metadata of {}", photo.rel))?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
#[cfg_attr(
    feature = "mcp",
    derive(serde::Deserialize, schemars::JsonSchema),
    serde(rename_all = "lowercase")
)]
enum FlagArg {
    None,
    Pick,
    Reject,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
#[cfg_attr(
    feature = "mcp",
    derive(serde::Deserialize, schemars::JsonSchema),
    serde(rename_all = "lowercase")
)]
enum LabelArg {
    None,
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
}

fn main() -> ExitCode {
    // Without rawler's, which logs an error with its backtrace for each file the core then reads
    // another way, and answers those that count.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,rawler=off")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    run(cli.cmd, cli.json).unwrap_or_else(|e| {
        eprintln!("violetear-cli: {e:#}");
        ExitCode::FAILURE
    })
}

fn run(cmd: Cmd, json: bool) -> Result<ExitCode> {
    match cmd {
        Cmd::Query { args, folder } => {
            let (library, query) = library_and(args);
            let library = open(&library)?;
            let folder = folder.as_deref().unwrap_or("").trim_matches('/');
            let query = Query::parse(&query.join(" "));
            print_photos(&search(&library, folder, &query)?, json)?;
        }
        Cmd::Meta {
            set: None,
            photos: Some(photos),
        } => {
            let (library, rels) = photos.split();
            let library = open(&library)?;
            print_photos(&found(&library, &rels)?, json)?;
        }
        Cmd::Meta {
            set: Some(MetaCmd::Set { photos, change }),
            ..
        } => {
            let (library, rels) = photos.split();
            let library = open(&library)?;
            for photo in found(&library, &rels)? {
                change.write(&library, &photo)?;
            }
            print_photos(&found(&library, &rels)?, json)?;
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
        Cmd::Looks => print_names(json, looks().iter().map(|look| look.name))?,
        Cmd::Presets => print_names(json, edit::presets()?.keys().map(String::as_str))?,
        Cmd::Serve { library } => {
            violetear_api::rpc::serve(&library, std::io::stdin(), std::io::stdout())
                .with_context(|| format!("cannot serve the library {}", library.display()))?
        }
        #[cfg(feature = "mcp")]
        Cmd::Mcp { library, read_only } => {
            let library = (library.or_else(|| env_library().map(PathBuf::from)))
                .unwrap_or_else(|| usage("no library given, and $VIOLETEAR_LIBRARY names none"));
            mcp::run(&library, read_only)
                .with_context(|| format!("cannot serve the library {}", library.display()))?
        }
        Cmd::Hold => hold::daemon::run().context("cannot hold the shells")?,
        Cmd::Attach {
            cwd,
            owner,
            unshown,
            id,
        } => {
            let code = hold::client::attach(&id, cwd, &owner, unshown);
            return Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)));
        }
        Cmd::Kill { id } => hold::client::kill(&id).context("cannot end the shell")?,
        Cmd::Held => hold::client::held().context("cannot list the held shells")?,
    }
    Ok(ExitCode::SUCCESS)
}

impl Photos {
    /// The library and the photos' paths, of which there has to be one.
    fn split(self) -> (PathBuf, Vec<String>) {
        let (library, rels) = library_and(self.args);
        if rels.is_empty() {
            usage("no photo given, only the library");
        }
        (library, rels)
    }
}

/// The library `args` start with and the words after it. Where `$VIOLETEAR_LIBRARY` names one, as
/// in a violetear terminal, the library may be left out: the first argument then names the library
/// only where it is that library or a folder outside it, so neither a search word nor a folder of
/// the library reads as one.
fn library_and(mut args: Vec<OsString>) -> (PathBuf, Vec<String>) {
    let env = env_library();
    let named = match (&env, args.first()) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(env), Some(first)) => names_library(Path::new(first), Path::new(env)),
    };
    let library = match (named, env) {
        (true, _) => PathBuf::from(args.remove(0)),
        (false, Some(env)) => PathBuf::from(env),
        (false, None) => usage("no library given, and $VIOLETEAR_LIBRARY names none"),
    };
    let words = args.iter().map(|a| a.to_string_lossy().into_owned());
    (library, words.collect())
}

/// The library `$VIOLETEAR_LIBRARY` names, as a violetear terminal sets it.
fn env_library() -> Option<OsString> {
    std::env::var_os("VIOLETEAR_LIBRARY").filter(|env| !env.is_empty())
}

/// Whether `arg` names a library beside `$VIOLETEAR_LIBRARY`'s `env`: that library itself, or a
/// folder outside it.
fn names_library(arg: &Path, env: &Path) -> bool {
    match (arg.canonicalize(), env.canonicalize()) {
        (Ok(arg), Ok(env)) => arg.is_dir() && (arg == env || !arg.starts_with(&env)),
        _ => false,
    }
}

/// Exit with 2 and clap's usage, as a missing argument does.
fn usage(why: &str) -> ! {
    Cli::command()
        .error(clap::error::ErrorKind::MissingRequiredArgument, why)
        .exit()
}

/// The library at `root` once a walk has brought the index up to date, which costs a stat a
/// photo where the index was current already.
fn open(root: &Path) -> Result<Library> {
    Library::open_once(root).with_context(|| format!("cannot open the library {}", root.display()))
}

/// The photos of `library` in `folder` and below it that `query` matches.
fn search(library: &Library, folder: &str, query: &Query) -> Result<Vec<Photo>> {
    #[cfg(feature = "content")]
    search_by_content(library, query)?;
    match library.photos_under(folder, query) {
        Err(violetear_core::Error::ContentOff) => {
            bail!("cannot search by content until it is switched on in violetear's Preferences")
        }
        photos => photos.context("cannot search the library"),
    }
}

/// Let `library` answer a `shows:` in `query` from the vectors the app has made, where content
/// search is on and its model is there.
#[cfg(feature = "content")]
fn search_by_content(library: &Library, query: &Query) -> Result<()> {
    use violetear_core::{content, query::Term};
    let shows = (query.filters.iter()).any(|filter| matches!(filter.term, Term::Shows(_)));
    if shows && edit::config("content_search")?.0.content_search && content::there() {
        library.set_content(Some(content::Model::open(&content::dir())?.into()))?;
    }
    Ok(())
}

/// The photos at `rels` as the index holds them.
fn found(library: &Library, rels: &[String]) -> Result<Vec<Photo>> {
    (rels.iter())
        .map(|rel| {
            (library.photo_at(rel)?).ok_or_else(|| violetear_core::Error::NotFound(rel.clone()))
        })
        .collect::<violetear_core::Result<_>>()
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
    /// The sidecar's, else the photo's own.
    copyright: &'a str,
}

impl Row<'_> {
    fn of(p: &Photo) -> Row<'_> {
        Row {
            rel: &p.rel,
            taken: (p.exif.taken).map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string()),
            camera: p.exif.camera(),
            rating: p.meta.rating.unwrap_or(0),
            flag: p.meta.flag.name(),
            label: p.meta.label.map_or("none", Label::name),
            tags: &p.meta.tags,
            title: &p.meta.title,
            caption: &p.meta.caption,
            copyright: p.copyright(),
        }
    }
}

fn print_photos(photos: &[Photo], json: bool) -> Result<()> {
    let rows: Vec<Row> = photos.iter().map(Row::of).collect();
    let header = [
        "PATH",
        "TAKEN",
        "CAMERA",
        "RATING",
        "FLAG",
        "LABEL",
        "TAGS",
        "TITLE",
        "CAPTION",
        "COPYRIGHT",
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
            r.copyright.replace('\n', " "),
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
        // A column no row fills is left out, unless there is no row.
        let kept: Vec<usize> = (0..header.len())
            .filter(|&i| rows.is_empty() || lines[1..].iter().any(|line| !line[i].is_empty()))
            .collect();
        // On a terminal a line is cut at its edge, as `ps` cuts it, so none wraps.
        let edge = terminal_width();
        for line in &lines {
            let padded: Vec<String> = (kept.iter())
                .map(|&i| format!("{:1$}", line[i], widths[i]))
                .collect();
            let line = padded.join("  ");
            let line = line.trim_end();
            match edge {
                Some(edge) if line.chars().count() > edge => {
                    text.extend(line.chars().take(edge - 1));
                    text.push('…');
                }
                _ => text += line,
            }
            text.push('\n');
        }
    }
    std::io::stdout()
        .write_all(text.as_bytes())
        .context("cannot print")
}

/// The width of the terminal on stdout, `None` where stdout is piped or redirected.
fn terminal_width() -> Option<usize> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ fills one `winsize`, the constant going in as libc declares it.
    let known = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) } == 0;
    (known && size.ws_col > 0).then_some(usize::from(size.ws_col))
}
