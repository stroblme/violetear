//! A library on a host, whose reads and writes are those of `violetear_core::Library`, answered by
//! the host's `violetear-cli serve`, so a window can hold either behind one type.
//!
//! The host indexes the library, watches it and makes its thumbnails, and its sidecars and files
//! stay the truth there. A thumbnail or a photo's bytes come by `cat` over the master into the
//! local cache (`transfer`), keyed by the etag the host answered, so the second time costs one
//! round trip. An import's photos go the other way by `cat` into a hidden file the host makes in
//! each one's folder and lands once it is there whole.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::json;
use violetear_core::fs::Etag;
use violetear_core::import::{Item, Sent, There};
use violetear_core::index::Timeline;
use violetear_core::quality::{Suspect, Thresholds};
use violetear_core::rename::{Plan, Report};
use violetear_core::similar::Alike;
use violetear_core::{Coming, Event, Gps, Meta, Photo, Query};

use crate::rpc::{Bytes, Client, Hello};
use crate::ssh::{self, Url};
use crate::transfer::{self, Cache};
use crate::{Error, Result};

/// How long a wave of thumbnails waits for the next to be named before its `tar` starts, so a
/// batch the host names at once goes in one. Long in the tests, whose machine may be too busy to
/// name them close together.
const BEHIND: Duration = Duration::from_millis(if cfg!(test) { 5000 } else { 50 });

/// The paths of the photos a geotagging wrote, and of those it could not write with why.
pub type Geotagged = (Vec<String>, Vec<(String, Error)>);

pub struct RemoteLibrary {
    /// The library's canonical root on the host.
    root: PathBuf,
    client: Client,
    /// ssh running the server, none for a server on a pipe in the tests.
    child: Option<Child>,
    /// The command line that runs a command on the host, to which the command is pushed.
    shell: Vec<String>,
    cache: Cache,
}

impl RemoteLibrary {
    /// Make the host behind `url` ready, start its server on the library at `url.path` and open
    /// it, its events arriving on the receiver as a local library's do. `say` hears each step,
    /// the upload with how far it got. A link lost later comes as `Event::WorkerGone`, after which
    /// the library is opened again.
    pub fn connect(
        url: &Url,
        say: &dyn Fn(&str, Option<f64>),
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        RemoteLibrary::connect_as(url, say, false)
    }

    /// [`connect`](Self::connect) without a prompt, as an automatic reconnect tries, so a
    /// passphrase the master needs again fails it and is asked for only at a reconnect the user
    /// asks for.
    pub fn connect_quietly(
        url: &Url,
        say: &dyn Fn(&str, Option<f64>),
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        RemoteLibrary::connect_as(url, say, true)
    }

    fn connect_as(
        url: &Url,
        say: &dyn Fn(&str, Option<f64>),
        quiet: bool,
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        let ctl = ssh::control_path(url);
        let hash = ssh::prepare(url, &ctl, say, quiet)?;
        say("Opening the library", None);
        let shell = ssh::shell(url, &ctl);
        let mut argv = shell.clone();
        argv.push(ssh::serve_cmd(&ssh::server_path(&hash), &url.path));
        let lost = format!("lost the connection to {}", url.host);
        let cache = transfer::dir_for(url);
        // ponytail: a server for each library, so two windows on one host each run one. A server
        // that answers for several libraries is the upgrade where a host feels their memory.
        let opened = RemoteLibrary::spawn(ssh::command(&argv), ssh::no_ssh, shell, cache, lost);
        opened.map_err(|e| match e {
            Error::Refused(why) => {
                Error::Refused(format!("cannot open the library on {}: {why}", url.host))
            }
            e => e,
        })
    }

    /// The library at `root` served by `violetear-cli serve` run here as `server`, its bytes
    /// fetched by a local `sh` into a cache in `cache`, as the drills open a remote library with
    /// no ssh, which neither machine logs into itself without a prompt.
    #[cfg(feature = "test-server")]
    pub fn on_pipe(
        server: &Path,
        root: &Path,
        cache: PathBuf,
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        let mut command = Command::new(server);
        command.arg("serve").arg(root);
        let refused = |e| Error::Remote(format!("cannot run {}: {e}", server.display()));
        let shell = ["sh", "-c"].map(String::from).to_vec();
        let lost = "lost the connection to the server".to_string();
        RemoteLibrary::spawn(command, refused, shell, cache, lost)
    }

