//! The library a window is open on: a folder here (`violetear_core::Library`), a library on a host
//! over ssh (`violetear_api::RemoteLibrary`) or one on Nextcloud or another WebDAV server
//! (`violetear_dav::DavLibrary`), behind one type every view asks alike.
//!
//! It is an enum and not a trait, since the three are known and fixed, their roots are of
//! different types, and what only a folder here offers, as tethering, is reached through
//! [`Source::local`], so a view asks for it once and never meets a refusal late. [`Source::file`] and [`Source::thumbnail`] answer a local path, the file itself
//! here and a copy in the cache for a library elsewhere, which the core decodes as it decodes any
//! file. They wait on the network, so only a worker calls them.
//!
//! Every listing of a folder leaves out the folders hidden from the grid below it
//! (`Query::hiding`), as the config keeps them for the library's address, while the Folders pane's
//! own listing of a folder's photos keeps them.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{OnceLock, PoisonError, RwLock};
use std::time::Duration;
use violetear_api::remote::Geotagged;
use violetear_api::ssh::Url;
use violetear_api::{Error, RemoteLibrary, Result, to_core};
use violetear_core::config::LibraryConfig;
use violetear_core::import::{self, Scan};
use violetear_core::index::Timeline;
use violetear_core::quality::{Suspect, Thresholds};
use violetear_core::rename::{self, Plan, Report};
use violetear_core::similar::Alike;
use violetear_core::stack::{self, Stack};
use violetear_core::{Coming, Gps, Library, Meta, Photo, Query, paths, thumb};
use violetear_dav::DavLibrary;

/// The folders hidden from the grid of each library, by its address, as the one config of the
/// process has them, kept here for the listings, which run on workers that cannot borrow it.
static HIDDEN: RwLock<BTreeMap<String, Vec<String>>> = RwLock::new(BTreeMap::new());

/// Take in the folders hidden from the grid of each of `libraries`, as the config has them.
pub fn set_hidden(libraries: &BTreeMap<String, LibraryConfig>) {
    let hidden = (libraries.iter())
        .map(|(address, library)| (address.clone(), library.hidden.clone()))
        .collect();
    *HIDDEN.write().unwrap_or_else(PoisonError::into_inner) = hidden;
}

pub enum Source {
    Local(Library),
    Ssh {
        library: Detached<RemoteLibrary>,
        url: Url,
    },
    Dav(Detached<DavLibrary>),
}

/// Each method's call on whichever library it is, a local library's error taken into the remote
/// ones' type.
macro_rules! each {
    ($source:expr, $library:ident => $call:expr) => {
        match $source {
            Source::Local($library) => Ok($call?),
            Source::Ssh {
                library: $library, ..
            } => $call,
            Source::Dav($library) => $call,
        }
    };
}

/// The link a run of many photos goes over. Once it broke off, or the server refused the login, the
/// rest of the run fails at once, where each photo would wait for a try of its own.
#[derive(Default)]
pub struct Link(OnceLock<violetear_core::Error>);

impl Link {
    pub fn run<T>(&self, work: impl FnOnce() -> Result<T>) -> violetear_core::Result<T> {
        if let Some(broken) = self.0.get() {
            return Err(broken.clone());
        }
        work().map_err(|e| {
            let broke = matches!(e, Error::Lost(_) | Error::Login(_));
            let e = to_core(e);
            if broke {
                let _ = self.0.set(e.clone());
            }
            e
        })
    }
}

impl Source {
    /// The library, where it is a folder on this machine.
    pub fn local(&self) -> Option<&Library> {
        match self {
            Source::Local(library) => Some(library),
            _ => None,
        }
    }

    /// The address it is known by among the recent libraries: a folder's canonical path, an
    /// `ssh://` address or a WebDAV folder's address without its trailing slash.
    pub fn address(&self) -> String {
        match self {
            Source::Local(library) => library.root().display().to_string(),
            Source::Ssh { url, .. } => url.to_string(),
            Source::Dav(library) => library.root().trim_end_matches('/').to_string(),
        }
    }

    /// Its name, the last part of its path, or the host or the login for a whole one.
    pub fn name(&self) -> String {
        name_of(&self.address())
    }

