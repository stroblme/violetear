//! Preferences, after accent's: an `AdwPreferencesDialog` each window builds once and presents
//! again, whose rows follow the config.

use crate::content;
use crate::shell::Shell;
use adw::prelude::*;
use colibri_core::config::{Config, Theme};
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

/// The theme choices, in the order the combo row lists them.
const THEMES: [(Theme, &str); 4] = [
    (Theme::System, "System"),
    (Theme::Light, "Light"),
    (Theme::Dark, "Dark"),
    (Theme::Solarized, "Solarized"),
];

/// The dialog, built ahead of its first opening, since building it as it opened held the main
/// thread before its animation could run (accent's `ACCENT_BENCH_SWITCHER=prefs`).
pub struct Preferences {
    dialog: adw::PreferencesDialog,
    rows: Rc<Rows>,
    /// The address of the library open in the window, whose hidden folders the dialog lists.
    library: Rc<RefCell<Option<String>>>,
}

impl Preferences {
    pub fn new(shell: &Rc<Shell>) -> Preferences {
        let dialog = adw::PreferencesDialog::builder()
            .title("Preferences")
            .build();
        let rows = Rc::new(Rows {
            shell: shell.clone(),
            quiet: Cell::new(false),
            setters: RefCell::default(),
        });
        let page = adw::PreferencesPage::new();
        page.add(&appearance_group(&rows));
        page.add(&culling_group(&rows));
        page.add(&content_group(&rows));
        page.add(&slideshow_group(&rows));
        let library = Rc::default();
        page.add(&hidden_group(&rows, &library));
        page.add(&cameras_group(&rows));
        page.add(&reset_group(&rows));
        dialog.add(&page);
        close_on_outside_press(dialog.upcast_ref());
        Preferences {
            dialog,
            rows,
            library,
        }
    }

    /// List the hidden folders of the library at `address`, or none while no library is open,
    /// from the next [`present`](Self::present) on.
    pub fn set_library(&self, address: Option<String>) {
        self.library.replace(address);
    }

    /// Show the dialog, its rows set to the config first: a value moved while it was shut, by a
    /// hand edit say, shows as it now is.
    pub fn present(&self, parent: &impl IsA<gtk::Widget>) {
        self.rows.refresh();
        self.dialog.present(Some(parent));
    }

    /// Set the rows to a config taken in from the file, writing nothing back.
    pub fn refresh(&self) {
        self.rows.refresh();
    }

    /// Hide the folders at `paths` as picking them with Add Folders… does, which
    /// `COLIBRI_BENCH_PREFS` cannot under Xvfb, answering one that is not a folder of the library.
    #[cfg(feature = "bench")]
    pub fn hide(&self, paths: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
        let root = self.library.borrow().clone()?;
        hide_picked(&self.rows, &root, paths)
    }

    /// The dialog, for `COLIBRI_BENCH_PREFS`.
    #[cfg(feature = "bench")]
    pub fn dialog(&self) -> &adw::PreferencesDialog {
        &self.dialog
    }
}

/// What the rows write to, and how each is set from the config again. A row reads its value as
/// it is built and follows the config from then on, so a value moved elsewhere changes only the
/// row showing it.
struct Rows {
    shell: Rc<Shell>,
    /// Set while the rows are set from the config, when what a row's handler would write is
    /// already there.
    quiet: Cell<bool>,
    /// What sets each row from the config, holding it weakly: its handlers hold these rows.
    setters: RefCell<Vec<Setter>>,
}

/// Sets a row from the config.
type Setter = Box<dyn Fn(&Config)>;

impl Rows {
    /// Change the config as a row asks, unless the row is being set from it.
    fn set(&self, change: impl FnOnce(&mut Config)) {
        if !self.quiet.get() {
            self.shell.update(change);
        }
    }

    /// Set `row` from the config through `show` at each [`refresh`](Self::refresh).
    fn follow<W: IsA<glib::Object>>(&self, row: &W, show: impl Fn(&W, &Config) + 'static) {
        let row = row.downgrade();
        self.setters.borrow_mut().push(Box::new(move |config| {
            if let Some(row) = row.upgrade() {
                show(&row, config);
            }
        }));
    }

    /// Set every row to what the config holds, writing nothing back. A row given the value it
    /// shows changes nothing, so only the rows whose value moved are drawn again.
    fn refresh(&self) {
        let config = self.shell.config.borrow().clone();
        self.quiet.set(true);
        for set in self.setters.borrow().iter() {
            set(&config);
        }
        self.quiet.set(false);
    }
}

