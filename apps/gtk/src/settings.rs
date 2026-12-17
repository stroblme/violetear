//! Preferences, after accent's: an `AdwPreferencesDialog` each window builds once and presents
//! again, whose rows follow the config.

use crate::shell::Shell;
use adw::prelude::*;
use colibri_core::config::{Config, Theme};
use gtk::glib;
use std::cell::{Cell, RefCell};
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
        page.add(&slideshow_group(&rows));
        let library = Rc::default();
        page.add(&hidden_group(&rows, &library));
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
/// again, after accent's agent folders, and nothing while no library is open.
fn hidden_group(rows: &Rc<Rows>, library: &Rc<RefCell<Option<String>>>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title("Hidden Folders")
        .description(
            "Their photos are left out of the grid of every folder above them. A folder's menu in the Folders pane hides it",
        )
        .visible(false)
        .build();
    let shown: RefCell<Vec<adw::ActionRow>> = RefCell::default();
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
/// accounts and each library's hidden folders: they are the user's, not settings with a default.
fn reset_group(rows: &Rc<Rows>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let row = adw::ButtonRow::builder().title("Restore Defaults").build();
    // Added, as the builder's `css-classes` would replace the row's own.
    row.add_css_class("destructive-action");
    let rows = rows.clone();
    row.connect_activated(move |_| {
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