    /// What a library elsewhere does not offer yet of the action `action`, as its tooltip says
    /// it, and `None` for what this one offers.
    pub fn unoffered(&self, action: &str) -> Option<&'static str> {
        let dav = matches!(self, Source::Dav(_));
        match action {
            _ if self.local().is_some() => None,
            "win.camera" | "win.search-content" | "win.overwrite" => {
                Some("Only for a library on this machine")
            }
            "win.find-duplicates" | "win.find-similar" | "win.find-suspects" if dav => {
                Some("Would download every photo")
            }
            _ => None,
        }
    }

    pub fn folders(&self) -> Result<Vec<String>> {
        each!(self, l => l.folders())
    }

    /// Every tag the library's photos have, the one on most of them first.
    pub fn tags(&self) -> Result<Vec<String>> {
        each!(self, l => l.tags())
    }

    /// The photos directly in `folder` that `q` matches, as the Folders pane lists them.
    pub fn photos(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        each!(self, l => l.photos(folder, q))
    }

    /// The photo at `rel` as the index has it.
    pub fn photo(&self, rel: &str) -> Result<Option<Photo>> {
        Ok(self.photos_at(&[rel.to_string()])?.pop())
    }

    /// The photos at `rels` as the index has them, but for those it lacks.
    pub fn photos_at(&self, rels: &[String]) -> Result<Vec<Photo>> {
        each!(self, l => l.photos_at(rels))
    }

    /// Whether the photo at `rel` is gone, by its file here, which may be back before the index
    /// has it again, and by the index elsewhere. One that cannot be looked for is there still.
    pub fn is_gone(&self, rel: &str) -> bool {
        match self.local() {
            Some(library) => matches!(library.root().join(rel).try_exists(), Ok(false)),
            None => matches!(self.photo(rel), Ok(None)),
        }
    }

    pub fn photos_under(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        let q = &self.hiding(q, folder);
        each!(self, l => l.photos_under(folder, q))
    }

    /// The photos [`photos_under`](Self::photos_under) answers as stacks, each RAW+JPEG pair one
    /// and each burst of photos taken at most `gap` apart one, so the grid can show a cell a stack
    /// and open it. A search by content keeps its order, by the closest photo of each stack.
    pub fn stacks_under(&self, folder: &str, q: &Query, gap: Duration) -> Result<Vec<Stack>> {
        let photos = self.photos_under(folder, q)?;
        Ok(match crate::content::ranks(q) {
            true => stack::closest(photos, gap),
            false => stack::stacks(photos, gap),
        })
    }

    /// The paths of the library's photos, as Go to Photo ranks and shows them.
    pub fn rels(&self) -> Result<Vec<String>> {
        let q = &self.hiding(&Query::default(), "");
        each!(self, l => l.rels(q))
    }

    /// How many photos `q` matches on each day, or with a `gap` how many of the stacks that
    /// [`stacks_under`](Self::stacks_under) makes of them.
    pub fn timeline(&self, folder: &str, q: &Query, gap: Option<Duration>) -> Result<Timeline> {
        let q = &self.hiding(q, folder);
        each!(self, l => l.timeline(folder, q, gap))
    }

    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        let q = &self.hiding(q, folder);
        each!(self, l => l.located(folder, q))
    }

    /// The photos the walk under way has listed and has yet to read, which the grid and the
    /// Folders pane hold the places of, and none for a folder here, whose walk tells nothing before
    /// its end.
    pub fn coming(&self) -> Coming {
        match self {
            Source::Dav(library) => library.coming(),
            Source::Ssh { library, .. } => library.coming(),
            Source::Local(_) => Coming::default(),
        }
    }

    pub fn unanalysed(&self) -> Result<usize> {
        each!(self, l => l.unanalysed())
    }

    /// The quality scan's suspects, none over WebDAV, where the analysis pass does not run.
    pub fn quality_suspects(
        &self,
        folder: &str,
        q: &Query,
        t: &Thresholds,
    ) -> Result<Vec<Suspect>> {
        let q = &self.hiding(q, folder);
        match self {
            Source::Local(l) => Ok(l.quality_suspects(folder, q, t)?),
            Source::Ssh { library, .. } => library.quality_suspects(folder, q, t),
            Source::Dav(_) => Ok(Vec::new()),
        }
    }

    /// The similar photos, none over WebDAV, where the analysis pass does not run.
    pub fn similar(&self, max_distance: u32) -> Result<Vec<Vec<Alike>>> {
        let q = &self.hiding(&Query::default(), "");
        match self {
            Source::Local(l) => Ok(l.similar(max_distance, q)?),
            Source::Ssh { library, .. } => library.similar(max_distance, q),
            Source::Dav(_) => Ok(Vec::new()),
        }
    }

    /// The groups of files that hold the same bytes, newest first, read on the host for a library
    /// there and none over WebDAV, whose photos it would download whole.
    pub fn duplicates(&self) -> Result<Vec<Vec<String>>> {
        match self {
            Source::Local(l) => Ok(l.duplicates()?),
            Source::Ssh { library, .. } => library.duplicates(),
            Source::Dav(_) => Ok(Vec::new()),
        }
    }

    /// `q` leaving out the folders hidden from this library's grid below `folder`.
    fn hiding(&self, q: &Query, folder: &str) -> Query {
        let hidden = HIDDEN.read().unwrap_or_else(PoisonError::into_inner);
        let hidden = hidden.get(&self.address()).map_or(&[][..], Vec::as_slice);
        q.clone().hiding(hidden, folder)
    }

    /// Write `meta` whole, as a drill sets a photo up, where an edit writes what it changed alone
    /// ([`Source::edit_meta`]).
    #[cfg(feature = "bench")]
    pub fn set_meta(&self, rel: &str, meta: &Meta) -> Result<()> {
        each!(self, l => l.set_meta(rel, meta))
    }

    pub fn edit_meta(&self, rel: &str, before: &Meta, after: &Meta) -> Result<Meta> {
        each!(self, l => l.edit_meta(rel, before, after))
    }

    /// Write the places `planned` gives its photos, `held` being those photos in the same order as
    /// the window holds them, leaving a photo that has a place already unless `replace`, and going
    /// on past a photo it cannot write. Answers what it wrote and what failed, written through
    /// `Library::geotag` here and on a host, whose places cross in one call, and photo by photo
    /// through `edit_meta` over WebDAV, whose sidecars each take a request of their own.
    pub fn geotag(
        &self,
        planned: &[(String, Option<Gps>)],
        held: &[Photo],
        replace: bool,
    ) -> Result<Geotagged> {
        let dav = match self {
            Source::Local(library) => {
                let (written, failed) = library.geotag(planned, replace);
                let failed = failed.into_iter().map(|(rel, e)| (rel, e.into()));
                return Ok((written, failed.collect()));
            }
            Source::Ssh { library, .. } => return library.geotag(planned, replace),
            Source::Dav(library) => library,
        };
        let (mut written, mut failed) = (Vec::new(), Vec::new());
        for ((rel, gps), photo) in planned.iter().zip(held) {
            let Some(gps) = gps.filter(|_| replace || photo.exif.gps.is_none()) else {
                continue;
            };
            let placed = Meta {
                gps: Some(gps),
                ..photo.meta.clone()
            };
            match dav.edit_meta(rel, &photo.meta, &placed) {
                Ok(_) => written.push(rel.clone()),
                Err(e) => failed.push((rel.clone(), e)),
            }
        }
        Ok((written, failed))
    }

    /// Plan importing the photos of `scan` by `template`, for a library elsewhere against what the
    /// folders they go into list now.
    pub fn import_plan(&self, scan: &Scan, template: &str) -> Result<import::Plan> {
        let there = match self {
            Source::Local(library) => return Ok(scan.plan(library.root(), template)?),
            Source::Ssh { library, .. } => library.import_list(&scan.folders(template)?)?,
            Source::Dav(library) => library.import_list(&scan.folders(template)?)?,
        };
        Ok(scan.plan_elsewhere(template, there)?)
    }

    /// Copy what `plan` copies as [`import::run`] does, or send it to a library elsewhere, whose
    /// sources always stay.
    pub fn import(
        &self,
        plan: &import::Plan,
        opts: import::Options,
        progress: impl Fn(u64, u64) + Sync,
        cancel: &AtomicBool,
    ) -> Result<import::Report> {
        let link = Link::default();
        Ok(match self {
            Source::Local(_) => import::run(plan, opts, progress, cancel)?,
            Source::Ssh { library, .. } => import::run_by(
                plan,
                |item, copied| link.run(|| library.import(item, copied)),
                progress,
                cancel,
            ),
            Source::Dav(library) => {
                let ran = import::run_by(
                    plan,
                    |item, copied| link.run(|| library.import(item, copied)),
                    progress,
                    cancel,
                );
                library.walk_soon();
                ran
            }
        })
    }

    /// Plan renaming the photos at `rels` by `template` in their folders, on the host for a
    /// library there and against the server's listing over WebDAV, every conflict found before
    /// anything moves.
    pub fn rename_plan(&self, rels: &[String], template: &str) -> Result<Plan> {
        match self {
            Source::Local(library) => Ok(rename::plan(library.root(), rels, template)?),
            Source::Ssh { library, .. } => library.rename_plan(rels, template),
            Source::Dav(library) => library.rename_plan(rels, template),
        }
    }

    /// Make `plan`'s renames, on the host or the server for a library there, answering the report
    /// whose plan runs them back.
    pub fn rename(&self, plan: &Plan) -> Result<Report> {
        match self {
            Source::Local(_) => Ok(rename::run(plan)?),
            Source::Ssh { library, .. } => library.rename(plan),
            Source::Dav(library) => library.rename(plan),
        }
    }

    /// Delete the photos at `rels` with their sidecars for good, or into the trash bin of a
    /// Nextcloud that keeps one ([`Source::keeps_deleted`]), answering each file by its path from
    /// the root with how its delete went. A window moves a local library's photos to the Trash
    /// through GIO, so it calls this for a library elsewhere, which has no Trash of the desktop's.
    pub fn delete(&self, rels: &[String]) -> Result<Vec<(String, Result<()>)>> {
        match self {
            Source::Local(library) => Ok((violetear_core::trash::delete(library.root(), rels)?)
                .into_iter()
                .map(|(rel, gone)| (rel, gone.map_err(Into::into)))
                .collect()),
            Source::Ssh { library, .. } => library.delete(rels),
            Source::Dav(library) => library.delete(rels),
        }
    }

    /// Whether [`delete`](Self::delete) keeps the photos in a trash bin they can be restored
    /// from, as a Nextcloud does, where a host and a plain WebDAV server delete for good.
    pub fn keeps_deleted(&self) -> bool {
        match self {
            Source::Dav(library) => library.keeps_deleted(),
            _ => false,
        }
    }

    /// The photo at `rel` as a file here: itself in a local library, else a copy fetched into
    /// the cache.
    pub fn file(&self, rel: &str) -> Result<PathBuf> {
        match self {
            Source::Local(library) => Ok(library.root().join(rel)),
            Source::Ssh { library, .. } => Ok(library.read(rel)?.0),
            Source::Dav(library) => Ok(library.read(rel)?.0),
        }
    }

    /// A thumbnail of the photo at `rel`, the spec's smallest size that holds `edge` pixels: the
    /// freedesktop cache's for a local photo, else the host's or the server's copied here.
    pub fn thumbnail(&self, rel: &str, edge: u32) -> Result<PathBuf> {
        match self {
            Source::Local(library) => Ok(thumb::thumbnail(
                &paths::thumbnails_dir(),
                &library.root().join(rel),
                edge,
            )?),
            Source::Ssh { library, .. } => library.thumbnail(rel, edge),
            Source::Dav(library) => library.thumbnail(rel, edge),
        }
    }

    /// The file of the photo at `rel` where this machine holds it, itself or a copy already
    /// fetched, asking the network nothing. A host names the copies by what only it knows of its
    /// files, so those over ssh are not found.
    pub fn held_file(&self, rel: &str) -> Option<PathBuf> {
        match self {
            Source::Local(library) => Some(library.root().join(rel)),
            Source::Ssh { .. } => None,
            Source::Dav(library) => library.held_file(rel),
        }
    }

    /// A thumbnail of the photo at `rel` where this machine holds one, of any size, as
    /// [`held_file`](Self::held_file) finds its file, none being made.
    pub fn held_thumbnail(&self, rel: &str) -> Option<PathBuf> {
        match self {
            Source::Local(library) => {
                let path = library.root().join(rel);
                Some(thumb::held(&paths::thumbnails_dir(), &path, 256)?.0)
            }
            Source::Ssh { .. } => None,
            // Each is named by the edge a grid asked for it at.
            Source::Dav(library) => ([1, 2].iter())
                .flat_map(|scale| crate::grid::SIZES.map(|size| size * scale))
                .find_map(|edge| library.held_thumbnail(rel, edge)),
        }
    }

    /// How many thumbnails the grid asks for at once: one a core where each is made or fetched on
    /// its own, and over ssh, where a batch costs one call and one stream however large it is, as
    /// many as a view holds.
    pub fn thumbnail_batch(&self) -> usize {
        match self {
            Source::Ssh { .. } => 64,
            _ => std::thread::available_parallelism().map_or(4, |n| n.get()),
        }
    }

    /// The thumbnails of the photos at `rels`, each told to `made` as it lands, a thread per core
    /// making them for a local library, one call and one stream for a batch from a host, and as
    /// many fetches as a server takes at once over WebDAV. A photo `wanted` no longer wants as its
    /// turn comes, or as its wave from a host is fetched, is told [`Cancelled`] and not made.
    ///
    /// [`Cancelled`]: violetear_core::Error::Cancelled
    pub fn thumbnails(
        &self,
        rels: &[String],
        edge: u32,
        wanted: impl Fn(&str) -> bool + Sync,
        made: impl Fn(&str, Result<PathBuf>) + Sync,
    ) {
        let rel_of = |path: &'_ Path, root: &Path| -> Option<String> {
            Some(path.strip_prefix(root).ok()?.to_str()?.to_string())
        };
        match self {
            Source::Local(library) => {
                let root = library.root();
                let paths: Vec<PathBuf> = rels.iter().map(|rel| root.join(rel)).collect();
                let wanted = |path: &Path| rel_of(path, root).is_none_or(|rel| wanted(&rel));
                let dir = paths::thumbnails_dir();
                return thumb::thumbnails_while(&dir, &paths, edge, wanted, |path, png| {
                    if let Some(rel) = rel_of(path, root) {
                        made(&rel, png.map_err(Into::into));
                    }
                });
            }
            Source::Ssh { library, .. } => return library.thumbnails(rels, edge, wanted, made),
            Source::Dav(_) => {}
        }
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..violetear_api::transfer::SESSIONS.min(rels.len()) {
                scope.spawn(|| {
                    while let Some(rel) = rels.get(next.fetch_add(1, Ordering::Relaxed)) {
                        match wanted(rel) {
                            true => made(rel, self.thumbnail(rel, edge)),
                            false => made(rel, Err(violetear_core::Error::Cancelled.into())),
                        }
                    }
                });
            }
        });
    }
}

