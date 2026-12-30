//! JSON-RPC 2.0 between a window and `violetear-cli serve`, one JSON object a line over the ssh
//! session's stdio, after accent's `rpc`.
//!
//! A request carries an id that its answer carries back, and the library's events come from the
//! host as `event` notifications. A list longer than [`PART`] comes in parts, each a line of its
//! own, the parts but the last as `part` notifications that carry the request's id. A failure is
//! `{code, message, data}` with the error itself as `data`, so its kind survives the wire. The
//! client pings every [`PING`], and a host that has been pinged ends after [`SILENCE`] without a
//! line, so a link that died without closing leaves no server behind. A call waits [`DEADLINE`]
//! from the last byte either side read, so a long answer still crossing a slow link is a busy link
//! and not a lost one.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use violetear_core::fs::{self, Etag};
use violetear_core::{Coming, Event, Gps, Library, import, paths, rename, thumb, trash};

use crate::{Error, Result, locked};

/// How long a call waits on a quiet link, a bound on a host that stopped answering. A thumbnail
/// of a large photo on a slow host stays well within it.
pub const DEADLINE: Duration = Duration::from_secs(30);

/// How often the client says it is still there.
pub const PING: Duration = Duration::from_secs(10);

/// How long a pinged host waits for a line before it ends, longer than ssh's 15 s ServerAlive
/// timeout, so a short outage of a VPN keeps the server.
pub const SILENCE: Duration = Duration::from_secs(90);

/// The threads that answer requests on the host, so a thumbnail being made never holds up a
/// query. The library's reads share one connection and take turns all the same.
const WORKERS: usize = 4;

/// How many items of a list go in one line, about 120 KB of photos, so a large answer, as
/// `photos_under("")` of 50,000 photos at about 25 MB, never holds up every other line behind it
/// for the whole of its way.
pub(crate) const PART: usize = 256;

/// Answers and events waiting for the host's writer, beyond which their threads wait. One, so the
/// parts of a long list go out one at a time and an answer that comes meanwhile takes its turn
/// among them, where a longer queue would hold it up behind every part.
const UNWRITTEN: usize = 1;

/// JSON-RPC's own code for a method the server does not have.
const NO_METHOD: i64 = -32601;
/// JSON-RPC's own code for arguments that do not read.
const BAD_PARAMS: i64 = -32602;
/// Every other failure, whose kind the `data` holds.
const FAILED: i64 = -32000;

/// What `hello` answers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Hello {
    /// The library's canonical root on the host.
    pub root: PathBuf,
    pub version: String,
}

/// Where the bytes of a photo or a thumbnail are on the host, for `cat`, and their etag.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Bytes {
    pub path: PathBuf,
    pub etag: Etag,
}

fn to_wire(e: &Error) -> Value {
    let code = match e {
        Error::UnknownMethod(_) => NO_METHOD,
        Error::Protocol(_) => BAD_PARAMS,
        _ => FAILED,
    };
    json!({"code": code, "message": e.to_string(), "data": e})
}

/// The error in `data`, or the message of a peer that sent none.
fn from_wire(e: &Value) -> Error {
    e.get("data")
        .and_then(|data| serde_json::from_value(data.clone()).ok())
        .unwrap_or_else(|| {
            let said = e.get("message").and_then(Value::as_str);
            Error::Protocol(said.unwrap_or("the host refused").to_string())
        })
}

/// `msg` as the line it is sent as.
fn encode(msg: &Value) -> Vec<u8> {
    let mut line = serde_json::to_vec(msg).expect("a JSON value always serialises");
    line.push(b'\n');
    line
}

fn emit(out: &Mutex<Box<dyn Write + Send>>, line: &[u8]) -> std::io::Result<()> {
    let mut out = locked(out);
    out.write_all(line)?;
    out.flush()
}

// ------------------------------------------------------------------- client

/// What reaches a call waiting for its answer, the parts of a long list before the answer.
enum Reply {
    Part(Vec<Value>),
    Done(Result<Value>),
}

/// The calls waiting for their answers, by request id.
type Waiting = Arc<Mutex<HashMap<u64, Sender<Reply>>>>;