    /// The library whose server `command` runs, on its stdin and stdout with its stderr logged,
    /// its bytes fetched with `shell` into a cache in `cache`. A spawn that fails is `refused`,
    /// and a link lost later says `lost`.
    fn spawn(
        mut command: Command,
        refused: impl FnOnce(std::io::Error) -> Error,
        shell: Vec<String>,
        cache: PathBuf,
        lost: String,
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        let mut child = (command.stdin(Stdio::piped()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(refused)?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Error::Remote("the server has no pipes".to_string()));
        };
        log(stderr);
        let cache = Cache::open(cache, transfer::limit())?;
        RemoteLibrary::over(
            Box::new(stdin),
            Box::new(stdout),
            Some(child),
            shell,
            cache,
            lost,
        )
    }

    /// A library whose server reads `out` and writes `input`, its bytes fetched with `shell`.
    pub(crate) fn over(
        out: Box<dyn Write + Send>,
        input: Box<dyn Read + Send>,
        child: Option<Child>,
        shell: Vec<String>,
        cache: Cache,
        lost: String,
    ) -> Result<(RemoteLibrary, Receiver<Event>)> {
        let (events, heard) = channel();
        let mut library = RemoteLibrary {
            root: PathBuf::new(),
            client: Client::new(out, input, events, lost),
            child,
            shell,
            cache,
        };
        // A failure drops the library, which ends the server.
        let hello: Hello = library.client.call("hello", json!([]))?;
        library.root = hello.root;
        Ok((library, heard))
    }

    /// The library's canonical root on the host.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every folder of the library, relative to the root, the root itself being `""`.
    pub fn folders(&self) -> Result<Vec<String>> {
        self.client.call("folders", json!([]))
    }

    /// Every tag the photos have, the one on most of them first.
    pub fn tags(&self) -> Result<Vec<String>> {
        self.client.call("tags", json!([]))
    }

    /// The photos directly in `folder` that `q` matches, by capture time and then name.
    pub fn photos(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        self.client.call("photos", json!([folder, q]))
    }

    /// The photos in `folder` and every folder below it that `q` matches, `""` searching the
    /// whole library.
    pub fn photos_under(&self, folder: &str, q: &Query) -> Result<Vec<Photo>> {
        self.client.call("photos_under", json!([folder, q]))
    }

    /// The photos at `rels` as the host's index holds them, but for those it has no row of.
    pub fn photos_at(&self, rels: &[String]) -> Result<Vec<Photo>> {
        self.client.call("photos_at", json!([rels]))
    }

    /// The paths alone of what [`photos_under`](Self::photos_under) finds in the whole library.
    pub fn rels(&self, q: &Query) -> Result<Vec<String>> {
        self.client.call("rels", json!([q]))
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it, or with a
    /// `burst_gap` how many stacks they make.
    pub fn timeline(
        &self,
        folder: &str,
        q: &Query,
        burst_gap: Option<Duration>,
    ) -> Result<Timeline> {
        self.client.call("timeline", json!([folder, q, burst_gap]))
    }

    /// Each photo in `folder` and below that `q` matches and that has a place, for a map.
    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        self.client.call("located", json!([folder, q]))
    }

    /// The photos in `folder` and below that `q` matches and that the host's analysis pass found
    /// blurred or badly exposed by `limits`.
    pub fn quality_suspects(
        &self,
        folder: &str,
        q: &Query,
        limits: &Thresholds,
    ) -> Result<Vec<Suspect>> {
        self.client
            .call("quality_suspects", json!([folder, q, limits]))
    }

    /// How many photos the host's analysis pass has yet to measure.
    pub fn unanalysed(&self) -> Result<usize> {
        self.client.call("unanalysed", json!([]))
    }

    /// The groups of the photos `q` matches whose pHashes lie at most `max_distance` bits apart,
    /// worked out on the host, whose index holds them.
    pub fn similar(&self, max_distance: u32, q: &Query) -> Result<Vec<Vec<Alike>>> {
        self.client.call("similar", json!([max_distance, q]))
    }

    /// The groups of files in the library that hold the same bytes, newest first, read and hashed
    /// on the host, whose index keeps each hash for the next find.
    pub fn duplicates(&self) -> Result<Vec<Vec<String>>> {
        self.client.call("duplicates", json!([]))
    }