/// A library's name from its address, the last part of its path, or the host of a whole one.
pub fn name_of(address: &str) -> String {
    let path = match address.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => address,
    };
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(name) if !name.is_empty() => decoded(name),
        _ => host_of(address).to_string(),
    }
}

/// Where the library at `address` is: a folder from home, `host:/path` over ssh, or a Nextcloud
/// folder's path on its server.
pub fn place_of(address: &str) -> String {
    if let Ok(url) = violetear_api::ssh::parse(address) {
        return format!("{}:{}", url.authority(), url.path.display());
    }
    match address.split_once("/remote.php/dav/files/") {
        // `/remote.php/dav/files/<user>/<folder>` is `<folder>` in the user's files.
        Some((server, files)) => {
            let folder = files.split_once('/').map_or("", |(_, folder)| folder);
            format!("{}/{}", host_of(server), decoded(folder))
        }
        None if address.contains("://") => address.to_string(),
        None => crate::start::abbreviate(Path::new(address)),
    }
}

/// The icon of where the library at `address` is: a host over ssh, a WebDAV server or a folder
/// here.
pub fn icon_of(address: &str) -> &'static str {
    match (
        crate::shell::elsewhere(address),
        violetear_api::ssh::is_remote(address),
    ) {
        (_, true) => "network-server-symbolic",
        (true, false) => "folder-remote-symbolic",
        (false, _) => "folder-symbolic",
    }
}