/// The window's end of a `serve`, which writes requests and hands each answer to its caller.
pub struct Client {
    /// Shared with the heartbeat, which writes its pings through the same lock.
    out: Arc<Mutex<Box<dyn Write + Send>>>,
    next_id: AtomicU64,
    pending: Waiting,
    dead: Arc<AtomicBool>,
    /// Set by [`close`](Self::close), so the reader tells the end it was asked for from a lost link.
    closing: Arc<AtomicBool>,
    /// When the reader last read a byte, which a call's deadline counts from.
    heard: Arc<Mutex<Instant>>,
    /// What the host's walk has yet to read, as its events said.
    coming: Arc<Mutex<Awaited>>,
    /// Stops the heartbeat, as the reader does when the host has gone.
    stop: Sender<()>,
    /// The reader and the heartbeat.
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// The photos a walk on the host said are coming, and how many of them, from the first on, have
/// landed since.
#[derive(Default)]
struct Awaited {
    photos: Vec<String>,
    landed: usize,
}

impl Awaited {
    /// Take in what `event` says of them, before the window hears it.
    fn hear(&mut self, event: &Event) {
        match event {
            Event::Coming(photos) if !photos.is_empty() => {
                // Those of a walk before this one have all landed.
                if self.landed == self.photos.len() {
                    *self = Awaited::default();
                }
                self.photos.extend_from_slice(photos);
            }
            // They land in the order they were said in.
            Event::Changed(rel) if self.photos.get(self.landed) == Some(rel) => self.landed += 1,
            Event::Coming(_) | Event::Walked | Event::WorkerGone(_) => *self = Awaited::default(),
            _ => {}
        }
    }
}

impl Client {
    /// Write requests to `out`, read answers and events from `input`, and hand the events to
    /// `events`. A link that closes unasked says so there as `Event::WorkerGone(lost)`, since
    /// nothing indexes or watches the library for this window after it.
    pub fn new(
        out: Box<dyn Write + Send>,
        input: Box<dyn Read + Send>,
        events: Sender<Event>,
        lost: String,
    ) -> Client {
        let out = Arc::new(Mutex::new(out));
        let pending: Waiting = Arc::default();
        let dead = Arc::new(AtomicBool::new(false));
        let closing = Arc::new(AtomicBool::new(false));
        let heard = Arc::new(Mutex::new(Instant::now()));
        let coming = Arc::<Mutex<Awaited>>::default();
        let (stop, stopped) = channel();
        let reader = std::thread::Builder::new()
            .name("violetear-rpc".to_string())
            .spawn({
                let (pending, dead, closing) = (pending.clone(), dead.clone(), closing.clone());
                let (stop, heard) = (stop.clone(), heard.clone());
                let coming = coming.clone();
                let input = Heard {
                    input,
                    heard: heard.clone(),
                };
                move || {
                    let tell = |event: Event| {
                        locked(&coming).hear(&event);
                        let _ = events.send(event);
                    };
                    for line in BufReader::new(input).lines() {
                        let Ok(line) = line else { break };
                        match serde_json::from_str::<Value>(&line) {
                            Ok(msg) => route(msg, &pending, &tell),
                            Err(e) => tracing::warn!("unreadable line from the host: {e}"),
                        }
                    }
                    // Everyone still waiting hears at once, their senders dropped, so none waits
                    // out its deadline.
                    dead.store(true, Ordering::SeqCst);
                    locked(&pending).clear();
                    let _ = stop.send(());
                    if !closing.load(Ordering::SeqCst) {
                        tell(Event::WorkerGone(lost));
                    }
                }
            })
            .ok();
        let heartbeat = std::thread::Builder::new()
            .name("violetear-ping".to_string())
            .spawn({
                let out = out.clone();
                let ping = encode(&json!({"jsonrpc": "2.0", "method": "ping"}));
                // The first goes at once, so a link that drops before the second still leaves a
                // server that knows to end.
                move || {
                    while emit(&out, &ping).is_ok()
                        && let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(PING)
                    {
                    }
                }
            })
            .ok();
        Client {
            out,
            next_id: AtomicU64::new(1),
            pending,
            dead,
            closing,
            heard,
            coming,
            stop,
            threads: Mutex::new(reader.into_iter().chain(heartbeat).collect()),
        }
    }

