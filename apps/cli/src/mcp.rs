//! `mcp`, a library handed to an AI agent as a few tools over the Model Context Protocol, after
//! accent's server.
//!
//! A tool does what the command of its kind does, through the same functions, and opens the library
//! as a command does, so it answers from an index a walk has just brought up to date, whether a
//! window has the library open or not. What the command line leaves to the user is held in here
//! (DESIGN.md, Command line): nothing is deleted, renamed or written over, no path and no link leads
//! out of the library but an edit's folder, and a photo's place is told only where it is asked for.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use violetear_core::develop::{Params, looks, range};
use violetear_core::export::{self, ExportOptions, NameFields};
use violetear_core::{Error, Kind, Library, Photo, Query, print, sidecar, thumb};

use crate::edit::{self, FormatArg};
use crate::{Change, Row};

/// How many photos a search lists unless it is told, and at most.
const LISTED: usize = 50;
const MOST_LISTED: usize = 500;

/// The longest side of a picture in pixels unless it is told, and at most.
const EDGE: u32 = 1024;
const MOST_EDGE: u32 = 2048;

/// How many folders and how many tags the overview names, those with the most photos.
const NAMED: usize = 200;

/// What the agent is told of the server before its first call.
const INSTRUCTIONS: &str = "One photo library of the violetear photo manager: folders of photos, RAWs \
    and videos, with ratings, flags, labels, tags and captions. A photo is named by its path from \
    the library root, as search_photos lists it. Start with library_overview or search_photos, and \
    look at a photo with view_photo before judging it. Try adjustments in view_photo before \
    edit_photos saves them. Originals are never changed, renamed or deleted.";