fn appearance_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("Appearance").build();
    let config = rows.shell.config.borrow().clone();

    let names: Vec<&str> = THEMES.iter().map(|(_, name)| *name).collect();
    let theme = adw::ComboRow::builder()
        .title("Theme")
        .subtitle("Solarized follows system appearance")
        .model(&gtk::StringList::new(&names))
        .selected(theme_index(config.theme))
        .build();
    theme.connect_selected_notify({
        let rows = rows.clone();
        move |row| {
            if let Some((theme, _)) = THEMES.get(row.selected() as usize) {
                rows.set(|c| c.theme = *theme);
            }
        }
    });
    rows.follow(&theme, |row, c| row.set_selected(theme_index(c.theme)));
    group.add(&theme);

    let focus = adw::SwitchRow::builder()
        .title("Focus Mode")
        .subtitle("Fade toolbars and sidebar while browsing photos with the keyboard")
        .active(config.focus_mode)
        .build();
    focus.connect_active_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.focus_mode = row.is_active())
    });
    rows.follow(&focus, |row, c| row.set_active(c.focus_mode));
    group.add(&focus);
    group
}

fn culling_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("Culling").build();
    let advance = adw::SwitchRow::builder()
        .title("Auto Advance")
        .subtitle(
            "Show the next photo after rating, flagging or labelling one in the loupe, compare or survey",
        )
        .active(rows.shell.config.borrow().auto_advance)
        .build();
    advance.connect_active_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.auto_advance = row.is_active())
    });
    rows.follow(&advance, |row, c| row.set_active(c.auto_advance));
    group.add(&advance);
    let stacks = adw::SwitchRow::builder()
        .title("Delete Whole Stacks")
        .subtitle("Move every photo of a closed stack to the Trash with its top")
        .active(rows.shell.config.borrow().trash_stacks)
        .build();
    stacks.connect_active_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.trash_stacks = row.is_active())
    });
    rows.follow(&stacks, |row, c| row.set_active(c.trash_stacks));
    group.add(&stacks);
    let partners = adw::SwitchRow::builder()
        .title("Edit RAW+JPEG Partners Together")
        .subtitle("Rate, flag, label and tag a photo’s partners with it in the duplicates and quality tabs")
        .active(rows.shell.config.borrow().cull_partners)
        .build();
    partners.connect_active_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.cull_partners = row.is_active())
    });
    rows.follow(&partners, |row, c| row.set_active(c.cull_partners));
    group.add(&partners);
    let autoplay = adw::SwitchRow::builder()
        .title("Play Videos Automatically")
        .subtitle("Start a video muted as the loupe shows it, until one is unmuted")
        .active(rows.shell.config.borrow().autoplay_videos)
        .build();
    autoplay.connect_active_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.autoplay_videos = row.is_active())
    });
    rows.follow(&autoplay, |row, c| row.set_active(c.autoplay_videos));
    group.add(&autoplay);
    group
}

/// Search by Content, whose switch downloads the model it takes and shows on meanwhile
/// (`content.rs`), so it follows more than the config.
fn content_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Search by Content")
        .build();
    let row = adw::SwitchRow::builder()
        .title("Search by Content")
        .subtitle(format!(
            "Find photos by what they show with a {} model, downloaded once, while the photos stay on this computer",
            content::size()
        ))
        .active(rows.shell.fetching.shows_on(&rows.shell.config.borrow()))
        .build();
    let weak = Rc::downgrade(rows);
    row.connect_active_notify({
        let rows = rows.clone();
        move |row| {
            if rows.quiet.get() {
                return;
            }
            match row.is_active() {
                true => {
                    if let Some(window) = rows.shell.front() {
                        content::switch_on(&window);
                    }
                }
                false => content::switch_off(&rows.shell),
            }
        }
    });
    rows.follow(&row, move |row, config| {
        if let Some(rows) = weak.upgrade() {
            row.set_active(rows.shell.fetching.shows_on(config));
        }
    });
    group.add(&row);
    group
}

fn slideshow_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("Slideshow").build();
    let interval = adw::SpinRow::builder()
        .title("Interval")
        .subtitle("Seconds each photo shows")
        .adjustment(&gtk::Adjustment::new(
            rows.shell.config.borrow().slideshow_interval_s,
            1.0,
            60.0,
            1.0,
            5.0,
            0.0,
        ))
        .build();
    interval.connect_value_notify({
        let rows = rows.clone();
        move |row| rows.set(|c| c.slideshow_interval_s = row.value())
    });
    rows.follow(&interval, |row, c| row.set_value(c.slideshow_interval_s));
    group.add(&interval);
    group
}