    /// The photos the walk under way on the host has listed and has yet to read.
    pub fn coming(&self) -> Coming {
        let awaited = locked(&self.coming);
        Coming {
            photos: awaited.photos[awaited.landed..].to_vec(),
            listed: awaited.photos.len(),
        }
    }

    /// Ask the host, and wait for the answer until the link has been quiet for [`DEADLINE`].
    pub fn call<T: DeserializeOwned>(&self, method: &str, params: Value) -> Result<T> {
        let mut parts = Vec::new();
        let answer = self.ask(method, params, &mut |items| parts.extend(items))?;
        let answer = match answer {
            Value::Array(last) if !parts.is_empty() => {
                parts.extend(last);
                Value::Array(parts)
            }
            answer => answer,
        };
        serde_json::from_value(answer).map_err(|e| unreadable(method, e))
    }

    /// [`call`](Self::call) of a method answering a list, each item handed to `each` as the part
    /// holding it comes, so the caller can use the first while the host works on the rest.
    pub fn call_each<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
        mut each: impl FnMut(Result<T>),
    ) -> Result<()> {
        let mut items = |items: Vec<Value>| {
            for item in items {
                each(serde_json::from_value(item).map_err(|e| unreadable(method, e)));
            }
        };
        match self.ask(method, params, &mut items)? {
            Value::Array(last) => {
                items(last);
                Ok(())
            }
            _ => Err(Error::Protocol(format!("{method} answered no list"))),
        }
    }

    /// Send the request, hand each part of its answer to `part` as it comes, and answer the rest.
    fn ask(&self, method: &str, params: Value, part: &mut dyn FnMut(Vec<Value>)) -> Result<Value> {
        let lost = || Error::Lost("the connection to the host closed".to_string());
        if self.dead.load(Ordering::SeqCst) {
            return Err(lost());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        locked(&self.pending).insert(id, tx);
        // The reader may have cleared the waiting calls just before this one joined them.
        if self.dead.load(Ordering::SeqCst) {
            locked(&self.pending).remove(&id);
            return Err(lost());
        }
        let line = encode(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        if let Err(e) = emit(&self.out, &line) {
            locked(&self.pending).remove(&id);
            return Err(Error::Lost(format!("cannot reach the host: {e}")));
        }
        let sent = Instant::now();
        let quiet = || (*locked(&self.heard)).max(sent).elapsed();
        loop {
            match rx.recv_timeout(DEADLINE.saturating_sub(quiet())) {
                Ok(Reply::Part(items)) => part(items),
                Ok(Reply::Done(answer)) => return answer,
                Err(RecvTimeoutError::Disconnected) => return Err(lost()),
                // Something came meanwhile, so the deadline starts again from it.
                Err(RecvTimeoutError::Timeout) if quiet() < DEADLINE => {}
                Err(RecvTimeoutError::Timeout) => {
                    locked(&self.pending).remove(&id);
                    return Err(Error::Remote(format!("{method} timed out")));
                }
            }
        }
    }

    /// Close the pipe, so the host reads its end, without saying the link was lost.
    pub fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        let _ = self.stop.send(());
        *locked(&self.out) = Box::new(std::io::sink());
    }

    /// Wait for the reader to see the host's end and for the heartbeat to stop.
    pub fn join(&self) {
        for thread in std::mem::take(&mut *locked(&self.threads)) {
            let _ = thread.join();
        }
    }
}

impl Drop for Client {
    /// The heartbeat shares the writer, so dropping the client alone would leave the pipe open.
    fn drop(&mut self) {
        self.close();
    }
}

/// What a method answered that does not read as the caller expects.
fn unreadable(method: &str, e: serde_json::Error) -> Error {
    Error::Protocol(format!("{method} answered something unreadable: {e}"))
}

/// One line from the host, an answer or a part of one for its caller, or an event for the window.
fn route(mut msg: Value, pending: &Waiting, tell: &dyn Fn(Event)) {
    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let answer = match msg.get("error") {
            Some(e) => Err(from_wire(e)),
            None => Ok(msg["result"].take()),
        };
        if let Some(tx) = locked(pending).remove(&id) {
            let _ = tx.send(Reply::Done(answer));
        }
    } else if msg.get("method").and_then(Value::as_str) == Some("part") {
        let id = msg.pointer("/params/id").and_then(Value::as_u64);
        let items = msg.pointer_mut("/params/result").map(Value::take);
        if let (Some(id), Some(Value::Array(items))) = (id, items)
            && let Some(tx) = locked(pending).get(&id)
        {
            let _ = tx.send(Reply::Part(items));
        }
    } else if msg.get("method").and_then(Value::as_str) == Some("event") {
        match serde_json::from_value::<Event>(msg["params"].clone()) {
            Ok(event) => tell(event),
            Err(e) => tracing::warn!("unreadable event from the host: {e}"),
        }
    }
}

