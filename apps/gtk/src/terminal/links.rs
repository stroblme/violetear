//! Links in a shell's output, and the context menu that offers them, after accent's.
//!
//! An `http`, `https` or `mailto` URL goes to the desktop. A path to a folder or a photo of the
//! library opens in colibri, and lights up only while it is there to open: VTE lights every match
//! of a pattern it holds, so the path patterns are asked under the pointer alone ([`candidates`])
//! and a path found there is handed to VTE as a pattern of its own ([`light`]).

use super::Term;
use crate::views::Front;
use crate::window::Window;
use crate::work::off_thread;
use colibri_core::Kind;
use gtk::glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use vte4::TerminalExt;

/// An `http`, `https` or `mailto` URL, stopping before the punctuation that ends a sentence.
const URL: &str = r"(?:https?://|mailto:)[^\s<>\x22'`]*[^\s<>\x22'`.,:;!?)\]}]";
/// Words joined by single spaces, which two blanks or a line's end close, as a cell of
/// `colibri-cli`'s tables, a line of `find` or a name `ls` quotes, so a path with spaces is found
/// whole. It holds no lookahead in its repeat, as VTE 0.84's check under the pointer never
/// matched `\S(?:\S| (?=\S))*`.
const CELL: &str = r"\S+(?: \S+)*";
/// A path without spaces as a compiler or grep prints one, accent's pattern without its `:line`.
/// It is absolute, from home (`~/`), has a folder in it or is a name with an extension, and it
/// starts a word, so neither a URL's path nor another path's tail is one, while a full stop, a
/// comma or a bracket after it ends the sentence and not the name.
const WORD: &str = concat!(
    r#"(?<![^\s'"`(\[{<=])"#,
    r#"(?:~?/[^\s/\\'"`<>()\[\]{}|;,:=*?!$]+(?:/[^\s/\\'"`<>()\[\]{}|;,:=*?!$]+)*"#,
    r#"|[^\s/\\'"`<>()\[\]{}|;,:=*?!$]+(?:/[^\s/\\'"`<>()\[\]{}|;,:=*?!$]+)+"#,
    r#"|[^\s/\\'"`<>()\[\]{}|;,:=*?!$]+\.\w+)(?<!\.)"#,
    r#"(?![^\s'"`)\]}>,;:.!?])"#,
);
/// `PCRE2_MULTILINE`, written out as vte4 re-exports no PCRE2 flags, so a match can end at a
/// line's end and not only at the buffer's.
const PCRE2_MULTILINE: u32 = 0x0000_0400;

/// A folder or a photo of the library that the output names.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    /// From the library root, empty for the root itself.
    rel: String,
    dir: bool,
}

/// A shell's links between presses.
#[derive(Default)]
pub(super) struct Links {
    /// [`CELL`] and [`WORD`], compiled at the first motion.
    patterns: OnceCell<Vec<vte4::Regex>>,
    /// What the patterns matched under the pointer when last looked, so a motion along it looks
    /// no further.
    hovered: RefCell<Vec<String>>,
    /// VTE's tag for the one path lit.
    lit: Cell<Option<i32>>,
    /// The path the context menu was opened over, which its item opens.
    menu: RefCell<Option<Found>>,
}

/// What the pointer was over as the context menu opened.
enum Target {
    Url(String),
    File(Found),
}