/// Serve the library at `root` until stdin closes, with `read_only` without the tools that write.
pub fn run(root: &Path, read_only: bool) -> anyhow::Result<()> {
    let root = root.canonicalize()?;
    anyhow::ensure!(root.is_dir(), "it is no folder");
    let mut tool_router = Server::tool_router();
    if read_only {
        // Only what says that it reads stays, so a new tool is left out until it says so.
        for tool in tool_router.list_all() {
            if tool.annotations.and_then(|a| a.read_only_hint) != Some(true) {
                tool_router.remove_route(&tool.name);
            }
        }
    }
    let server = Server {
        shared: Arc::new(Shared {
            root,
            turn: Mutex::default(),
        }),
        tool_router,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    runtime.block_on(async {
        let service = server.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    })
}

struct Shared {
    /// The library's root with every link resolved.
    root: PathBuf,
    /// Held by the tool at work.
    // ponytail: one tool at a time, since a render takes every core and up to a gigabyte and two
    // writes of one photo could cross, so a search waits for a long edit. A lock for the renders
    // and one for the writes once an agent works while it saves.
    turn: Mutex<()>,
}

impl Shared {
    /// The library with its index brought up to date.
    // ponytail: a walk for each call, a stat a photo, about 0.5 s at 20,000 of them. One library
    // kept open with a watcher, as the app keeps it, once a library is so large or its disk so slow
    // that agents wait for it.
    fn library(&self) -> Result<Library, String> {
        crate::open(&self.root).map_err(said)
    }

    /// The file of the photo at `rel`, or why it is refused: it has to be one a walk would list,
    /// and neither it nor a sidecar of it, which is read and written with it, may be reached
    /// through a link that leads out of the library.
    fn inside(&self, rel: &str) -> Result<PathBuf, String> {
        let path = self.root.join(rel);
        if !within(Path::new(rel)) {
            return Err(format!(
                "{rel} is refused, since the tools read only inside the library, so name a photo by \
                 its path from the library root, as search_photos lists it"
            ));
        }
        if Kind::of(&path).is_none() || !path.exists() {
            return Err(format!(
                "the library has no photo {rel}, and search_photos lists those there are"
            ));
        }
        let mut files = sidecar::lightroom_paths(&path);
        files.push(sidecar::path_for(&path));
        files.retain(|file| file.symlink_metadata().is_ok());
        files.push(path.clone());
        let held = |file: &PathBuf| (file.canonicalize()).is_ok_and(|f| f.starts_with(&self.root));
        match files.iter().all(held) {
            true => Ok(path),
            false => Err(format!(
                "{rel} is refused, since a link takes it or its sidecar out of the library, so \
                 choose another photo"
            )),
        }
    }

    /// [`inside`](Self::inside) for each of `rels`, of which there has to be one.
    fn all_inside(&self, rels: &[String]) -> Result<Vec<PathBuf>, String> {
        if rels.is_empty() {
            return Err("no photo is named, and search_photos lists the photos there are".into());
        }
        rels.iter().map(|rel| self.inside(rel)).collect()
    }

    /// The photos `query` matches but for those [`inside`](Self::inside) refuses, and how many
    /// those are.
    fn photos(&self, library: &Library, query: &Query) -> Result<(Vec<Photo>, usize), String> {
        let mut photos = crate::search(library, "", query).map_err(said)?;
        let found = photos.len();
        photos.retain(|photo| self.inside(&photo.rel).is_ok());
        let left_out = found - photos.len();
        Ok((photos, left_out))
    }

    /// The folder an edit saves into: one anywhere by its whole path, or one of the library by its
    /// path from the root, which no link may take out of it.
    fn folder(&self, name: &str) -> Result<PathBuf, String> {
        let path = self.root.join(name);
        let outside = Path::new(name).is_absolute() && !path.starts_with(&self.root);
        let plain = |c: Component| !matches!(c, Component::ParentDir | Component::CurDir);
        if outside && path.components().all(plain) {
            return Ok(path);
        }
        let there = path.ancestors().find(|p| p.symlink_metadata().is_ok());
        let real = there.and_then(|p| p.canonicalize().ok());
        let rel = path.strip_prefix(&self.root).unwrap_or(&path);
        // Only a shell reads a `~` as the home folder.
        match real.filter(|_| within(rel) && !name.starts_with('~')) {
            Some(real) if real.starts_with(&self.root) => Ok(path),
            _ => Err(format!(
                "cannot save into {name}, so name a folder by its whole path, or one of the library \
                 by its path from the root, without .., ~ or a link that leads out"
            )),
        }
    }
}

/// Whether `rel` names something below the root that a walk would list, so no absolute path, no
/// `..` and nothing hidden.
fn within(rel: &Path) -> bool {
    let shown = |name: &str| !name.starts_with('.');
    let mut parts = rel.components().peekable();
    parts.peek().is_some()
        && parts.all(|c| matches!(c, Component::Normal(name) if name.to_str().is_some_and(shown)))
}

#[derive(Clone)]
struct Server {
    shared: Arc<Shared>,
    tool_router: ToolRouter<Self>,
}

impl Server {
    /// What `body` answers once no other tool is at work, off the thread that reads the requests.
    async fn answer(
        &self,
        body: impl FnOnce(&Shared) -> Result<CallToolResult, String> + Send + 'static,
    ) -> Result<CallToolResult, String> {
        let shared = self.shared.clone();
        let work = move || {
            let _turn = shared.turn.lock().unwrap_or_else(PoisonError::into_inner);
            body(&shared)
        };
        // A panic in a decoder is that call's answer, and the server goes on.
        (tokio::task::spawn_blocking(work).await)
            .unwrap_or_else(|_| Err("the tool failed on this photo, so leave it out".to_string()))
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    /// Words and qualifiers with blanks between them, which all have to hold. An empty one finds
    /// every photo.
    ///
    /// A word has to be in the photo's file name, title, caption, tags or camera, and never means
    /// a folder. The qualifiers are `rating:4`, `rating:>=3` or `rating:1..3` (`rating:0` is
    /// unrated), `flag:pick`, `flag:reject` or `flag:none`, `label:red` (yellow, green, blue,
    /// purple), `tag:places/beach` (or a tag nested under it), `taken:2026`, `taken:2026-05`,
    /// `taken:2026-05-01..2026-05-14`, `taken:last-30-days` or `taken:none`, `camera:canon`,
    /// `folder:2025/Alps` (the folder and those below it, from the library root), `path:alps` (a
    /// piece of the path), `kind:image`, `kind:raw` or `kind:video`, and `shows:"dog on a beach"`
    /// for what the photo shows, the closest first, if the user has switched content search on.
    /// Quote a value or a phrase with a blank in it, as in `folder:"2025/Summer in Rome"`. A `-`
    /// before a qualifier or a quoted phrase leaves out what it matches, as in `-flag:reject`.
    query: String,
    /// The most photos to list, 50 by default and up to 500.
    limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MetadataArgs {
    /// The photos, by their paths from the library root.
    photos: Vec<String>,
    /// Also name the coordinates the photos were taken at. They can give away where people live,
    /// so ask for them only where the task needs the place.
    #[serde(default)]
    full: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    /// The photo, by its path from the library root.
    photo: String,
    /// The longest side in pixels, 1024 by default and up to 2048. A smaller photo or crop comes in
    /// its own size and is never enlarged.
    size: Option<u32>,
    /// Show the photo as edit_photos would save it with these. A crop is rendered from the whole
    /// photo, so a small `geometry.crop` looks closer, as at a face or at the sharpness.
    adjustments: Option<Adjustments>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChangeArgs {
    /// The photos, by their paths from the library root.
    photos: Vec<String>,
    /// What to change in each of them. A field left out stays as it is.
    change: Change,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    /// The photos, by their paths from the library root.
    photos: Vec<String>,
    /// The folder to save into, made where it is missing, by its whole path (`/home/…`) or, for one
    /// inside the library, by its path from the library root. A copy is named after its photo with
    /// the extension of the format, `.jpg`, `.png` or `.tif`.
    folder: String,
    adjustments: Adjustments,
    /// JPEG by default.
    #[serde(default)]
    format: FormatArg,
    /// The JPEG quality from 1 to 100, 90 by default.
    #[schemars(range(min = 1, max = 100))]
    quality: Option<u8>,
}

/// Adjustments from the photo as it is, a preset first, then a look, then each of `set`.
#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Adjustments {
    /// One of the user's presets.
    preset: Option<String>,
    /// A built-in look.
    look: Option<String>,
    /// Single adjustments by their keys, as in `{"exposure": 0.5, "tone.shadows": 0.3}`.
    /// list_adjustments names every key with its range.
    set: Map<String, Value>,
}

impl Adjustments {
    /// `files` edited with these and saved into `out`, as the command line has it.
    fn args(self, files: Vec<PathBuf>, out: Option<PathBuf>) -> Result<edit::Args, String> {
        let mut sets = Vec::new();
        for (key, value) in self.set {
            sets_of(key, value, &mut sets)?;
        }
        let args = edit::Args {
            files,
            out,
            replace: false,
            overwrite: false,
            yes: false,
            preset: self.preset,
            params: None,
            look: self.look,
            sets,
            format: FormatArg::default(),
            quality: 90,
        };
        // Refused here, where the answer can say what to do.
        edit::params(&args, Kind::Image)
            .map_err(|e| format!("{e:#}, and list_adjustments names what there is"))?;
        Ok(args)
    }
}

/// The `--set` of each single adjustment in `value` at `key`. A table stands for the keys in it, so
/// it leaves those it does not name as they are, but a crop is set whole.
fn sets_of(key: String, value: Value, sets: &mut Vec<(String, String)>) -> Result<(), String> {
    let value = match value {
        Value::Object(table) if key != "geometry.crop" => {
            return (table.into_iter())
                .try_for_each(|(k, value)| sets_of(format!("{key}.{k}"), value, sets));
        }
        Value::Null => "none".to_string(),
        Value::String(text) => text,
        value => (toml::Value::try_from(value))
            .map_err(|e| format!("cannot set {key}: {e}"))?
            .to_string(),
    };
    sets.push((key, value));
    Ok(())
}

#[tool_router]
impl Server {
    /// What the library holds: how many photos, RAWs and videos, when they were taken, the photos
    /// in each folder and with each tag, and the user's smart albums with their searches.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn library_overview(&self) -> Result<CallToolResult, String> {
        self.answer(|s| {
            let (config, _) = edit::config("the smart albums").map_err(said)?;
            let (photos, left_out) = s.photos(&s.library()?, &Query::default())?;
            let of = |kind| photos.iter().filter(|p| p.kind == kind).count();
            let days = || photos.iter().filter_map(|p| p.exif.taken).map(|t| t.date());
            let folders = photos
                .iter()
                .map(|p| p.rel.rsplit_once('/').map_or("", |(f, _)| f));
            let (folders, more_folders) = counted(folders);
            let tags = photos
                .iter()
                .flat_map(|p| p.meta.tags.iter().map(String::as_str));
            let (tags, more_tags) = counted(tags);
            let albums = config.smart_albums.iter();
            let albums: Map<_, _> = albums.map(|a| (a.name.clone(), json!(a.query))).collect();
            Ok(text(
                filled(json!({
                    "root": s.root,
                    "files": photos.len(),
                    "images": of(Kind::Image),
                    "raws": of(Kind::Raw),
                    "videos": of(Kind::Video),
                    "first_taken": days().min(),
                    "last_taken": days().max(),
                    "without_a_date": photos.len() - days().count(),
                    "photos_in_folder": folders,
                    "folders_not_named_here": more_folders,
                    "photos_with_tag": tags,
                    "tags_not_named_here": more_tags,
                    "smart_albums": albums,
                    "left_out_behind_links_out_of_the_library": left_out,
                }))
                .to_string(),
            ))
        })
        .await
    }

    /// Find photos by words and qualifiers such as `rating:>=4 tag:beach taken:2026 -flag:reject`.
    /// It lists them by capture time, those without one first and then the oldest, one JSON object a
    /// line, whose fields leave out what is empty, unrated or none. It says how many match in all, so
    /// a list the limit cut short is told from a whole one.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn search_photos(
        &self,
        Parameters(a): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, String> {
        self.answer(move |s| {
            let query = Query::parse(&a.query);
            let (photos, left_out) = s.photos(&s.library()?, &query)?;
            let limit = a.limit.unwrap_or(LISTED).clamp(1, MOST_LISTED);
            let mut answer = match photos.len() {
                0 => "No photo matches.".to_string(),
                all if all > limit => format!(
                    "{all} photos match and the limit left out all but the first {limit}, so narrow \
                     the search, as with taken: or folder:, or raise the limit up to {MOST_LISTED}."
                ),
                all => format!("{all} photos match, all listed."),
            };
            if photos.is_empty() && !query.text.is_empty() {
                answer += &format!(
                    " These were read as words to find in names, titles, captions, tags and cameras: \
                     {}. A folder is found by folder: or path:.",
                    query.text
                );
            }
            if left_out > 0 {
                answer += &format!(" {left_out} more lie behind links out of the library.");
            }
            for photo in photos.iter().take(limit) {
                answer += &format!("\n{}", row(photo)?);
            }
            Ok(text(answer))
        })
        .await
    }

    /// Photos' metadata: rating, flag, label, tags, title, caption and copyright, and the size,
    /// camera, lens and exposure. A field that is empty, unrated or none is left out.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn read_metadata(
        &self,
        Parameters(a): Parameters<MetadataArgs>,
    ) -> Result<CallToolResult, String> {
        self.answer(move |s| {
            s.all_inside(&a.photos)?;
            let photos = crate::found(&s.library()?, &a.photos).map_err(said)?;
            let rows = photos.iter().map(|photo| {
                let exif = &photo.exif;
                let mut all = row(photo)?;
                let mut more = filled(json!({
                    "width": exif.width,
                    "height": exif.height,
                    "bytes": photo.size,
                    "lens": exif.lens,
                    "focal_mm": plain(exif.focal_mm)?,
                    "aperture": plain(exif.aperture)?,
                    "exposure_s": plain(exif.exposure_s)?,
                    "iso": exif.iso,
                }));
                if let (true, Some((lat, lon))) = (a.full, exif.gps) {
                    more["latitude"] = json!(lat);
                    more["longitude"] = json!(lon);
                }
                if let (Value::Object(all), Value::Object(more)) = (&mut all, more) {
                    all.extend(more);
                }
                Ok(all.to_string())
            });
            Ok(text(rows.collect::<Result<Vec<_>, String>>()?.join("\n")))
        })
        .await
    }

    /// Look at a photo, as a JPEG of about 1024 pixels, or with `adjustments` as an edit would come
    /// out, to judge it before edit_photos saves it. Without `adjustments` a RAW shows the picture
    /// the camera made of it, and with them, even an empty `{}`, violetear's own development, which
    /// an edit starts from. A video has no picture.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn view_photo(
        &self,
        Parameters(a): Parameters<ViewArgs>,
    ) -> Result<CallToolResult, String> {
        self.answer(move |s| {
            let path = s.inside(&a.photo)?;
            let edge = a.size.unwrap_or(EDGE).clamp(16, MOST_EDGE);
            let failed =
                |e: Error| format!("cannot show {}: {e}, so choose another photo", a.photo);
            let (width, height, rgba) = match a.adjustments {
                None => {
                    let rgba = thumb::pixels(&path, edge).map_err(failed)?.rgba;
                    (rgba.width(), rgba.height(), rgba.into_raw())
                }
                Some(adjustments) => {
                    let args = adjustments.args(Vec::new(), None)?;
                    let kind = Kind::of(&path).unwrap_or(Kind::Image);
                    let params = edit::params(&args, kind).map_err(said)?;
                    export::fits_memory(&path).map_err(failed)?;
                    let shown =
                        print::render(&path, &params, (edge, edge), false).map_err(failed)?;
                    (shown.width, shown.height, shown.rgba)
                }
            };
            let jpeg = jpeg(width, height, rgba).map_err(said)?;
            Ok(CallToolResult::success(vec![
                ContentBlock::image(BASE64_STANDARD.encode(jpeg), "image/jpeg"),
                ContentBlock::text(format!("{}, shown at {width}×{height}", a.photo)),
            ]))
        })
        .await
    }

    /// The adjustments view_photo and edit_photos take: every key with its default and range, and the
    /// built-in looks and the user's presets with what each sets.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_adjustments(&self) -> Result<CallToolResult, String> {
        self.answer(|_| {
            let presets = edit::presets().map_err(said)?;
            let mut keys = Vec::new();
            let defaults = plain(Params::default())?;
            keys_of("", &defaults, &mut keys);
            // What `params` set, less the ranges, which the keys below name.
            let sets = |params: &Params| -> Result<String, String> {
                let mut lines = Vec::new();
                keys_of("", &plain(params)?, &mut lines);
                lines.retain(|line| !keys.contains(line));
                let lines = lines.iter().map(|l| l.split(", from").next().unwrap_or(l));
                Ok(lines.collect::<Vec<_>>().join(", "))
            };
            let mut answer = String::new();
            for look in looks() {
                let mut params = Params::default();
                look.lay(&mut params);
                answer += &format!("look {:?} sets {}\n", look.name, sets(&params)?);
            }
            for (name, params) in &presets {
                answer += &format!("preset {name:?} sets {}\n", sets(&params.portable())?);
            }
            Ok(text(format!("{answer}{ABOUT}\n{}", keys.join("\n"))))
        })
        .await
    }

    /// Change the rating, flag, label, tags, title, caption or copyright of photos, for all of them
    /// alike. It writes their XMP sidecars and never the photos, and a window that shows the library
    /// follows. The answer is what they then hold.
    #[tool(annotations(
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn change_metadata(
        &self,
        Parameters(a): Parameters<ChangeArgs>,
    ) -> Result<CallToolResult, String> {
        self.answer(move |s| {
            if a.change == Change::default() {
                return Err("nothing to change, so name a field such as rating".to_string());
            }
            if a.change.rating.is_some_and(|stars| stars > 5) {
                return Err("a rating runs from 0 to 5, 0 taking the stars away".to_string());
            }
            if a.change.tag.iter().any(|tag| tag.trim().is_empty()) {
                return Err("a tag needs a name, nested with / as in places/beach".to_string());
            }
            // Every photo is looked up before the first is written.
            s.all_inside(&a.photos)?;
            let library = s.library()?;
            let photos = crate::found(&library, &a.photos).map_err(said)?;
            for (done, photo) in photos.iter().enumerate() {
                (a.change.write(&library, photo)).map_err(|e| {
                    format!(
                        "{}, and only the {done} photos named before it are changed",
                        said(e)
                    )
                })?;
            }
            let photos = crate::found(&library, &a.photos).map_err(said)?;
            let rows: Result<Vec<_>, _> = photos.iter().map(|p| Ok(row(p)?.to_string())).collect();
            rows.map(|rows| text(rows.join("\n")))
        })
        .await
    }

    /// Save edited copies of photos into a folder, the originals staying as they are. A copy carries
    /// all of its photo's metadata along, from rating, flag, label, tags and captions to the EXIF
    /// with the place. It never replaces a file, so each try needs a folder of its
    /// own, and view_photo is the place to settle the adjustments first. The other tools read the
    /// copies only where the folder lies in the library.
    #[tool(annotations(destructive_hint = false, open_world_hint = false))]
    async fn edit_photos(
        &self,
        Parameters(a): Parameters<EditArgs>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, String> {
        self.answer(move |s| {
            let files = s.all_inside(&a.photos)?;
            let folder = s.folder(&a.folder)?;
            let quality = a.quality.unwrap_or(90);
            if !(1..=100).contains(&quality) {
                return Err("a JPEG's quality runs from 1 to 100".to_string());
            }
            let args = edit::Args {
                format: a.format,
                quality,
                ..a.adjustments.args(files, Some(folder.clone()))?
            };
            // Before the first is saved, where `export` would refuse each on its own.
            let opts = ExportOptions {
                format: args.format(),
                ..ExportOptions::default()
            };
            let dests = export::destinations(&args.files, &NameFields::default(), &folder, &opts);
            let there = dests.into_iter().find_map(|dest| match dest {
                Ok(dest) => export::taken(&dest).then(|| dest.display().to_string()),
                Err(Error::Itself(dest)) => Some(dest),
                Err(_) => None,
            });
            if let Some(there) = there {
                return Err(format!(
                    "{there} or its sidecar exists and nothing is ever replaced, so save into another \
                     folder"
                ));
            }
            let results = edit::save(&args, || context.ct.is_cancelled())
                .map_err(|e| format!("{}, so save them into folders of their own", said(e)))?;
            let failed = results.iter().any(Result::is_err);
            let lines = a
                .photos
                .iter()
                .zip(results)
                .map(|(photo, result)| match result {
                    // One in the library by its path from the root, as the other tools take it.
                    Ok(saved) => {
                        let saved = saved.strip_prefix(&s.root).unwrap_or(&saved);
                        json!({ "photo": photo, "saved": saved }).to_string()
                    }
                    Err(e) => format!(
                        "cannot save {photo}: {e}, so try it in view_photo before you save it again"
                    ),
                });
            let mut answer = text(lines.collect::<Vec<_>>().join("\n"));
            answer.is_error = Some(failed);
            Ok(answer)
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("violetear", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

/// What the keys of the adjustments mean, where their names do not say it.
const ABOUT: &str = "\
Keys, each with its default and its range. A RAW starts with some tone.contrast of its own. exposure is \
in EV. white_balance.temperature is warmer above 0 and white_balance.tint more magenta. color.mixer.0 to \
color.mixer.7 are the reds, oranges, yellows, greens, aquas, blues, purples and magentas. A curve is a \
list of points [x, y] from 0 to 1. lens.enabled corrects by the lens's profile, where there is one. \
geometry.rotate counts quarter turns clockwise, 1 being 90°, and geometry.straighten is in degrees clockwise and \
cuts off its blank corners by itself. geometry.crop comes after both and is the part kept, in shares of the \
turned photo with those corners still on, as {\"x\": 0.1, \"y\": 0, \"width\": 0.8, \"height\": 1}, shrunk where \
it would reach one, and null for all of it. An item of retouch.spots is {\"kind\": \"heal\", \"dst\": \
{\"centre\": [0.5, 0.5], \"radius\": 0.02}, \"src\": [0.6, 0.5]}, kind being heal or clone, a centre in \
shares of the photo's width and height, a radius in shares of its short edge.";

/// A line for each key below `key` with its value in `default` and the range of a number.
fn keys_of(key: &str, default: &Value, lines: &mut Vec<String>) {
    let below = |k: &str| match key {
        "" => k.to_string(),
        key => format!("{key}.{k}"),
    };
    match default {
        Value::Object(table) => {
            (table.iter()).for_each(|(k, value)| keys_of(&below(k), value, lines));
        }
        Value::Array(items) if items.first().is_some_and(Value::is_object) => {
            (items.iter().enumerate())
                .for_each(|(i, value)| keys_of(&below(&i.to_string()), value, lines));
        }
        Value::Number(number) => {
            let (min, max) = match key {
                // Four turns are none, though `--set` takes any number of them.
                "geometry.rotate" => (0.0, 3.0),
                key => range(key),
            };
            let number = number.as_f64().unwrap_or_default();
            lines.push(format!("{key}: {number}, from {min} to {max}"));
        }
        value => lines.push(format!("{key}: {value}")),
    }
}

/// One photo as `query --json` prints it, its path named as the tools take it, less the fields that
/// say nothing.
fn row(photo: &Photo) -> Result<Value, String> {
    let mut row = serde_json::to_value(Row::of(photo)).map_err(said)?;
    row["photo"] = row["rel"].take();
    for key in ["flag", "label"] {
        if row[key] == "none" {
            row[key] = Value::Null;
        }
    }
    Ok(filled(row))
}

/// `value` as JSON by way of its text, which gives an f32 the digits it has and no more, where
/// `to_value` spells out an f64's.
fn plain(value: impl serde::Serialize) -> Result<Value, String> {
    let text = serde_json::to_string(&value).map_err(said)?;
    serde_json::from_str(&text).map_err(said)
}

/// The object `value` without its empty fields.
fn filled(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, v| {
            *v != Value::Null && *v != 0 && *v != "" && *v != json!([]) && *v != json!({})
        });
    }
    value
}

/// How often each of `names` comes, the [`NAMED`] most frequent, and how many names are left out.
fn counted<'a>(names: impl Iterator<Item = &'a str>) -> (BTreeMap<&'a str, usize>, usize) {
    let mut counts = BTreeMap::new();
    for name in names {
        *counts.entry(name).or_insert(0) += 1;
    }
    let mut most: Vec<_> = counts.into_iter().collect();
    most.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
    let left_out = most.len().saturating_sub(NAMED);
    most.truncate(NAMED);
    (most.into_iter().collect(), left_out)
}

/// Straight sRGB RGBA8 as a JPEG that holds nothing but the picture, what shows through lying over
/// white as in a saved JPEG.
fn jpeg(width: u32, height: u32, mut rgba: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    for p in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(p[3]);
        for c in &mut p[..3] {
            *c = ((u32::from(*c) * alpha + 255 * (255 - alpha)) / 255) as u8;
        }
    }
    let (width, height) = (u16::try_from(width)?, u16::try_from(height)?);
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 85)
        .encode(&rgba, width, height, jpeg_encoder::ColorType::Rgba)
        .context("cannot encode the picture")?;
    Ok(out)
}

fn text(text: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text.into())])
}

/// `e` and what it came of, in one line.
fn said(e: impl Into<anyhow::Error>) -> String {
    format!("{:#}", e.into()).replace('\n', " ")
}