/// The library's folders hidden from the grid, a row each with a button showing it in the grid
/// again, after accent's agent folders, then Add Folders… for a library here, and nothing while no
/// library is open.
fn hidden_group(rows: &Rc<Rows>, library: &Rc<RefCell<Option<String>>>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Hidden Folders")
        .description(
            "Their photos are left out of the grid of every folder above them. A folder's menu in the Folders pane hides it",
        )
        .visible(false)
        .build();
    let shown: RefCell<Vec<gtk::Widget>> = RefCell::default();
    let (weak, library) = (Rc::downgrade(rows), library.clone());
    rows.follow(&group, move |group, config| {
        for row in shown.take() {
            group.remove(&row);
        }
        let address = library.borrow().clone();
        group.set_visible(address.is_some());
        let Some(address) = address else {
            return;
        };
        for rel in config.hidden(&address) {
            let row = adw::ActionRow::builder()
                .title(rel)
                .use_markup(false)
                .build();
            let show = gtk::Button::builder()
                .icon_name("list-remove-symbolic")
                .tooltip_text("Show in Grid")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (weak, address, rel) = (weak.clone(), address.clone(), rel.clone());
            show.connect_clicked(move |_| {
                if let Some(rows) = weak.upgrade() {
                    rows.set(|c| c.set_hidden(&address, &rel, false));
                    rows.refresh();
                }
            });
            row.add_suffix(&show);
            group.add(&row);
            shown.borrow_mut().push(row.upcast());
        }
        // A library elsewhere has no folders this machine's chooser can browse.
        if Path::new(&address).is_absolute() {
            let add = adw::ButtonRow::builder()
                .title("Add Folders…")
                .start_icon_name("list-add-symbolic")
                .build();
            let (weak, address) = (weak.clone(), address.clone());
            add.connect_activated(move |add| {
                if let Some(rows) = weak.upgrade() {
                    pick_hidden(add, &rows, &address);
                }
            });
            group.add(&add);
            shown.borrow_mut().push(add.upcast());
        }
    });
    group
}

/// Hide the folders picked in the folder chooser, opened at the library root, as a folder's menu
/// in the Folders pane hides one, and say so of a pick outside the library, as accent's
/// Preferences adds an agent's folders.
fn pick_hidden(add: &adw::ButtonRow, rows: &Rc<Rows>, root: &str) {
    let chooser = gtk::FileDialog::builder()
        .title("Hide Folders")
        .initial_folder(&gio::File::for_path(root))
        .build();
    let window = add.root().and_downcast::<gtk::Window>();
    let dialog = add.ancestor(adw::PreferencesDialog::static_type());
    let dialog = dialog.and_downcast::<adw::PreferencesDialog>();
    let (rows, root, dialog) = (
        Rc::downgrade(rows),
        root.to_string(),
        dialog.map(|d| d.downgrade()),
    );
    chooser.select_multiple_folders(window.as_ref(), gio::Cancellable::NONE, move |picked| {
        let (Ok(picked), Some(rows)) = (picked, rows.upgrade()) else {
            return;
        };
        let paths: Vec<_> = (picked.iter::<gio::File>().flatten())
            .filter_map(|f| f.path())
            .collect();
        let outside = hide_picked(&rows, &root, &paths);
        if let (Some(dialog), Some(path)) = (dialog.and_then(|d| d.upgrade()), outside) {
            let says = format!("{} is not a folder inside this library", path.display());
            dialog.add_toast(adw::Toast::new(&says));
        }
    });
}

/// Hide the folders at `paths` of the library at `root`, answering one that is not a folder of
/// it.
fn hide_picked(
    rows: &Rows,
    root: &str,
    paths: &[std::path::PathBuf],
) -> Option<std::path::PathBuf> {
    let mut outside = None;
    for path in paths {
        match library_folder(Path::new(root), path) {
            Some(rel) => rows.set(|c| c.set_hidden(root, &rel, true)),
            None => outside = Some(path.clone()),
        }
    }
    rows.refresh();
    outside
}

/// `picked` as a folder of the library at `root`, relative to it as the Folders pane names it,
/// `None` for the root itself or a place outside it. A pick through a link to the root, as the
/// chooser may give, is taken relative to where the link leads.
fn library_folder(root: &Path, picked: &Path) -> Option<String> {
    let rel = match picked.strip_prefix(root) {
        Ok(rel) => rel.to_path_buf(),
        Err(_) => {
            let real = picked.canonicalize().ok()?;
            real.strip_prefix(root.canonicalize().ok()?)
                .ok()?
                .to_path_buf()
        }
    };
    let rel = rel.to_str()?;
    (!rel.is_empty() && picked.is_dir()).then(|| rel.to_string())
}