/// Light URLs, open them and the library's paths on Ctrl+click, and give the view its menu.
pub(super) fn install(term: &Rc<Term>) {
    let view = &term.view;
    // OSC 8, for the programs that mark their own links instead of printing a bare URL.
    view.set_allow_hyperlink(true);
    match vte4::Regex::for_match(URL, PCRE2_MULTILINE) {
        Ok(regex) => {
            let tag = view.match_add_regex(&regex, 0);
            view.match_set_cursor_name(tag, "pointer");
        }
        Err(e) => tracing::warn!("Terminal links are off, as the pattern did not compile: {e}"),
    }
    view.insert_action_group("term", Some(&actions(term)));
    let menu = gio::Menu::new();
    fill_menu(&menu, None);
    view.set_context_menu_model(Some(&menu));

    // The capture phase, so the menu is filled before VTE reads it to pop it up.
    let secondary = gtk::GestureClick::new();
    secondary.set_button(gdk::BUTTON_SECONDARY);
    secondary.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(term);
    secondary.connect_pressed(move |_, _, x, y| {
        if let Some(term) = weak.upgrade() {
            fill_menu(&menu, target_at(&term, x, y).as_ref());
        }
    });
    view.add_controller(secondary);

    // Ctrl and the primary button, as GNOME Terminal has it: a plain click is VTE's selection.
    let primary = gtk::GestureClick::new();
    primary.set_button(gdk::BUTTON_PRIMARY);
    primary.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(term);
    primary.connect_pressed(move |gesture, _, x, y| {
        let ctrl = (gesture.current_event_state()).contains(gdk::ModifierType::CONTROL_MASK);
        let Some(term) = weak.upgrade().filter(|_| ctrl) else {
            return;
        };
        match url_at(&term.view, x, y) {
            Some(uri) => launch(&uri),
            None => {
                if let Some(found) = file_at(&term, x, y) {
                    open(&term, &found);
                }
            }
        }
    });
    view.add_controller(primary);

    // On the scroller round the view in the capture phase, which runs before the view's own
    // handlers, so the path under the pointer is lit before VTE looks for what to light.
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(term);
    motion.connect_motion(move |motion, x, y| {
        let Some(term) = weak.upgrade() else { return };
        let at = graphene::Point::new(x as f32, y as f32);
        let at = (motion.widget()).and_then(|w| w.compute_point(&term.view, &at));
        if let Some(at) = at {
            hover(&term, f64::from(at.x()), f64::from(at.y()));
        }
    });
    if let Some(scroller) = view.parent() {
        scroller.add_controller(motion);
    }
}

/// The menu: the clipboard, then the tabs, then the link under the pointer where there is one.
fn fill_menu(menu: &gio::Menu, target: Option<&Target>) {
    menu.remove_all();
    let clipboard = gio::Menu::new();
    // The window's chords for them, which the copy and paste of edits give way to here.
    for (label, action, accel) in [
        ("Copy", "term.copy", "<Primary><Shift>c"),
        ("Paste", "term.paste", "<Primary><Shift>v"),
    ] {
        let item = gio::MenuItem::new(Some(label), Some(action));
        item.set_attribute_value("accel", Some(&accel.to_variant()));
        clipboard.append_item(&item);
    }
    menu.append_section(None, &clipboard);
    let tabs = gio::Menu::new();
    for action in ["win.terminal", "win.close-tab"] {
        tabs.append(Some(crate::actions::label_of(action)), Some(action));
    }
    menu.append_section(None, &tabs);
    let (label, action, address) = match target {
        None => return,
        Some(Target::Url(uri)) => ("Open Link", "term.open-url", uri.clone()),
        Some(Target::File(found)) => (
            if found.dir {
                "Show Folder"
            } else {
                "Open Photo"
            },
            "term.open-file",
            found.rel.clone(),
        ),
    };
    let links = gio::Menu::new();
    let item = gio::MenuItem::new(Some(label), None);
    let target = (action == "term.open-url").then(|| address.to_variant());
    item.set_action_and_target_value(Some(action), target.as_ref());
    links.append_item(&item);
    let item = gio::MenuItem::new(Some("Copy Link Address"), None);
    item.set_action_and_target_value(Some("term.copy-link"), Some(&address.to_variant()));
    links.append_item(&item);
    menu.append_section(None, &links);
}

/// The menu's actions. A URL's and the copy take the URL or the path as their parameter, which a
/// detailed action name would have to quote.
fn actions(term: &Rc<Term>) -> gio::SimpleActionGroup {
    let group = gio::SimpleActionGroup::new();
    let text = Some(glib::VariantTy::STRING);
    add(&group, term, "copy", None, |term, _| term.copy());
    add(&group, term, "paste", None, |term, _| term.paste());
    add(&group, term, "open-url", text, |_, uri| launch(uri));
    add(&group, term, "open-file", None, |term, _| {
        let found = term.links.menu.borrow().clone();
        if let Some(found) = found {
            open(term, &found);
        }
    });
    add(&group, term, "copy-link", text, |term, address| {
        term.view.clipboard().set_text(address)
    });
    group
}