/// A reader that notes when it last brought bytes, so a line still arriving counts as the host
/// talking.
struct Heard {
    input: Box<dyn Read + Send>,
    heard: Arc<Mutex<Instant>>,
}

impl Read for Heard {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.input.read(buf)?;
        if read > 0 {
            *locked(&self.heard) = Instant::now();
        }
        Ok(read)
    }
}

// ------------------------------------------------------------------- server

/// The library a server answers for.
struct Host {
    /// The canonical root, which `hello` answers and the bytes' paths start from.
    root: PathBuf,
    library: Library,
    /// The freedesktop thumbnail cache the thumbnails go into.
    thumbs: PathBuf,
    /// The hidden files an import's photos are on their way into, which go with the server.
    arriving: Mutex<HashMap<PathBuf, tempfile::TempPath>>,
}

impl Host {
    /// `rel` under the root, refused where it is not a plain path inside it.
    fn inside(&self, rel: &str) -> Result<PathBuf> {
        let path = Path::new(rel);
        if rel.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(Error::Protocol(format!(
                "{rel} is no path inside the library"
            )));
        }
        Ok(self.root.join(path))
    }
}

/// Serve the library at `root` over `input` and `output` until `input` ends
/// (`violetear-cli serve`), with its index in violetear's cache and its thumbnails in the
/// freedesktop cache, as a library opened on the host itself keeps them. It writes nothing into the
/// library but the sidecars `set_meta` and `edit_meta` ask for, the photos `delete` deletes with
/// their sidecars, the names a rename gives them and the photos an import sends, and logs to stderr
/// only.
pub fn serve(
    root: &Path,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
) -> Result<()> {
    serve_with(
        root,
        &paths::cache_dir(),
        &paths::thumbnails_dir(),
        input,
        output,
        SILENCE,
    )
}