/// The cameras logged in to over Wi-Fi, a row each with a button that removes it, forgetting its
/// key and its password in the keyring too, as removing a Nextcloud account forgets its app
/// password, and nothing while none is remembered.
fn cameras_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Cameras")
        .description(
            "Logged in to by Connect over Wi-Fi…, their keys trusted and, where Remember was on, their passwords in the keyring",
        )
        .visible(false)
        .build();
    let shown: RefCell<Vec<adw::ActionRow>> = RefCell::default();
    let weak = Rc::downgrade(rows);
    rows.follow(&group, move |group, config| {
        for row in shown.take() {
            group.remove(&row);
        }
        group.set_visible(!config.cameras.is_empty());
        for camera in &config.cameras {
            let row = adw::ActionRow::builder()
                .title(&camera.address)
                .subtitle(format!("{} · {}", camera.user, camera.fingerprint))
                .use_markup(false)
                .build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (weak, camera) = (weak.clone(), camera.clone());
            remove.connect_clicked(move |remove| {
                let Some(rows) = weak.upgrade() else {
                    return;
                };
                let dialog = remove.ancestor(adw::PreferencesDialog::static_type());
                let forgetting = crate::camera::wifi::forget(&rows.shell, &camera);
                rows.refresh();
                glib::spawn_future_local(async move {
                    let dialog = dialog.and_downcast::<adw::PreferencesDialog>();
                    if let (Err(e), Some(dialog)) = (forgetting.await, dialog) {
                        let said = format!("Cannot forget the camera: {e}");
                        dialog.add_toast(adw::Toast::new(&said));
                    }
                });
            });
            row.add_suffix(&remove);
            group.add(&row);
            shown.borrow_mut().push(row);
        }
    });
    group
}

/// Where `theme` sits in [`THEMES`].
fn theme_index(theme: Theme) -> u32 {
    THEMES.iter().position(|(t, _)| *t == theme).unwrap_or(0) as u32
}

/// Restore Defaults, which keeps the recent libraries, the one reopened at startup, the smart
/// albums, the presets, the export presets, the last import's template and mode, the Nextcloud
/// accounts, the cameras remembered and each library's hidden folders: they are the user's, not
/// settings with a default.
fn reset_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let row = adw::ButtonRow::builder().title("Restore Defaults").build();
    // Added, as the builder's `css-classes` would replace the row's own.
    row.add_css_class("destructive-action");
    let rows = rows.clone();
    row.connect_activated(move |_| {
        // A download under way too, which would turn it on once it is done.
        content::switch_off(&rows.shell);
        rows.set(|c| {
            *c = Config {
                recent_libraries: std::mem::take(&mut c.recent_libraries),
                last_library: c.last_library.take(),
                smart_albums: std::mem::take(&mut c.smart_albums),
                presets: std::mem::take(&mut c.presets),
                export_presets: std::mem::take(&mut c.export_presets),
                import_template: std::mem::take(&mut c.import_template),
                import_move: c.import_move,
                nextcloud: std::mem::take(&mut c.nextcloud),
                cameras: std::mem::take(&mut c.cameras),
                libraries: std::mem::take(&mut c.libraries),
                ..Config::default()
            }
        });
        rows.refresh();
    });
    group.add(&row);
    group
}

/// Close `dialog` on a primary press outside it, as Escape does. libadwaita does so only for a
/// bottom sheet, so a capture gesture of the dialog's claims the press before the dimming does.
/// A press in a popover comes from another surface and is left alone (accent's `dialogs`).
pub(crate) fn close_on_outside_press(dialog: &adw::Dialog) {
    let gesture = gtk::GestureClick::new();
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    gesture.connect_pressed(|gesture, _, x, y| {
        let Some(dialog) = gesture.widget().and_downcast::<adw::Dialog>() else {
            return;
        };
        let own_surface = gesture
            .current_event()
            .and_then(|event| event.surface())
            .is_some_and(|surface| Some(surface) == dialog.native().and_then(|n| n.surface()));
        let outside = own_surface
            && dialog
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .zip(dialog.child())
                .is_some_and(|(hit, child)| hit != child && !hit.is_ancestor(&child));
        if !outside {
            gesture.set_state(gtk::EventSequenceState::Denied);
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        dialog.close();
    });
    dialog.add_controller(gesture);
}

#[cfg(test)]
mod tests {
    use super::library_folder;

    /// A pick names a folder of the library as the Folders pane does, never the root or a place
    /// outside it.
    #[test]
    fn a_pick_is_a_folder_of_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir_all(root.join("2025/Alps")).unwrap();
        std::fs::create_dir_all(dir.path().join("elsewhere")).unwrap();
        let folder = |picked: &std::path::Path| library_folder(&root, picked);
        assert_eq!(
            folder(&root.join("2025/Alps")).as_deref(),
            Some("2025/Alps")
        );
        assert_eq!(folder(&root), None, "the root");
        assert_eq!(folder(&dir.path().join("elsewhere")), None);
        assert_eq!(folder(&root.join("2025/none")), None, "no folder there");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert_eq!(
            folder(&link.join("2025")).as_deref(),
            Some("2025"),
            "through a link to the root"
        );
    }
}