    /// Write `meta` into the sidecars of the photo at `rel` on the host and into its index.
    pub fn set_meta(&self, rel: &str, meta: &Meta) -> Result<()> {
        self.client.call("set_meta", json!([rel, meta]))
    }

    /// Write what an edit changed from `before` to `after` into the sidecars of the photo at `rel`
    /// on the host, over what they read as there now, and into its index, answering what they hold.
    pub fn edit_meta(&self, rel: &str, before: &Meta, after: &Meta) -> Result<Meta> {
        self.client.call("edit_meta", json!([rel, before, after]))
    }

    /// The photos the walk under way on the host has listed and has yet to read, none between
    /// walks, as its events said, so nothing is asked of the host.
    pub fn coming(&self) -> Coming {
        self.client.coming()
    }

    /// Write each place `planned` into its photo's sidecars on the host and into its index in one
    /// call, as `Library::geotag` writes them there, answering the paths written and those that
    /// failed with why.
    pub fn geotag(&self, planned: &[(String, Option<Gps>)], replace: bool) -> Result<Geotagged> {
        type Done = (Vec<String>, Vec<(String, violetear_core::Error)>);
        let (written, failed): Done = self.client.call("geotag", json!([planned, replace]))?;
        let failed = failed.into_iter().map(|(rel, e)| (rel, e.into()));
        Ok((written, failed.collect()))
    }

    /// Plan renaming the photos at `rels` by `template` on the host, as `rename::plan` plans it
    /// there, every conflict found before anything moves.
    pub fn rename_plan(&self, rels: &[String], template: &str) -> Result<Plan> {
        self.client.call("rename_plan", json!([rels, template]))
    }

    /// Make `plan`'s renames on the host, with their journal in the library's root there, so a
    /// run a lost link or a kill stops on its way is put back as the host's server next opens
    /// the library. Answers the report whose plan runs them back.
    pub fn rename(&self, plan: &Plan) -> Result<Report> {
        self.client.call("rename_run", json!([plan.moves]))
    }

    /// The files in `folders` on the host, as an import's plan looks at them
    /// (`import::Scan::plan_elsewhere`).
    pub fn import_list(&self, folders: &[String]) -> Result<Vec<There>> {
        self.client.call("import_list", json!([folders]))
    }

    /// Send the photo `item` copies and its sidecars to the host, which lands them where nothing
    /// holds their names once they are there whole, telling `copied` the photo's bytes as they go,
    /// which stops it by answering `false`.
    pub fn import(&self, item: &Item, copied: &mut dyn FnMut(u64) -> bool) -> Result<()> {
        let failed = |e| Error::from(violetear_core::Error::io(item.source.display(), e));
        let rel = |path: &Path| path.to_string_lossy().into_owned();
        let photo = std::fs::File::open(&item.source).map_err(failed)?;
        let etag = Etag::from_meta(&photo.metadata().map_err(failed)?);
        let (mut sidecars, mut behind) = (Vec::new(), Vec::new());
        for (from, to) in item.sidecars() {
            let bytes = std::fs::read(from).map_err(failed)?;
            sidecars.push((rel(&to), bytes.len() as u64));
            behind.extend(bytes);
        }
        let sent = Sent {
            rel: rel(&item.dest),
            size: etag.size,
            mtime_ns: etag.mtime_ns,
            sidecars,
        };
        let _turn = self.cache.session();
        let arriving: PathBuf = self.client.call("import_open", json!([sent.rel]))?;
        let mut argv = self.shell.clone();
        // Appended to, since a shell may refuse to write over the file the host made.
        argv.push(format!(
            "cat >> {}",
            ssh::quote(&arriving.to_string_lossy())
        ));
        let mut left = etag.size;
        let crossed = ssh::send(
            &argv,
            &mut photo.take(etag.size).chain(&behind[..]),
            &mut |n| {
                let n = n.min(left);
                left -= n;
                copied(n)
            },
        );
        let whole = crossed.is_ok().then_some(sent);
        let landed = self.client.call("import_land", json!([arriving, whole]));
        match (crossed, landed) {
            // A link that broke off fails the `cat` first, with less to say.
            (Err(_), Err(lost @ Error::Lost(_))) => Err(lost),
            (crossed, landed) => crossed.and(landed),
        }
    }

    /// Delete the photos at `rels` on the host for good, each with its sidecars, since the host's
    /// server has no trash, answering each file by its path from the root with how its delete
    /// went. The host's watcher then tells the window they are gone.
    pub fn delete(&self, rels: &[String]) -> Result<Vec<(String, Result<()>)>> {
        self.client.call("delete", json!([rels]))
    }