/// [`serve`] with the index under `cache` and the thumbnails under `thumbs`, as a test keeps
/// them, ending after `silence` without a line once the client has pinged.
pub(crate) fn serve_with(
    root: &Path,
    cache: &Path,
    thumbs: &Path,
    input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
    silence: Duration,
) -> Result<()> {
    let opened = root
        .canonicalize()
        .map_err(|e| violetear_core::Error::io(root.display(), e))
        .and_then(|root| match root.is_dir() {
            true => Library::open_served_at(&root, cache).map(|opened| (root, opened)),
            false => Err(violetear_core::Error::Io(format!(
                "{} is no folder",
                root.display()
            ))),
        });
    let (root, (library, events)) = match opened {
        Ok(opened) => opened,
        Err(e) => {
            // The window hears why in its `hello`'s answer, where an exit would say only that
            // the link closed.
            let refused = Error::Refused(e.to_string());
            refuse(&refused, input, &mut output);
            return Err(refused);
        }
    };
    let host = Arc::new(Host {
        root,
        library,
        thumbs: thumbs.to_path_buf(),
        arriving: Mutex::default(),
    });

    // One writer takes every line out, so answers and events never interleave.
    let (lines, unwritten) = sync_channel::<Vec<u8>>(UNWRITTEN);
    let writer = std::thread::spawn(move || {
        for line in unwritten {
            if output
                .write_all(&line)
                .and_then(|()| output.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let forwarder = std::thread::spawn({
        let lines = lines.clone();
        move || {
            for event in events {
                let note = json!({"jsonrpc": "2.0", "method": "event", "params": event});
                if lines.send(encode(&note)).is_err() {
                    break;
                }
            }
        }
    });
    let (jobs, queue) = channel::<Value>();
    let queue = Arc::new(Mutex::new(queue));
    let workers: Vec<JoinHandle<()>> = (0..WORKERS)
        .map(|_| {
            let (host, queue, lines) = (host.clone(), queue.clone(), lines.clone());
            std::thread::spawn(move || {
                loop {
                    // The guard goes at the end of the statement, so the others take requests
                    // while this one answers.
                    let msg = locked(&queue).recv();
                    let Ok(msg) = msg else { break };
                    answer(&host, &msg, &|line| drop(lines.send(line)));
                }
            })
        })
        .collect();
    // stdin on a thread of its own, so the loop below notices a silence.
    let (read, said) = channel::<Vec<u8>>();
    std::thread::spawn(move || {
        for line in BufReader::new(input).split(b'\n') {
            let Ok(line) = line else { break };
            if read.send(line).is_err() {
                break;
            }
        }
    });

    let mut pinged = false;
    loop {
        let line = match pinged {
            true => said.recv_timeout(silence),
            false => said.recv().map_err(RecvTimeoutError::from),
        };
        let line = match line {
            Ok(line) => line,
            Err(RecvTimeoutError::Disconnected) => break,
            // The link died without closing, and nobody reads what the threads have left to
            // write, so the process ends around them and never waits on a full pipe.
            Err(RecvTimeoutError::Timeout) => {
                tracing::info!("nothing from the window in {silence:?}, so the server ends");
                locked(&host.arriving).clear();
                return Ok(());
            }
        };
        let Ok(msg) = serde_json::from_slice::<Value>(&line) else {
            tracing::warn!("unreadable request");
            continue;
        };
        match msg.get("method").and_then(Value::as_str) {
            Some("ping") => pinged = true,
            _ => {
                let _ = jobs.send(msg);
            }
        }
    }

    // stdin closed, so the window has gone. The workers finish what they hold, the library then
    // stops its worker, which ends the events, and the writer ends with what they all said.
    drop(jobs);
    for worker in workers {
        let _ = worker.join();
    }
    drop(host);
    let _ = forwarder.join();
    drop(lines);
    let _ = writer.join();
    Ok(())
}

/// Answer the first request with `e`, then end, for a server that has no library to serve.
fn refuse(e: &Error, input: impl Read, output: &mut impl Write) {
    for line in BufReader::new(input)
        .split(b'\n')
        .map_while(std::io::Result::ok)
    {
        let id = serde_json::from_slice::<Value>(&line)
            .ok()
            .and_then(|msg| msg.get("id").cloned());
        if let Some(id) = id {
            let answer = json!({"jsonrpc": "2.0", "id": id, "error": to_wire(e)});
            let _ = output
                .write_all(&encode(&answer))
                .and_then(|()| output.flush());
            return;
        }
    }
}

/// Answer `msg` through `send`, a line at a time, and nothing for a notification.
fn answer(host: &Host, msg: &Value, send: &(dyn Fn(Vec<u8>) + Sync)) {
    let Some(id) = msg.get("id") else {
        return;
    };
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = msg.get("params").cloned().unwrap_or(json!([]));
    let part = |items| send(part_line(id, items));
    for line in answer_lines(id, dispatch(host, method, &params, &part)) {
        send(line);
    }
}

/// A `part` notification of the answer to request `id`, holding `items` of its list.
pub(crate) fn part_line(id: &Value, items: Vec<Value>) -> Vec<u8> {
    let params = json!({"id": id, "result": items});
    encode(&json!({"jsonrpc": "2.0", "method": "part", "params": params}))
}

/// The lines that answer request `id` with `result`, a list longer than [`PART`] in parts, each
/// but the last a `part` notification and the last the answer itself.
pub(crate) fn answer_lines(id: &Value, result: Result<Value>) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let result = match result {
        Ok(Value::Array(items)) => {
            let mut items = items.into_iter();
            while items.len() > PART {
                lines.push(part_line(id, items.by_ref().take(PART).collect()));
            }
            Ok(Value::Array(items.collect()))
        }
        result => result,
    };
    let line = match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": to_wire(&e)}),
    };
    lines.push(encode(&line));
    lines
}

/// Argument `n` of `params`, read as a `T`.
fn arg<T: DeserializeOwned>(params: &Value, n: usize) -> Result<T> {
    serde_json::from_value(params.get(n).cloned().unwrap_or(Value::Null))
        .map_err(|e| Error::Protocol(format!("argument {n} is not what was expected: {e}")))
}

/// The method's answer as JSON, or the error it failed with.
fn ok<T: serde::Serialize>(r: violetear_core::Result<T>) -> Result<Value> {
    serde_json::to_value(r?).map_err(|e| Error::Protocol(format!("cannot answer: {e}")))
}

/// Where the thumbnail of each photo at `rels` is on the host and its etag, or why it has none, by
/// its place in `rels`, made one a core where the freedesktop cache lacks it, as a local batch is.
/// Each goes to `part` as it is ready, so the window fetches the first while the host makes the
/// rest, and a host slow to make a batch keeps the link talking. The answer holds the paths that
/// are none inside the library.
fn thumbnails(
    host: &Host,
    rels: &[String],
    edge_px: u32,
    part: &(dyn Fn(Vec<Value>) + Sync),
) -> Vec<(usize, Result<Bytes>)> {
    let mut asked: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    let mut refused = Vec::new();
    for (at, rel) in rels.iter().enumerate() {
        match host.inside(rel) {
            Ok(photo) => asked.entry(photo).or_default().push(at),
            Err(e) => refused.push((at, Err(e))),
        }
    }
    let photos: Vec<PathBuf> = asked.keys().cloned().collect();
    thumb::thumbnails(&host.thumbs, &photos, edge_px, |photo, png| {
        let made = png.map_err(Error::from).and_then(|path| {
            Ok(Bytes {
                etag: Etag::of(&path)?,
                path,
            })
        });
        let places = asked.get(photo).map_or(&[][..], Vec::as_slice);
        part(places.iter().map(|at| json!((at, &made))).collect());
    });
    refused
}

/// `work`'s answer, with an empty part of it sent every [`PING`] meanwhile, so a call that works
/// longer than the client's [`DEADLINE`], as a first find of duplicates reading every file that
/// shares its size, keeps the link talking and is not taken for a lost one.
fn busy<T>(part: &(dyn Fn(Vec<Value>) + Sync), work: impl FnOnce() -> T) -> T {
    busy_every(PING, part, work)
}

/// [`busy`] with an empty part every `each`, as a test has it.
pub(crate) fn busy_every<T>(
    each: Duration,
    part: &(dyn Fn(Vec<Value>) + Sync),
    work: impl FnOnce() -> T,
) -> T {
    let (done, finished) = channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = finished.recv_timeout(each) {
                part(Vec::new());
            }
        });
        let answer = work();
        drop(done);
        answer
    })
}

