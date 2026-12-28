//! `violetear-cli` run on a generated library in a temp dir, with its index and config in scratch
//! XDG folders inside that dir, so nothing outside it is read or written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use violetear_core::{Library, Query};

/// A temp dir in `/tmp`, the only place the generator writes.
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new() -> Scratch {
        Scratch(tempfile::tempdir_in("/tmp").unwrap())
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }

    /// `violetear-cli` with `args`, its XDG folders and its holder's inside the temp dir, outside
    /// any violetear terminal's library.
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetear-cli"));
        for var in [
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
        ] {
            command.env(var, self.path(var));
        }
        command.env("VIOLETEAR_HOLD_DIR", self.path("hold"));
        command.env_remove("VIOLETEAR_LIBRARY").args(args);
        command
    }

    /// The JSON lines `violetear-cli --json` prints for `args`, which have to succeed.
    fn json(&self, args: &[&str]) -> Vec<serde_json::Value> {
        self.json_of(self.command(&[&["--json"], args].concat()), args)
    }

    /// [`Self::json`] as a violetear terminal at the root of `library` runs it.
    fn json_in(&self, library: &str, args: &[&str]) -> Vec<serde_json::Value> {
        let mut command = self.command(&[&["--json"], args].concat());
        command
            .env("VIOLETEAR_LIBRARY", library)
            .current_dir(library);
        self.json_of(command, args)
    }

    fn json_of(&self, mut command: Command, args: &[&str]) -> Vec<serde_json::Value> {
        let out = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        stdout
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// The mean of a photo's linear RGB.
fn brightness(path: &Path) -> f32 {
    let pixels = violetear_core::decode::decode(path).unwrap().pixels;
    let rgb = pixels.data.as_chunks::<4>().0.iter().flat_map(|p| &p[..3]);
    rgb.sum::<f32>() / (3 * pixels.width * pixels.height) as f32
}

#[test]
fn a_library_is_queried_tagged_and_edited() {
    let scratch = Scratch::new();
    let library = scratch.path("library");
    if !violetear_core::testing::generate(&library) {
        return;
    }
    let library = library.to_str().unwrap();

    let canons = scratch.json(&["query", library, "camera:canon", "kind:image"]);
    assert!(!canons.is_empty());
    assert!(canons.iter().all(|row| row["camera"] == "Canon EOS R6"));
    // A command walks and quits, leaving the analysis pass to the app.
    let cache = scratch.path("XDG_CACHE_HOME/violetear");
    let index = Library::open_once_at(Path::new(library), &cache).unwrap();
    let rendered = index.photos_under("", &Query::parse("kind:image")).unwrap();
    assert_eq!(index.unanalysed().unwrap(), rendered.len());
    drop(index);

    // A table leaves out the titles and captions no photo has, and a pipe gets its lines whole.
    let table = String::from_utf8(scratch.run(&["query", library]).stdout).unwrap();
    let header = table.lines().next().unwrap();
    let blank = |column| !header.contains(column);
    assert!(
        header.contains("TAGS") && blank("TITLE") && blank("CAPTION"),
        "{header}"
    );
    assert!(table.lines().any(|line| line.chars().count() > 80));

    // A digiKam sidecar's rating, label and tags, of which a change keeps what it does not name.
    let rel = "2026/2026-01 Family/IMG_0302.JPG";
    scratch.json(&[
        "meta", "set", library, rel, "--tag", "cli/test", "--title", "Ridge",
    ]);
    scratch.json(&["meta", "set", library, rel, "--copyright", "© cli"]);
    scratch.json(&["meta", "set", library, rel, "--rating", "4"]);
    let meta = &scratch.json(&["meta", library, rel])[0];
    assert_eq!(meta["rating"], 4);
    assert_eq!(meta["label"], "yellow");
    assert_eq!(meta["title"], "Ridge");
    assert_eq!(meta["copyright"], "© cli");
    let table = String::from_utf8(scratch.run(&["meta", library, rel]).stdout).unwrap();
    assert!(table.lines().next().unwrap().ends_with("COPYRIGHT"));
    assert_eq!(
        meta["tags"],
        serde_json::json!(["people/family", "cli/test"])
    );
    let found = scratch.json(&["query", library, "tag:cli rating:4"]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["rel"], rel);

    // In a violetear terminal `$VIOLETEAR_LIBRARY` stands for a library left out, while a folder of
    // the library is a search word, which no photo's name holds.
    let inside = |args: &[&str]| scratch.json_in(library, args);
    assert_eq!(inside(&["query", "tag:cli", "rating:4"]), found);
    assert_eq!(inside(&["meta", rel])[0]["rating"], 4);
    assert!(inside(&["query", "2025/2025-08 Alps"]).is_empty());
    assert_eq!(inside(&["query", library, "tag:cli"]), found);

    let source = Path::new(library).join(rel);
    let out = scratch.path("out");
    let saved = scratch.json(&[
        "edit",
        source.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--set",
        "exposure=1",
    ]);
    let edited = out.join("IMG_0302.jpg");
    assert_eq!(saved[0]["saved"], edited.to_str().unwrap());
    assert!(
        out.join("IMG_0302.jpg.xmp").exists(),
        "the sidecar goes along"
    );
    let (before, after) = (brightness(&source), brightness(&edited));
    assert!(after > 1.3 * before, "{before} to {after}");
    // Saving it there again writes over the file only with --replace.
    let again = [
        "edit",
        source.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    assert_eq!(scratch.run(&again).status.code(), Some(1));
    assert!(
        brightness(&edited) > 1.3 * before,
        "the file is left as it was"
    );
    scratch.json(&[&again[..], &["--replace"]].concat());
    assert!(brightness(&edited) < 1.1 * before, "the file is replaced");

    // A preset with a turn, which it leaves to the photo it is laid onto.
    let config = scratch.path("XDG_CONFIG_HOME/violetear");
    std::fs::create_dir_all(&config).unwrap();
    let preset = "[presets.Bright]\nexposure = 1.0\ngeometry = { rotate = 1 }\nnewer = 1\n";
    std::fs::write(config.join("config.toml"), preset).unwrap();
    let presets = scratch.json(&["presets"]);
    assert_eq!(presets, [serde_json::json!({ "name": "Bright" })]);
    // A key no adjustment has, as a newer violetear may write, is passed over as the app does.
    let warned = String::from_utf8(scratch.run(&["presets"]).stderr).unwrap();
    assert!(warned.contains("newer"), "{warned}");
    let out = scratch.path("preset");
    let (source_text, out_text) = (source.to_str().unwrap(), out.to_str().unwrap());
    scratch.json(&["edit", source_text, "--preset", "Bright", "--out", out_text]);
    let preset = out.join("IMG_0302.jpg");
    assert!(brightness(&preset) > 1.3 * before);
    let width = |path: &Path| violetear_core::decode::decode(path).unwrap().pixels.width;
    assert_eq!(width(&preset), width(&source), "the turn is left out");

    let sidecar = std::fs::read(Path::new(library).join(format!("{rel}.xmp"))).unwrap();
    let source = source.to_str().unwrap();
    scratch.json(&[
        "edit",
        source,
        "--overwrite",
        "--yes",
        "--set",
        "exposure=-1",
    ]);
    let darker = brightness(Path::new(source));
    assert!(darker < 0.8 * before, "{before} to {darker}");
    let xmp = std::fs::read(format!("{source}.xmp")).unwrap();
    assert_eq!(xmp, sidecar, "an overwrite leaves the sidecar as it was");
    assert_eq!(scratch.json(&["meta", library, rel])[0]["rating"], 4);
}

#[test]
fn an_error_exits_with_1_and_a_usage_error_with_2() {
    let scratch = Scratch::new();
    let missing = scratch.path("missing");
    let out = scratch.run(&["meta", missing.to_str().unwrap(), "a.jpg"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.starts_with("violetear-cli: cannot "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");

    // A TOML error's message or a misspelt key, in one line without the snippet of the file.
    let (bad, out) = (scratch.path("bad.toml"), scratch.path("out"));
    std::fs::write(&bad, "exposure = \"bright\"\n").unwrap();
    let edit = ["edit", "a.jpg", "--out", out.to_str().unwrap()];
    let misspelt = scratch.path("misspelt.toml");
    std::fs::write(&misspelt, "[tone]\ncontrst = 0.2\n").unwrap();
    for (set, word) in [
        (["--params", bad.to_str().unwrap()], "bright"),
        (["--params", misspelt.to_str().unwrap()], "tone.contrst"),
        (["--set", "exposure=bright"], "bright"),
    ] {
        let out = scratch.run(&[&edit[..], &set].concat());
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains(word) && stderr.lines().count() == 1,
            "{stderr}"
        );
    }

    let out = scratch.run(&["edit", "a.jpg", "--overwrite"]);
    assert_eq!(out.status.code(), Some(2), "--overwrite asks for --yes");
    let out = scratch.run(&["edit", "a.jpg", "--overwrite", "--yes", "--replace"]);
    assert_eq!(out.status.code(), Some(2), "--replace is for --out");

    // Two photos of one name would be saved as one file, and a photo saved into its own folder
    // over itself, so nothing is saved.
    let (a, b) = (scratch.path("a/x.jpg"), scratch.path("b/x.jpg"));
    for photo in [&a, &b] {
        std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
        std::fs::write(photo, "").unwrap();
    }
    let (into, into_a) = (scratch.path("into"), scratch.path("a"));
    let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
    for args in [
        &["edit", a, b, "--out", into.to_str().unwrap()][..],
        &["edit", a, "--out", into_a.to_str().unwrap(), "--replace"],
    ] {
        let run = scratch.run(args);
        assert_eq!(run.status.code(), Some(1), "{args:?}");
        let stderr = String::from_utf8(run.stderr).unwrap();
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
    }
    assert!(!into.exists() && std::fs::read(a).unwrap().is_empty());
}

/// `shows:` finds what the app's pass made vectors of, and says where to switch content search on
/// while the config has it off or a file of the model is missing.
#[cfg(feature = "content")]
#[test]
fn a_query_by_content_answers_from_what_the_app_made() {
    use violetear_core::{Event, content::Model, testing};

    let scratch = Scratch::new();
    let library = scratch.path("library");
    if !testing::generate(&library) {
        return;
    }
    // One folder of it, since a debug build analyses only about nine photos a second.
    let library = library.join("2025/2025-03 Lisbon");
    let cache = scratch.path("XDG_CACHE_HOME/violetear");
    let files = cache.join("content/model");
    std::fs::create_dir_all(&files).unwrap();
    testing::content_model(&files);
    let (app, events) = Library::open_at(&library, &cache).unwrap();
    let done = |event: &Event| matches!(event, Event::Analysed { left: 0, .. });
    // The photos are measured first, whose end would else pass for that of their vectors.
    testing::wait(&events, done);
    let model = Model::open(&files).unwrap();
    app.set_content(Some(model.into())).unwrap();
    testing::wait(&events, done);
    let query = |words: &str| {
        let out = scratch.run(&["--json", "query", library.to_str().unwrap(), words]);
        let said = |bytes| String::from_utf8(bytes).unwrap();
        (said(out.stdout), said(out.stderr))
    };
    let config = scratch.path("XDG_CONFIG_HOME/violetear/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();

    let (photos, why) = query("shows:blue");
    assert!(photos.is_empty() && why.contains("Preferences"), "{why}");
    assert_eq!(why.lines().count(), 1);
    std::fs::write(&config, "content_search = true\n").unwrap();
    let (photos, why) = query("shows:blue");
    assert!(why.is_empty(), "{why}");
    let wanted = app.photos_under("", &Query::parse("shows:blue")).unwrap();
    let rels = photos.lines().map(|line| {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        row["rel"].as_str().unwrap().to_string()
    });
    let wanted: Vec<String> = wanted.into_iter().map(|photo| photo.rel).collect();
    assert!(!wanted.is_empty());
    assert_eq!(rels.collect::<Vec<_>>(), wanted, "the closest first");
    std::fs::remove_file(files.join("text.onnx")).unwrap();
    assert_eq!(query("shows:blue").0, "");
    assert!(query("shows:blue").1.contains("Preferences"));
}

/// `serve` answers on stdout, keeps its index in the XDG cache and ends with 0 once stdin closes.
#[test]
fn serve_answers_on_stdout_and_ends_with_stdin() {
    use std::io::{BufRead, BufReader, Write};

    let scratch = Scratch::new();
    let library = scratch.path("library");
    std::fs::create_dir(&library).unwrap();
    let mut serve = (scratch.command(&["serve", library.to_str().unwrap()]))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = serve.stdin.take().unwrap();
    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":[]}\n")
        .unwrap();
    // The library's events share the lines, and the walk of an empty folder can land before the
    // answer.
    let answer = BufReader::new(serve.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(&line.unwrap()).unwrap())
        .find(|line| line["id"] == 1)
        .unwrap();
    let root = library.canonicalize().unwrap();
    assert_eq!(answer["result"]["root"], root.to_str().unwrap());
    assert!(scratch.path("XDG_CACHE_HOME/violetear/index").is_dir());
    drop(stdin);
    assert!(serve.wait().unwrap().success());
}

#[test]
fn a_held_shell_is_found_by_its_holders_folder_and_not_by_tmpdir() {
    let scratch = Scratch::new();
    let held = |hold: &str, tmp: &str| {
        let mut command = scratch.command(&["held"]);
        command.env("VIOLETEAR_HOLD_DIR", scratch.path(hold));
        command.env("TMPDIR", scratch.path(tmp));
        scratch.json_of(command, &["held"]).len()
    };
    // The end of its stdin detaches it at once, and the shell stays.
    let mut attach = scratch.command(&["attach", "one"]);
    attach.env("SHELL", "/bin/sh").env("HOME", scratch.path(""));
    assert!(attach.stdin(Stdio::null()).status().unwrap().success());
    let (own, other) = (held("hold", "a tmp"), held("other", "a tmp"));
    // Ended before anything can fail here, and the holder leaves with it.
    scratch.run(&["kill", "one"]);
    assert_eq!((own, other), (1, 0));
    assert!(scratch.path("hold/hold-1.lock").exists());
}

/// A terminal keeps a shell that another asks for with `--unshown`, gets a fresh one in the folder
/// the last one reported where the holder dies under it, and hears of a takeover by its status.
#[test]
fn a_shell_stays_where_it_is_shown_and_comes_back_in_its_folder() {
    let scratch = Scratch::new();
    let folder = scratch.path("a folder");
    std::fs::create_dir(&folder).unwrap();
    let attach = |args: &[&str]| {
        let mut command = scratch.command(&[&["attach"], args, &["one"]].concat());
        command
            .env("SHELL", "/bin/sh")
            .env("HOME", scratch.path(""));
        command.stdout(Stdio::null());
        command
    };
    // The shell as `held` lists it once `ready` says so.
    let held = |ready: &dyn Fn(&serde_json::Value) -> bool| {
        for _ in 0..200 {
            let shell = scratch.json_of(scratch.command(&["held"]), &["held"]).pop();
            if let Some(shell) = shell.filter(ready) {
                return Some(shell);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        None
    };
    let mut tab = attach(&[]).stdin(Stdio::piped()).spawn().unwrap();
    let mut keys = tab.stdin.take().unwrap();
    // Twice the `%`, as `printf` takes one of them.
    let url = folder.display().to_string().replace(' ', "%%20");
    writeln!(
        keys,
        "cd '{}'; printf '\\033]7;file://h{url}\\007'",
        folder.display()
    )
    .unwrap();
    let there = |shell: &serde_json::Value| shell["cwd"] == *folder.display().to_string();
    let first = held(&there);
    // As the report is on its way right behind the folder.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let refused = attach(&["--unshown"])
        .stdin(Stdio::null())
        .status()
        .unwrap();
    let kept = held(&|shell| shell["attached"] == true);
    let lock = scratch.path("hold/hold-1.lock");
    Command::new("fuser").arg("-k").arg(lock).output().unwrap();
    let fresh = held(&|shell| there(shell) && shell["attached"] == true);
    let over = attach(&[]).stdin(Stdio::null()).status().unwrap();
    let told = tab.wait().unwrap();
    // Ended before anything can fail here, and the holder leaves with it.
    scratch.run(&["kill", "one"]);
    let pid = |shell: Option<serde_json::Value>| shell.map(|s| s["pid"].clone());
    let (first, kept, fresh) = (pid(first), pid(kept), pid(fresh));
    assert!(first.is_some() && first == kept, "{first:?} {kept:?}");
    assert_eq!(refused.code(), Some(253));
    assert!(fresh.is_some() && fresh != first, "{first:?} {fresh:?}");
    assert_eq!((over.code(), told.code()), (Some(0), Some(253)));
}

/// An agent's end of `violetear-cli mcp`, one JSON-RPC message a line.
#[cfg(feature = "mcp")]
struct Agent {
    server: std::process::Child,
    requests: std::process::ChildStdin,
    answers: std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
    asked: u64,
}

#[cfg(feature = "mcp")]
impl Agent {
    fn new(scratch: &Scratch, args: &[&str]) -> Agent {
        use std::io::BufRead;
        let mut server = (scratch.command(&[&["mcp"], args].concat()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let answers = std::io::BufReader::new(server.stdout.take().unwrap()).lines();
        let mut agent = Agent {
            requests: server.stdin.take().unwrap(),
            server,
            answers,
            asked: 0,
        };
        let hello = serde_json::json!({
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" },
        });
        let answer = agent.ask("initialize", hello);
        assert_eq!(answer["serverInfo"]["name"], "violetear");
        let ready = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        writeln!(agent.requests, "{ready}").unwrap();
        agent
    }

    /// The result of `method`, every line up to it being a message of the protocol.
    fn ask(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.asked += 1;
        let request = serde_json::json!({
            "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params,
        });
        writeln!(self.requests, "{request}").unwrap();
        loop {
            let line = self.answers.next().unwrap().unwrap();
            let mut answer: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(answer["jsonrpc"], "2.0");
            if answer["id"] == self.asked {
                return answer["result"].take();
            }
        }
    }

    fn tools(&mut self) -> Vec<String> {
        let tools = self.ask("tools/list", serde_json::json!({}));
        let names = tools["tools"].as_array().unwrap().iter();
        names
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    fn call(&mut self, tool: &str, args: serde_json::Value) -> serde_json::Value {
        let call = serde_json::json!({ "name": tool, "arguments": args });
        self.ask("tools/call", call)
    }

    /// What `tool` answers, its text alone.
    fn told(&mut self, tool: &str, args: serde_json::Value) -> String {
        let answer = self.call(tool, args);
        assert_ne!(answer["isError"], true, "{answer}");
        answer["content"][0]["text"].as_str().unwrap().to_string()
    }

    /// The one line `tool` refuses `args` with.
    fn refused(&mut self, tool: &str, args: serde_json::Value) -> String {
        let answer = self.call(tool, args.clone());
        assert_eq!(answer["isError"], true, "{tool} {args}: {answer}");
        let why = answer["content"][0]["text"].as_str().unwrap().to_string();
        assert_eq!(why.lines().count(), 1, "{why}");
        why
    }

    /// The JPEG `view_photo` answers `args` with.
    fn shown(&mut self, args: serde_json::Value) -> Vec<u8> {
        use base64::Engine;
        let answer = self.call("view_photo", args);
        assert_eq!(answer["content"][0]["mimeType"], "image/jpeg", "{answer}");
        let data = answer["content"][0]["data"].as_str().unwrap();
        base64::prelude::BASE64_STANDARD.decode(data).unwrap()
    }
}

/// An agent finds, looks at, rates and edits photos through the tools, beside a window that has the
/// library open, and none of them leads out of the library, writes over a file or names a place
/// unasked.
#[cfg(feature = "mcp")]
#[test]
fn an_agent_works_on_a_library_and_stays_in_it() {
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use violetear_core::{Event, sidecar, testing};

    let scratch = Scratch::new();
    let library = scratch.path("library");
    if !testing::generate(&library) {
        return;
    }
    let library = library.join("2025");
    let cache = scratch.path("XDG_CACHE_HOME/violetear");
    let (app, events) = Library::open_at(&library, &cache).unwrap();
    testing::wait(&events, |event| *event == Event::Walked);
    let mut agent = Agent::new(&scratch, &[library.to_str().unwrap()]);

    let reading = [
        "library_overview",
        "list_adjustments",
        "read_metadata",
        "search_photos",
        "view_photo",
    ];
    let all = [
        &["change_metadata", "edit_photos"][..],
        &reading, // as the tools come sorted by their names
    ]
    .concat();
    assert_eq!(agent.tools(), all);
    let mut reader = Agent::new(&scratch, &[library.to_str().unwrap(), "--read-only"]);
    assert_eq!(reader.tools(), reading);
    let rated = json!({ "photos": ["a.jpg"], "change": { "rating": 1 } });
    let answer = reader.call("change_metadata", rated);
    assert!(answer.is_null(), "a tool left out is none: {answer}");

    // The place is told on request alone, and a search says what its limit left out.
    let photos = app.photos_under("", &Query::default()).unwrap();
    let placed = |p: &&violetear_core::Photo| p.exif.gps.is_some() && p.meta.rating.is_none();
    let rel = photos.iter().find(placed).unwrap().rel.clone();
    let named = json!({ "photos": [rel] });
    let overview = agent.told("library_overview", json!({}));
    assert!(overview.contains(r#""2025-03 Lisbon":"#), "{overview}");
    let listed = agent.told("search_photos", json!({ "query": "", "limit": 2 }));
    assert!(listed.contains("the limit left out"), "{listed}");
    assert_eq!(listed.lines().count(), 3);
    let whole = agent.told("search_photos", json!({ "query": "", "limit": 500 }));
    assert_eq!(whole.lines().count(), 1 + photos.len());
    let brief = agent.told("read_metadata", named.clone());
    for said in [&overview, &whole, &brief] {
        assert!(
            !said.contains("latitude") && !said.contains("gps"),
            "{said}"
        );
    }
    let full = agent.told("read_metadata", json!({ "photos": [rel], "full": true }));
    assert!(full.contains(r#""latitude":"#), "{full}");
    let none = agent.told("search_photos", json!({ "query": "rating:lots" }));
    assert!(none.contains("read as words") && none.contains("rating:lots"));

    // A picture holds pixels alone, and with adjustments those of the edit.
    let light = |jpeg: &[u8]| {
        let file = scratch.path("shown.jpg");
        std::fs::write(&file, jpeg).unwrap();
        brightness(&file)
    };
    let plain = agent.shown(json!({ "photo": rel, "size": 200 }));
    let brighter = json!({ "exposure": 1.0, "tone": { "shadows": 0.2 } });
    let edited = json!({ "photo": rel, "size": 200, "adjustments": { "set": brighter } });
    let edited = agent.shown(edited);
    for jpeg in [&plain, &edited] {
        for marker in [&b"Exif"[..], b"ns.adobe.com", b"Photoshop"] {
            assert!(!jpeg.windows(marker.len()).any(|w| w == marker));
        }
    }
    assert!(light(&edited) > 1.3 * light(&plain));

    // A RAW, here of the brighter picture, shows the camera's own, and with adjustments its
    // development.
    let taken = "2025:03:12 10:00:00";
    let raw = testing::dng_showing(testing::Sensor::Rggb, &edited, &plain, 1, taken);
    std::fs::write(library.join("raw.dng"), raw).unwrap();
    let camera = agent.shown(json!({ "photo": "raw.dng" }));
    let developed = agent.shown(json!({ "photo": "raw.dng", "adjustments": {} }));
    assert!(light(&developed) > 1.3 * light(&camera));

    // A rating lands in the sidecar beside what is there, and the window hears of it.
    let source = library.join(&rel);
    let original = std::fs::read(&source).unwrap();
    let change = json!({ "rating": 4, "add_tags": ["agent/seen"] });
    let answer = agent.told(
        "change_metadata",
        json!({ "photos": [rel], "change": change }),
    );
    assert!(answer.contains(r#""rating":4"#), "{answer}");
    let meta = sidecar::read(&source).unwrap();
    assert_eq!(meta.rating, Some(4));
    assert!(meta.tags.contains(&"agent/seen".to_string()));
    let changed = |event: &Event| matches!(event, Event::Changed(photo) if *photo == rel);
    testing::wait(&events, changed);
    assert_eq!(app.photo_at(&rel).unwrap().unwrap().meta.rating, Some(4));

    // An edit lands in its folder with the sidecar, and never where a file is.
    let out = scratch.path("out");
    let edit = |folder: &str, set: serde_json::Value| {
        let adjustments = json!({ "set": set });
        json!({ "photos": [rel], "folder": folder, "adjustments": adjustments })
    };
    let once = edit(out.to_str().unwrap(), brighter.clone());
    let answer = agent.told("edit_photos", once.clone());
    let saved: serde_json::Value = serde_json::from_str(&answer).unwrap();
    let saved = PathBuf::from(saved["saved"].as_str().unwrap());
    assert!(saved.starts_with(&out) && brightness(&saved) > 1.3 * brightness(&source));
    assert_eq!(sidecar::read(&saved).unwrap().rating, Some(4));
    let bytes = std::fs::read(&saved).unwrap();
    let why = agent.refused("edit_photos", once);
    assert!(why.contains("another folder"), "{why}");
    assert_eq!(std::fs::read(&saved).unwrap(), bytes);
    // A sidecar with no photo is a file too.
    let alone = scratch.path("alone").join(saved.file_name().unwrap());
    std::fs::create_dir(alone.parent().unwrap()).unwrap();
    std::fs::write(sidecar::path_for(&alone), "mine").unwrap();
    let into = alone.parent().unwrap().to_str().unwrap();
    agent.refused("edit_photos", edit(into, json!({})));
    assert!(!alone.exists() && std::fs::read(sidecar::path_for(&alone)).unwrap() == b"mine");
    let answer = agent.told("edit_photos", edit("Edited", json!({})));
    let saved: serde_json::Value = serde_json::from_str(&answer).unwrap();
    let within = json!({ "photos": [saved["saved"]] });
    assert!(agent.told("read_metadata", within).contains("agent/seen"));

    // Neither a path nor a link leads out, whether of a folder, a photo or a sidecar.
    let outside = scratch.path("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::copy(&source, outside.join("far.jpg")).unwrap();
    std::fs::copy(&source, library.join("near.jpg")).unwrap();
    symlink(&outside, library.join("linked")).unwrap();
    symlink(outside.join("far.jpg"), library.join("link.jpg")).unwrap();
    symlink(outside.join("near.xmp"), library.join("near.jpg.xmp")).unwrap();
    std::fs::write(outside.join("near.xmp"), "").unwrap();
    let absolute = source.to_str().unwrap();
    for bad in [
        "../library/2026/2026-01 Family/IMG_0302.JPG",
        "linked/far.jpg",
        "link.jpg",
        "near.jpg",
        "gone.jpg",
        absolute,
        "",
    ] {
        agent.refused("read_metadata", json!({ "photos": [bad] }));
        agent.refused("view_photo", json!({ "photo": bad }));
        let change = json!({ "rating": 1 });
        // The good one before it stays as it is too.
        let photos = [&rel[..], bad];
        agent.refused(
            "change_metadata",
            json!({ "photos": photos, "change": change }),
        );
        let mut into = edit(scratch.path("bad").to_str().unwrap(), json!({}));
        into["photos"] = json!(photos);
        agent.refused("edit_photos", into);
    }
    let found = agent.told("search_photos", json!({ "query": "", "limit": 500 }));
    for hidden in ["linked/", "link.jpg", "near.jpg"] {
        assert!(!found.contains(hidden), "{found}");
    }
    assert!(found.contains("behind links"), "{found}");
    for folder in ["../out", "linked/out", "linked", "~/out", ".hidden", ""] {
        let why = agent.refused("edit_photos", edit(folder, json!({})));
        assert!(why.contains("whole path"), "{why}");
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 2);
    assert_eq!(std::fs::read(outside.join("near.xmp")).unwrap(), b"");
    assert!(!scratch.path("bad").exists());
    assert_eq!(sidecar::read(&source).unwrap().rating, Some(4));

    // What an argument gets wrong is said, never passed over.
    for (set, word) in [
        (json!({ "tone.contrst": 0.2 }), "list_adjustments"),
        (json!({ "exposure": 9 }), "from -5 to 5"),
    ] {
        let why = agent.refused("edit_photos", edit("Bad", set));
        assert!(why.contains(word), "{why}");
    }
    for change in [json!({ "rating": 9 }), json!({}), json!({ "stars": 3 })] {
        agent.refused(
            "change_metadata",
            json!({ "photos": [rel], "change": change }),
        );
    }
    assert!(!library.join("Bad").exists());
    assert_eq!(std::fs::read(&source).unwrap(), original);

    let Agent {
        mut server,
        requests,
        ..
    } = agent;
    drop(requests);
    assert!(server.wait().unwrap().success(), "it ends with stdin");
    drop(reader.requests);
    reader.server.wait().unwrap();
}