    /// A local copy of the thumbnail of the photo at `rel`, the spec's smallest size that holds
    /// `edge_px`, made on the host in its freedesktop cache where it has none.
    pub fn thumbnail(&self, rel: &str, edge_px: u32) -> Result<PathBuf> {
        let made: Bytes = self.client.call("thumbnail", json!([rel, edge_px]))?;
        self.cache.fetch(&made.path, made.etag, &self.shell)
    }

    /// The local copies of the thumbnails of the photos at `rels`, as [`thumbnail`](Self::thumbnail)
    /// makes each, told to `made` as each lands, a RAW's twice where a smaller one stands in first.
    /// A batch costs one call, whose answer names each
    /// thumbnail as the host has it ready, and the copies the cache lacks come in waves, each one
    /// `tar` of what has been named since the last began. A host whose thumbnails were made names
    /// them all at once, so they come in one wave. A photo `wanted` no longer wants as its wave
    /// is fetched is told [`Cancelled`](violetear_core::Error::Cancelled) and left out of it.
    pub fn thumbnails(
        &self,
        rels: &[String],
        edge_px: u32,
        wanted: impl Fn(&str) -> bool + Sync,
        made: impl Fn(&str, Result<PathBuf>) + Sync,
    ) {
        let (named, waves) = channel::<(usize, Bytes)>();
        let (made, wanted) = (&made, &wanted);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                while let Ok(first) = waves.recv() {
                    let mut wave = vec![first];
                    // What comes close behind goes along.
                    while let Ok(next) = waves.recv_timeout(BEHIND) {
                        // A RAW's own size in place of the smaller one that stood in for it.
                        wave.retain(|(at, _)| *at != next.0);
                        wave.push(next);
                    }
                    wave.retain(|(at, _)| {
                        let keep = wanted(&rels[*at]);
                        if !keep {
                            made(&rels[*at], Err(violetear_core::Error::Cancelled.into()));
                        }
                        keep
                    });
                    let files: Vec<_> =
                        wave.iter().map(|(_, b)| (b.path.clone(), b.etag)).collect();
                    (self.cache).fetch_all(&files, &self.shell, |at, copy| {
                        made(&rels[wave[at].0], copy)
                    });
                }
            });
            let mut answered = vec![false; rels.len()];
            let call = self.client.call_each(
                "thumbnails",
                json!([rels, edge_px]),
                |item: Result<(usize, Result<Bytes>)>| {
                    let (at, bytes) = match item {
                        Ok(item) if item.0 < rels.len() => item,
                        _ => return,
                    };
                    answered[at] = true;
                    match bytes {
                        Ok(bytes) => drop(named.send((at, bytes))),
                        Err(e) => made(&rels[at], Err(e)),
                    }
                },
            );
            drop(named);
            let missing = Error::Protocol("thumbnails left a photo out".to_string());
            let why = call.err().unwrap_or(missing);
            for (rel, _) in rels.iter().zip(answered).filter(|(_, answered)| !answered) {
                made(rel, Err(why.clone()));
            }
        });
    }

    /// A local copy of the photo at `rel`, and the host's etag of the file it was fetched as.
    pub fn read(&self, rel: &str) -> Result<(PathBuf, Etag)> {
        let file: Bytes = self.client.call("read", json!([rel]))?;
        Ok((
            self.cache.fetch(&file.path, file.etag, &self.shell)?,
            file.etag,
        ))
    }
}

impl Drop for RemoteLibrary {
    /// Close the server's stdin so it ends, give ssh a second before it is killed and reaped, and
    /// join the reader once ssh's stdout has closed. The master stays its ControlPersist minute,
    /// so a reopen skips the handshake and the passphrase.
    fn drop(&mut self) {
        self.client.close();
        if let Some(child) = &mut self.child {
            let deadline = Instant::now() + Duration::from_secs(1);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.client.join();
    }
}

/// ssh's and the server's stderr, line by line into the log, so a full pipe never stops them.
fn log(stderr: impl Read + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("violetear-ssh-log".to_string())
        .spawn(move || {
            for line in BufReader::new(stderr)
                .lines()
                .map_while(std::io::Result::ok)
            {
                tracing::debug!(target: "violetear_api::remote", "host: {line}");
            }
        });
}