/// Add the action `name` to `group`, running `run` on `term` with its text parameter.
fn add(
    group: &gio::SimpleActionGroup,
    term: &Rc<Term>,
    name: &str,
    parameter: Option<&glib::VariantTy>,
    run: impl Fn(&Term, &str) + 'static,
) {
    let action = gio::SimpleAction::new(name, parameter);
    let weak = Rc::downgrade(term);
    action.connect_activate(move |_, value| {
        let text = value.and_then(|v| v.str()).unwrap_or_default();
        if let Some(term) = weak.upgrade() {
            run(&term, text);
        }
    });
    group.add_action(&action);
}

/// The URL at `(x, y)` whose scheme may be launched, an OSC 8 link before a printed one.
fn url_at(view: &vte4::Terminal, x: f64, y: f64) -> Option<String> {
    (view.check_hyperlink_at(x, y))
        .or_else(|| view.check_match_at(x, y).0)
        .map(|uri| uri.to_string())
        .filter(|uri| launchable(uri))
}

/// What the menu offers at `(x, y)`, kept for its item.
fn target_at(term: &Term, x: f64, y: f64) -> Option<Target> {
    if let Some(uri) = url_at(&term.view, x, y) {
        return Some(Target::Url(uri));
    }
    let found = file_at(term, x, y);
    term.links.menu.replace(found.clone());
    found.map(Target::File)
}

/// The pointer over `(x, y)`: the path there lit where it is the library's, and nothing else.
/// Its files are looked up off the main loop, which a slow disk such as sshfs would hold up, and
/// the answer lights the path only while the pointer is still on it, from the next motion on, as
/// VTE looks for what to light as the pointer moves.
fn hover(term: &Rc<Term>, x: f64, y: f64) {
    let texts = candidates(term, x, y);
    if *term.links.hovered.borrow() == texts {
        return;
    }
    if let Some(tag) = term.links.lit.take() {
        term.view.match_remove(tag);
    }
    term.links.hovered.replace(texts.clone());
    let Some(root) = term.library.clone().filter(|_| !texts.is_empty()) else {
        return;
    };
    let (dir, home, asked) = (term.dir(), glib::home_dir(), texts.clone());
    let weak = Rc::downgrade(term);
    glib::spawn_future_local(async move {
        let found = off_thread("terminal link", move || {
            (asked.into_iter()).find(|text| resolve(text, &dir, &root, &home).is_some())
        });
        let found = found.await.flatten();
        let Some(term) = weak.upgrade() else { return };
        if let Some(text) = found.filter(|_| *term.links.hovered.borrow() == texts) {
            light(&term, &text);
        }
    });
}

/// Light `text`, the path under the pointer, in place of any lit before, VTE lighting a match only
/// where the pointer is.
fn light(term: &Term, text: &str) {
    if let Some(tag) = term.links.lit.take() {
        term.view.match_remove(tag);
    }
    match vte4::Regex::for_match(&literal(text), PCRE2_MULTILINE) {
        Ok(regex) => {
            let tag = term.view.match_add_regex(&regex, 0);
            term.view.match_set_cursor_name(tag, "pointer");
            term.links.lit.set(Some(tag));
        }
        Err(e) => tracing::warn!("Cannot light {text}: {e}"),
    }
}

/// The library's folder or photo that the text at `(x, y)` names.
fn file_at(term: &Term, x: f64, y: f64) -> Option<Found> {
    let osc8 = (term.view.check_hyperlink_at(x, y))
        .and_then(|uri| glib::filename_from_uri(&uri).ok())
        .and_then(|(path, _)| path.to_str().map(str::to_string));
    let mut texts = candidates(term, x, y);
    texts.splice(0..0, osc8);
    texts.iter().find_map(|text| found(term, text))
}

