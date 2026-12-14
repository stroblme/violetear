//! The Folders pane: the library's folders as a tree under a root row named after the library,
//! after accent's Files tree. Picking a folder shows its photos, and those of the folders below
//! it, in the grid.
//!
//! Each folder's children are a `gio::ListStore` of their own, spliced as the folders change, so a
//! row that stays keeps its expansion and its selection. A row's menu, by a right click, the Menu
//! key or Shift+F10, opens a terminal in its folder.

use crate::grid::changed_span;
use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

pub struct Folders {
    /// The pane: the tree, or a status page while no library is open.
    pub root: gtk::Stack,
    view: gtk::ListView,
    state: Rc<State>,
    window: Rc<RefCell<Weak<Window>>>,
}

/// What the rows are made from, shared with the factory.
#[derive(Default)]
struct State {
    /// The library's name, the root row's label.
    name: RefCell<String>,
    /// Each folder's children, by the folder's path, as the rows show them.
    children: RefCell<HashMap<String, Vec<String>>>,
    /// The store of each folder's children the tree has asked for.
    stores: RefCell<HashMap<String, gio::ListStore>>,
    /// The menu of the row selected, which the Menu key and Shift+F10 open.
    menu: RefCell<glib::WeakRef<gtk::PopoverMenu>>,
}

impl State {
    /// The children of the folder `rel` as the tree lists them, made at its first asking.
    fn store(&self, rel: &str) -> gio::ListStore {
        let mut stores = self.stores.borrow_mut();
        let store = stores.entry(rel.to_string()).or_insert_with(|| {
            let store = gio::ListStore::new::<gtk::StringObject>();
            for child in self.children.borrow().get(rel).into_iter().flatten() {
                store.append(&gtk::StringObject::new(child));
            }
            store
        });
        store.clone()
    }
}

impl Folders {
    pub fn new() -> Folders {
        let state = Rc::new(State::default());
        let view = gtk::ListView::builder()
            .factory(&factory(&state))
            .css_classes(["navigation-sidebar"])
            .build();
        let none = adw::StatusPage::builder()
            .icon_name("folder-symbolic")
            .title("No Folder Open")
            .description("The folders of the library you open are listed here")
            .build();
        none.add_css_class("compact");
        let root = gtk::Stack::new();
        root.add_named(&none, Some("none"));
        root.add_named(
            &gtk::ScrolledWindow::builder()
                .child(&view)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .build(),
            Some("tree"),
        );
        let keys = gtk::EventControllerKey::new();
        let menu_of = state.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let asked = key == gdk::Key::Menu
                || (key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK));
            match asked.then(|| menu_of.menu.borrow().upgrade()).flatten() {
                Some(menu) => {
                    menu.set_pointing_to(None);
                    menu.popup();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        view.add_controller(keys);
        // Enter on a folder hands the keyboard to its photos.
        let window: Rc<RefCell<Weak<Window>>> = Rc::default();
        let weak = window.clone();
        view.connect_activate(move |_, _| {
            if let Some(grid) = weak.borrow().upgrade().and_then(|w| w.grid()) {
                grid.view.grab_focus();
            }
        });
        Folders {
            root,
            view,
            state,
            window,
        }
    }

    /// List the library named `name` afresh, its root row picked and open, each pick showing its
    /// folder through `window`.
    pub fn open(&self, window: &Rc<Window>, name: &str) {
        self.window.replace(Rc::downgrade(window));
        self.state.name.replace(name.to_string());
        self.state.children.borrow_mut().clear();
        self.state.stores.borrow_mut().clear();
        let top = gio::ListStore::new::<gtk::StringObject>();
        top.append(&gtk::StringObject::new(""));
        let state = self.state.clone();
        let model = gtk::TreeListModel::new(top, false, false, move |item| {
            let rel = item.downcast_ref::<gtk::StringObject>()?.string();
            Some(state.store(&rel).upcast())
        });
        if let Some(root) = model.row(0) {
            root.set_expanded(true);
        }
        let selection = gtk::SingleSelection::new(Some(model));
        let weak = Rc::downgrade(window);
        selection.connect_selected_item_notify(move |selection| {
            if let (Some(window), Some(rel)) = (weak.upgrade(), rel_of(selection.selected_item())) {
                window.show_folder(&rel);
            }
        });
        self.view.set_model(Some(&selection));
        self.root.set_visible_child_name("tree");
    }

    /// Pick the root row, as a search of the whole library does.
    pub fn pick_root(&self) {
        if let Some(selection) = self.view.model().and_downcast::<gtk::SingleSelection>() {
            selection.set_selected(0);
        }
    }

    /// Show `folders`, the library's every folder sorted by path, changing only the rows of the
    /// folders that came or went.
    pub fn set(&self, folders: &[String]) {
        let mut next: HashMap<String, Vec<String>> = HashMap::new();
        for rel in folders.iter().filter(|rel| !rel.is_empty()) {
            let parent = rel.rsplit_once('/').map_or("", |(parent, _)| parent);
            next.entry(parent.to_string())
                .or_default()
                .push(rel.clone());
        }
        let old = self.state.children.replace(next);
        let new = self.state.children.borrow();
        let stores = self.state.stores.borrow().clone();
        for (parent, store) in stores {
            let (was, now) = (listed(&old, &parent), listed(&new, &parent));
            if let Some((at, removed, added)) = changed_span(was, now) {
                let rows: Vec<gtk::StringObject> = (now[at..at + added].iter())
                    .map(|rel| gtk::StringObject::new(rel))
                    .collect();
                store.splice(at as u32, removed as u32, &rows);
            }
        }
    }
}

/// The children `children` holds for `parent`, none where it holds no entry.
fn listed<'a>(children: &'a HashMap<String, Vec<String>>, parent: &str) -> &'a [String] {
    children.get(parent).map_or(&[], Vec::as_slice)
}

