//! Where an import comes from: the cards and cameras mounted, each one mounted while colibri runs
//! offered in a toast, and the folders chosen.
//!
//! A card is a mount with a `DCIM` folder, and a camera one that gvfs mounts through gphoto2,
//! read through its FUSE path. Each is looked at on a worker, as a camera may be slow to answer.
//! A Sony camera in PC Remote mode holds nothing to import, so its toast opens the Camera tab. It
//! comes as udev tells of the camera or gvfs mounts it, whichever is first, and once.

use super::open_on;
use crate::toasts::Toast;
use crate::window::Window;
use crate::work::off_thread;
use adw::prelude::*;
use colibri_camera::{Found, Plugged};
use gtk::{gio, glib};
use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

thread_local! {
    /// GIO's volume monitor, which lives only while it is held, so the process holds it.
    static MOUNTS: OnceCell<gio::VolumeMonitor> = const { OnceCell::new() };
}

/// The device nodes of the cameras plugged in whose toast was raised.
type Told = Rc<RefCell<HashSet<String>>>;

/// How often it is looked whether gvfs mounted a camera plugged in, and how many times.
const LOOK: Duration = Duration::from_millis(200);
const LOOKS: u32 = 15;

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
        let told = Told::default();
        watch_cameras(weak.clone(), told.clone());
        mounts().connect_mount_added(move |_, mount| {
            if let (Some(window), Some(found)) = (weak.upgrade(), candidate(mount)) {
                // The device node gvfs names a camera's mount by.
                let device = mount.volume().and_then(|v| v.identifier("unix-device"));
                offer(&window, found, device.map(String::from), told.clone());
            }
        });
    });
}

/// Offer the Camera tab in `window` for each camera in PC Remote mode that udev tells of from now
/// on, where gvfs mounts none as well.
fn watch_cameras(window: Weak<Window>, told: Told) {
    let mut plugged = match Plugged::watch() {
        Ok(plugged) => plugged,
        Err(e) => return tracing::warn!("cannot hear of cameras plugged in: {e}"),
    };
    glib::spawn_future_local(async move {
        while let Some(device) = plugged.next().await {
            // Opening the camera lets go of gvfs's mount of it, but one still on its way would hold
            // it.
            for _ in 0..LOOKS {
                if crate::camera::mount_of(&device).is_some() {
                    break;
                }
                glib::timeout_future(LOOK).await;
            }
            let found = off_thread("cameras", move || remote(&device)).await;
            let Some(window) = window.upgrade() else {
                return;
            };
            if let Some(camera) = found.flatten() {
                offer_camera(&window, &camera.name, &camera.device(), &told);
            }
        }
    });
}

/// Look at `found`, a mount just added of the USB `device`, on a worker, and offer it where it is
/// a source, or the Camera tab for a camera in PC Remote mode.
fn offer(window: &Rc<Window>, found: Candidate, device: Option<String>, told: Told) {
    let weak = Rc::downgrade(window);
    glib::spawn_future_local(async move {
        let camera = found.kind == Kind::Camera;
        let found = off_thread("mounts", move || {
            let remote = device.filter(|device| camera && remote(device).is_some());
            (probe(vec![found]), remote)
        })
        .await;
        let (source, remote) = match found {
            Some((found, remote)) => (found.into_iter().next(), remote),
            None => (None, None),
        };
        let (Some(window), Some(source)) = (weak.upgrade(), source) else {
            return;
        };
        if let Some(device) = remote {
            return offer_camera(&window, &source.name, &device, &told);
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

/// The camera at the USB `device` where it is a Sony in PC Remote mode, told by its product id.
fn remote(device: &str) -> Option<Found> {
    let found = colibri_camera::find().unwrap_or_default();
    (found.into_iter()).find(|camera| camera.remote && camera.device() == device)
}

/// Whether the camera at `device` was not `told` of yet, which it is from now on until it is
/// unplugged and its node goes.
fn first(told: &Told, device: &str) -> bool {
    let mut told = told.borrow_mut();
    told.retain(|device| Path::new(device).exists());
    told.insert(device.to_string())
}

/// Offer the Camera tab for the camera `name` at `device` in a toast, once and for a library here,
/// as its shots land in a folder of it.
fn offer_camera(window: &Rc<Window>, name: &str, device: &str, told: &Told) {
    if window.library().is_none_or(|l| l.local().is_none()) || !first(told, device) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_is_told_of_once_until_it_is_unplugged() {
        let bus = tempfile::tempdir().unwrap();
        let [one, two] = ["004", "005"].map(|node| bus.path().join(node));
        let told = Told::default();
        let first = |node: &Path| first(&told, node.to_str().unwrap());
        std::fs::write(&one, "").unwrap();
        std::fs::write(&two, "").unwrap();
        assert!(first(&one) && first(&two));
        assert!(!first(&one) && !first(&two));
        std::fs::remove_file(&one).unwrap();
        assert!(!first(&two), "the other's unplugging counted for it");
        std::fs::write(&one, "").unwrap();
        assert!(first(&one));
    }
}