/// What the path patterns match under `(x, y)`, the cell first, asked of VTE without being given
/// to it to light.
fn candidates(term: &Term, x: f64, y: f64) -> Vec<String> {
    let patterns = term.links.patterns.get_or_init(|| {
        [CELL, WORD]
            .iter()
            .filter_map(|p| vte4::Regex::for_match(p, PCRE2_MULTILINE).ok())
            .collect()
    });
    let mut texts = Vec::new();
    for pattern in patterns {
        let mut regexes = [pattern.to_glib_none().0];
        let mut found = std::ptr::null_mut();
        // SAFETY: one live regex in a one-long array and one slot for VTE to fill with a string it
        // hands over, or leave NULL. vte4's own `check_regex_simple_at` passes its `&[&Regex]` one
        // indirection too deep, and reads a NULL answer as strings.
        let found: Option<glib::GString> = unsafe {
            vte4::ffi::vte_terminal_check_regex_simple_at(
                term.view.to_glib_none().0,
                x,
                y,
                regexes.as_mut_ptr(),
                1,
                0,
                &mut found,
            );
            FromGlibPtrFull::from_glib_full(found)
        };
        texts.extend(found.map(|text| text.to_string()));
    }
    texts
}

/// The folder or photo of the library `text` names, from the shell's folder or the library root.
fn found(term: &Term, text: &str) -> Option<Found> {
    let root = term.library.as_deref()?;
    resolve(text, &term.dir(), root, &glib::home_dir())
}

/// The folder or photo of the library at `root` that `text` names: absolute, from `home` (`~/`),
/// or relative to `dir`, the shell's folder, or else to the root, as `colibri-cli` prints its
/// paths. Quotes round it, as `ls` puts round a name with spaces, are not part of it.
fn resolve(text: &str, dir: &Path, root: &Path, home: &Path) -> Option<Found> {
    let text = text.trim_matches(['\'', '"']);
    let tries = match text.strip_prefix("~/") {
        Some(rest) => vec![home.join(rest)],
        None if text.starts_with('/') => vec![PathBuf::from(text)],
        None => vec![dir.join(text), root.join(text)],
    };
    tries.into_iter().find_map(|path| {
        let path = path.canonicalize().ok()?;
        let rel = path.strip_prefix(root).ok()?.to_str()?.to_string();
        let meta = std::fs::metadata(&path).ok()?;
        let photo = meta.is_file() && Kind::of(&path).is_some();
        (meta.is_dir() || photo).then_some(Found {
            rel,
            dir: meta.is_dir(),
        })
    })
}

/// Show a folder in the grid, or open a photo in the loupe.
fn open(term: &Term, found: &Found) {
    let Some(window) = term.window.upgrade() else {
        return;
    };
    match found.dir {
        true => window.show_folder(&found.rel),
        false => open_photo(&window, &found.rel),
    }
}

/// Open the photo at `rel` in the loupe as `pick_photo` does, and where the grid's answer does
/// not list it yet, as a file the shell has just written before the watcher brings it in, once a
/// later answer lists it, waiting up to 5 s.
///
/// ponytail: looks at the grid's answer every 100 ms, as an answer that only puts the photo in a
/// closed stack leaves the grid's cells as they were and tells nothing.
fn open_photo(window: &Rc<Window>, rel: &str) {
    window.pick_photo(rel, true);
    let (weak, wanted, looks) = (Rc::downgrade(window), rel.to_string(), Cell::new(0));
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(window) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        looks.set(looks.get() + 1);
        if shows(&window, &wanted) {
            return glib::ControlFlow::Break;
        }
        if window.grid().and_then(|g| g.reveal(&wanted)).is_some() {
            window.pick_photo(&wanted, true);
            return glib::ControlFlow::Break;
        }
        match looks.get() < 50 {
            true => glib::ControlFlow::Continue,
            false => glib::ControlFlow::Break,
        }
    });
}

/// Whether the loupe is in front with the photo at `rel`.
fn shows(window: &Window, rel: &str) -> bool {
    let shown = window.loupe().and_then(|l| l.item());
    window.front() == Front::Loupe && shown.is_some_and(|i| i.rel() == rel)
}