/// The methods a remote library offers, each named after the `Library` method it answers with.
/// `part` takes the parts of an answer a method sends as it works, as `thumbnails` does.
fn dispatch(
    host: &Host,
    method: &str,
    p: &Value,
    part: &(dyn Fn(Vec<Value>) + Sync),
) -> Result<Value> {
    let library = &host.library;
    match method {
        "hello" => Ok(json!(Hello {
            root: host.root.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        })),
        "folders" => ok(library.folders()),
        "tags" => ok(library.tags()),
        "photos" => ok(library.photos(&arg::<String>(p, 0)?, &arg(p, 1)?)),
        "photos_under" => ok(library.photos_under(&arg::<String>(p, 0)?, &arg(p, 1)?)),
        "photos_at" => ok(library.photos_at(&arg::<Vec<String>>(p, 0)?)),
        "rels" => ok(library.rels(&arg(p, 0)?)),
        "timeline" => ok(library.timeline(&arg::<String>(p, 0)?, &arg(p, 1)?, arg(p, 2)?)),
        "located" => ok(library.located(&arg::<String>(p, 0)?, &arg(p, 1)?)),
        "quality_suspects" => {
            ok(library.quality_suspects(&arg::<String>(p, 0)?, &arg(p, 1)?, &arg(p, 2)?))
        }
        "unanalysed" => ok(library.unanalysed()),
        "similar" => ok(library.similar(arg(p, 0)?, &arg(p, 1)?)),
        "duplicates" => ok(busy(part, || library.duplicates())),
        "set_meta" => ok(library.set_meta(&arg::<String>(p, 0)?, &arg(p, 1)?)),
        "edit_meta" => ok(library.edit_meta(&arg::<String>(p, 0)?, &arg(p, 1)?, &arg(p, 2)?)),
        // A call of many writes, a path that is none of the library's failing alone.
        "geotag" => {
            let planned: Vec<(String, Option<Gps>)> = arg(p, 0)?;
            let replace: bool = arg(p, 1)?;
            ok(Ok(busy(part, || library.geotag(&planned, replace))))
        }
        "rename_plan" => {
            let rels: Vec<String> = arg(p, 0)?;
            for rel in &rels {
                host.inside(rel)?;
            }
            let template: String = arg(p, 1)?;
            ok(busy(part, || rename::plan(&host.root, &rels, &template)))
        }
        // The moves alone cross, run under the host's own root.
        "rename_run" => {
            let moves: Vec<rename::Move> = arg(p, 0)?;
            for m in &moves {
                host.inside(&m.from)?;
                host.inside(&m.to)?;
            }
            let plan = rename::Plan {
                root: host.root.clone(),
                moves,
                conflicts: Vec::new(),
            };
            ok(busy(part, || rename::run(&plan)))
        }
        "delete" => {
            let rels: Vec<String> = arg(p, 0)?;
            for rel in &rels {
                host.inside(rel)?;
            }
            let done = busy(part, || trash::delete(&host.root, &rels))?;
            let done: Vec<(String, Result<()>)> = (done.into_iter())
                .map(|(rel, gone)| (rel, gone.map_err(Error::from)))
                .collect();
            ok(Ok(done))
        }
        "import_list" => {
            let mut there = Vec::new();
            for folder in &arg::<Vec<String>>(p, 0)? {
                if !folder.is_empty() {
                    host.inside(folder)?;
                }
                there.extend(busy(part, || import::listed(library, folder))?);
            }
            ok(Ok(there))
        }
        // The photo's bytes come by a `cat` into the file answered, which `import_land` then lands,
        // or lets go of where they never came whole.
        "import_open" => {
            let photo = host.inside(&arg::<String>(p, 0)?)?;
            // Its folders would else be made afresh under the mount point of a drive since gone.
            if !host.root.is_dir() {
                return Err(
                    violetear_core::Error::NotFound(host.root.display().to_string()).into(),
                );
            }
            let temp = fs::empty_in(photo.parent().unwrap_or(&host.root))?;
            let path = temp.to_path_buf();
            locked(&host.arriving).insert(path.clone(), temp);
            ok(Ok(path))
        }
        "import_land" => {
            let path: PathBuf = arg(p, 0)?;
            let temp = locked(&host.arriving).remove(&path);
            let temp = temp.ok_or_else(|| {
                Error::Protocol(format!("{} is no photo on its way", path.display()))
            })?;
            let Some(sent) = arg::<Option<import::Sent>>(p, 1)? else {
                return ok(Ok(()));
            };
            for rel in std::iter::once(&sent.rel).chain(sent.sidecars.iter().map(|(rel, _)| rel)) {
                host.inside(rel)?;
            }
            ok(busy(part, || import::land_sent(&host.root, temp, &sent)))
        }
        "read" => {
            let path = host.inside(&arg::<String>(p, 0)?)?;
            ok(Etag::of(&path).map(|etag| Bytes { path, etag }))
        }
        "thumbnails" => ok(Ok(thumbnails(
            host,
            &arg::<Vec<String>>(p, 0)?,
            arg(p, 1)?,
            part,
        ))),
        "thumbnail" => {
            let photo = host.inside(&arg::<String>(p, 0)?)?;
            ok(
                thumb::thumbnail(&host.thumbs, &photo, arg(p, 1)?).and_then(|path| {
                    Ok(Bytes {
                        etag: Etag::of(&path)?,
                        path,
                    })
                }),
            )
        }
        _ => Err(Error::UnknownMethod(method.to_string())),
    }
}