/// The folder a tree row stands for.
fn rel_of(row: Option<glib::Object>) -> Option<String> {
    let row = row.and_downcast::<gtk::TreeListRow>()?;
    Some(
        row.item()
            .and_downcast::<gtk::StringObject>()?
            .string()
            .into(),
    )
}

/// The rows' factory: a folder's icon and name in an expander whose arrow shows only while the
/// folder has folders in it, followed through the store of its children.
fn factory(state: &Rc<State>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let state = state.clone();
    factory.connect_setup(move |_, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let icon = gtk::Image::new();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_hexpand(true);
        row.append(&icon);
        row.append(&label);
        let menu = gio::Menu::new();
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.set_parent(&row);
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        click.connect_pressed(glib::clone!(
            #[weak]
            popover,
            move |_, _, x, y| {
                let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                popover.set_pointing_to(Some(&at));
                popover.popup();
            }
        ));
        row.add_controller(click);
        let selected = state.clone();
        list_item.connect_selected_notify(glib::clone!(
            #[weak]
            popover,
            move |list_item| {
                // A row recycled for a folder not selected lets go, so the keys never open the
                // menu of a folder scrolled away.
                let mine = selected.menu.borrow().upgrade().as_ref() == Some(&popover);
                if list_item.is_selected() {
                    selected.menu.replace(popover.downgrade());
                } else if mine {
                    selected.menu.replace(glib::WeakRef::new());
                }
            }
        ));
        let expander = gtk::TreeExpander::builder().child(&row).build();
        list_item.set_child(Some(&expander));
        let followed: RefCell<Option<(gio::ListStore, glib::SignalHandlerId)>> = RefCell::default();
        let state = state.clone();
        list_item.connect_item_notify(move |list_item| {
            if let Some((store, handler)) = followed.take() {
                store.disconnect(handler);
            }
            let row = list_item.item().and_downcast::<gtk::TreeListRow>();
            expander.set_list_row(row.as_ref());
            let Some(rel) = rel_of(row.map(|r| r.upcast())) else {
                return;
            };
            let name = match rel.rsplit_once('/') {
                _ if rel.is_empty() => state.name.borrow().clone(),
                Some((_, name)) => name.to_string(),
                None => rel.clone(),
            };
            label.set_label(&name);
            menu.remove_all();
            let open = gio::MenuItem::new(Some("Open in Terminal"), None);
            open.set_action_and_target_value(Some("win.terminal-here"), Some(&rel.to_variant()));
            menu.append_item(&open);
            icon.set_icon_name(Some(match rel.is_empty() {
                true => "folder-pictures-symbolic",
                false => "folder-symbolic",
            }));
            let store = state.store(&rel);
            expander.set_hide_expander(store.n_items() == 0);
            let weak = expander.downgrade();
            let handler = store.connect_items_changed(move |store, _, _, _| {
                if let Some(expander) = weak.upgrade() {
                    expander.set_hide_expander(store.n_items() == 0);
                }
            });
            followed.replace(Some((store, handler)));
        });
    });
    factory
}