/// The pattern that matches `text` alone, every ASCII mark escaped.
fn literal(text: &str) -> String {
    let mut pattern = String::new();
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(feature = "bench")]
impl Term {
    /// Open the folder or photo `text` names as its link's Ctrl+click does, answering whether it
    /// names one, for `COLIBRI_BENCH_SHELL`.
    pub fn open_text(&self, text: &str) -> bool {
        let found = found(self, text);
        if let Some(found) = &found {
            open(self, found);
        }
        found.is_some()
    }

    /// Whether the path under `(x, y)` is lit, for `COLIBRI_BENCH_SHELL`.
    pub fn lit_at(&self, x: f64, y: f64) -> bool {
        let (text, tag) = self.view.check_match_at(x, y);
        text.is_some() && self.links.lit.get() == Some(tag)
    }
}

/// Hand a URL to the desktop.
fn launch(uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, gio::AppLaunchContext::NONE) {
        tracing::warn!("Cannot open {uri}: {e}");
    }
}

/// Whether `uri` is one of the schemes a shell's output, which is untrusted, may launch.
fn launchable(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "mailto"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shell's output is untrusted, so this is the one that has to be a list.
    #[test]
    fn only_a_browser_or_a_mail_client_is_ever_launched() {
        assert!(launchable("https://example.org/x"));
        assert!(launchable("mailto:someone@example.org"));
        assert!(launchable("HTTPS://example.org"));
        assert!(!launchable("file:///etc/passwd"));
        assert!(!launchable("javascript:alert(1)"));
        assert!(!launchable("https:"));
    }

    /// Each match of `pattern` in `line`, bracketed as VTE would light it.
    fn matches(pattern: &str, line: &str) -> String {
        const GLOBAL: u32 = 0x0000_0100;
        let regex = vte4::Regex::for_match(pattern, PCRE2_MULTILINE).unwrap();
        regex.substitute(line, "[$0]", GLOBAL).unwrap().to_string()
    }

    /// A table's cells hold a path with spaces whole, and a path in a sentence is a word.
    #[test]
    fn paths_are_found_as_tables_and_tools_print_them() {
        assert_eq!(
            matches(
                CELL,
                "2025/2025-08 Alps/IMG_0102.CR3  2025-08-03  Canon EOS R5"
            ),
            "[2025/2025-08 Alps/IMG_0102.CR3]  [2025-08-03]  [Canon EOS R5]"
        );
        assert_eq!(
            matches(WORD, "saved /tmp/out/a.jpg, then"),
            "saved [/tmp/out/a.jpg], then"
        );
        assert_eq!(
            matches(WORD, "https://example.org/a.jpg"),
            "https://example.org/a.jpg"
        );
        assert_eq!(literal("a (1).jpg"), r"a \(1\)\.jpg");
    }

    /// A path names the library's folder or photo from the shell's folder, the root or home, and
    /// nothing outside the library or that is no photo.
    #[test]
    fn a_path_names_the_librarys_folders_and_photos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("lib");
        std::fs::create_dir_all(root.join("2025/a b")).unwrap();
        std::fs::write(root.join("2025/a b/x.jpg"), "").unwrap();
        std::fs::write(root.join("2025/a b/notes.txt"), "").unwrap();
        let home = root.parent().unwrap();
        let at = |text, dir: &Path| resolve(text, dir, &root, home);
        let photo = Some(Found {
            rel: "2025/a b/x.jpg".into(),
            dir: false,
        });
        assert_eq!(at("2025/a b/x.jpg", Path::new("/")), photo);
        assert_eq!(at("x.jpg", &root.join("2025/a b")), photo);
        assert_eq!(at("'a b'", &root.join("2025")).map(|f| f.dir), Some(true));
        assert_eq!(at("~/lib/2025/a b/x.jpg", Path::new("/")), photo);
        assert_eq!(at("2025/a b/notes.txt", &root), None);
        assert_eq!(at("..", &root), None);
    }
}
