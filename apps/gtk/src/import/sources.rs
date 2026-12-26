//! Where an import comes from: the cards and cameras mounted, each one mounted while colibri runs
//! offered in a toast, and the folders chosen.
//!
//! A card is a mount with a `DCIM` folder, and a camera one that gvfs mounts through gphoto2,
//! read through its FUSE path. Each is looked at on a worker, as a camera may be slow to answer.
//! A Sony camera in PC Remote mode holds nothing to import, so its toast opens the Camera tab.

use super::open_on;
use crate::toasts::Toast;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::OnceCell;
use std::path::PathBuf;
use std::rc::Rc;

thread_local! {
    /// GIO's volume monitor, which lives only while it is held, so the process holds it.
    static MOUNTS: OnceCell<gio::VolumeMonitor> = const { OnceCell::new() };
}

/// GIO's volume monitor, which tells of the mounts that come and go.
pub(crate) fn mounts() -> gio::VolumeMonitor {
    MOUNTS.with(|m| m.get_or_init(gio::VolumeMonitor::get).clone())
}

/// A place a dialog may import from, before it is looked at.
pub(super) struct Candidate {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A mount, a source where it holds a `DCIM` folder.
    Card,
    /// A gphoto2 mount, imported whole.
    Camera,
    /// A folder chosen, its `DCIM` taken where it is a card's root.
    Folder,
}

/// A place the dialog imports from: a card's `DCIM`, a camera or a folder.
#[derive(Clone)]
pub(super) struct Source {
    pub name: String,
    pub path: PathBuf,
}

/// The cards and cameras mounted now, not looked at yet.
pub(super) fn mounted() -> Vec<Candidate> {
    mounts().mounts().iter().filter_map(candidate).collect()
}

/// Offer an import in a toast whenever a card or a camera is mounted while a library is open, or
/// list it in the dialog open. On idle after the window opens, since GIO asks gvfs's volume
/// monitors over D-Bus as it starts one.
pub fn watch(window: &Rc<Window>) {
    let weak = Rc::downgrade(window);
    glib::idle_add_local_once(move || {
        mounts().connect_mount_added(move |_, mount| {
            if let (Some(window), Some(found)) = (weak.upgrade(), candidate(mount)) {
                // The device node gvfs names a camera's mount by.
                let device = mount.volume().and_then(|v| v.identifier("unix-device"));
                offer(&window, found, device.map(String::from));
            }
        });
    });
}

/// Look at `found`, a mount just added of the USB `device`, on a worker, and offer it where it is
/// a source, or the Camera tab for a camera in PC Remote mode.
fn offer(window: &Rc<Window>, found: Candidate, device: Option<String>) {
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let camera = found.kind == Kind::Camera;
        let found = off_thread("mounts", move || {
            let remote = camera && device.is_some_and(|device| remote(&device));
            (probe(vec![found]), remote)
        })
        .await;
        let (source, remote) = match found {
            Some((found, remote)) => (found.into_iter().next(), remote),
            None => (None, false),
        };
        let (Some(window), Some(source)) = (weak.upgrade(), source) else {
            return;
        };
        if remote {
            return offer_camera(&window, &source.name);
        }
        let open = window.importing.borrow().clone();
        if let Some(import) = open {
            return import.put(vec![source], false);
        }
        // A card goes into a folder here, never into a library elsewhere.
        if window.library().is_none_or(|l| l.local().is_none()) {
            return;
        }
        let weak = Rc::downgrade(&window);
        let said = format!("{} is connected", source.name);
        let toast = Toast::new(&said).button("_Import…", move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let Source { name, path } = source.clone();
            let kind = Kind::Folder;
            open_on(&window, Some(Candidate { name, path, kind }));
        });
        window.toasts.add(toast);
    });
}

/// Whether the camera at the USB `device` is a Sony in PC Remote mode, told by its product id.
fn remote(device: &str) -> bool {
    let found = colibri_camera::find().unwrap_or_default();
    found
        .iter()
        .any(|camera| camera.remote && camera.device() == device)
}

/// Offer the Camera tab for the camera `name` in a toast, for a library here, as its shots land
/// in a folder of it.
fn offer_camera(window: &Rc<Window>, name: &str) {
    if window.library().is_none_or(|l| l.local().is_none()) {
        return;
    }
    let weak = Rc::downgrade(window);
    let toast = Toast::new(&format!("{name} is connected")).button("_Open Camera", move || {
        if let Some(window) = weak.upgrade() {
            crate::camera::open(&window);
        }
    });
    window.toasts.add(toast);
}

/// `mount` as a place to import from, a camera where gphoto2 mounts it. One with no local path,
/// as a camera has without gvfs's FUSE daemon, cannot be read.
fn candidate(mount: &gio::Mount) -> Option<Candidate> {
    let root = mount.root();
    let kind = match root.uri_scheme().as_deref() {
        Some("gphoto2") => Kind::Camera,
        _ => Kind::Card,
    };
    Some(Candidate {
        name: mount.name().to_string(),
        path: root.path()?,
        kind,
    })
}

/// The sources among `candidates`, looked at on the disk, which a camera may be slow to answer.
pub(super) fn probe(candidates: Vec<Candidate>) -> Vec<Source> {
    (candidates.into_iter())
        .filter_map(|Candidate { name, path, kind }| {
            let dcim = path.join("DCIM");
            let path = match kind {
                Kind::Camera => path,
                _ if dcim.is_dir() => dcim,
                Kind::Card => return None,
                Kind::Folder => path,
            };
            Some(Source { name, path })
        })
        .collect()
}