/// The host part of an address, the address itself where it has none.
pub fn host_of(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

/// A WebDAV path's part as a user reads it, its escapes undone.
fn decoded(part: &str) -> String {
    gtk::glib::Uri::unescape_string(part, None::<&str>)
        .map_or_else(|| part.to_string(), |s| s.to_string())
}

/// A library whose drop blocks, as a remote one's reaps ssh or waits for a walk to end, dropped on
/// a thread of its own wherever its last handle goes, so the main loop never waits for it.
pub struct Detached<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Detached<T> {
    pub fn new(library: T) -> Detached<T> {
        Detached(Some(library))
    }
}

impl<T: Send + 'static> Deref for Detached<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.0.as_ref().expect("taken only as it drops")
    }
}

impl<T: Send + 'static> Drop for Detached<T> {
    fn drop(&mut self) {
        if let Some(library) = self.0.take() {
            // A thread that cannot start drops it here, as the closure goes with the error.
            let _ = std::thread::Builder::new()
                .name("violetear-drop".to_string())
                .spawn(move || drop(library));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_is_named_and_placed_by_its_address() {
        let home = gtk::glib::home_dir();
        let pictures = home.join("Pictures").display().to_string();
        assert_eq!(name_of(&pictures), "Pictures");
        assert_eq!(place_of(&pictures), "~/Pictures");
        assert_eq!(name_of("ssh://me@box:2222/srv/photos"), "photos");
        assert_eq!(
            place_of("ssh://me@box:2222/srv/photos"),
            "me@box:2222:/srv/photos"
        );
        assert_eq!(name_of("ssh://box/"), "box");
        let photos = "https://cloud.example/remote.php/dav/files/me/My%20Photos";
        assert_eq!(name_of(photos), "My Photos");
        assert_eq!(place_of(photos), "cloud.example/My Photos");
        assert_eq!(host_of("https://example.org/nextcloud"), "example.org");
    }
}
