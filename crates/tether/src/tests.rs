use super::*;
use colibri_camera::ftp::upload;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Mutex;

/// Its EXIF says 2025-08-03 06:43:56.
const PHOTO: &[u8] = include_bytes!("../../core/tests/fixtures/IMG_0104.JPG");
const RAW: &[u8] = &[0x49; 3000];
const PASSWORD: &str = "k3m9xq2p7w";

/// The names of the files in `folder`, the hidden ones too.
fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    let mut names: Vec<String> = entries
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A receiver for `folder` with where a camera reaches it.
fn receiver(folder: &Path) -> (Receiver, SocketAddr) {
    let receiver = Receiver::start(0, PASSWORD, photo, folder).unwrap();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, receiver.port));
    (receiver, addr)
}

/// Send `files` to `addr`, each of which it has to receive.
fn send(addr: SocketAddr, files: &[(&str, &[u8])]) {
    let ended = upload(addr, PASSWORD, files, Duration::ZERO).unwrap();
    assert!(ended.iter().all(|e| e.starts_with("226")), "{ended:?}");
}

/// Land what `receiver` holds in `folder` by `template` as its switch goes off, and answer what it
/// told.
fn finish(receiver: Receiver, folder: &Path, template: &str) -> Vec<News> {
    let told = Mutex::new(Vec::new());
    let (_, asked) = mpsc::channel();
    let say = |news| lock(&told).push(news);
    take(receiver, folder.to_path_buf(), template, &asked, &say);
    told.into_inner().unwrap()
}

#[test]
fn a_pair_received_as_the_app_ended_lands_at_the_receivers_next_start() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path();
    let (first, addr) = receiver(folder);
    send(addr, &[("DSC00001.JPG", PHOTO), ("DSC00001.ARW", RAW)]);
    drop(first);
    let left = names(folder);
    assert!(left.len() == 2 && left.iter().all(|name| name.starts_with('.')));

    let (next, _) = receiver(folder);
    finish(next, folder, "{year}_{name}");
    assert_eq!(names(folder), ["2025_DSC00001.ARW", "2025_DSC00001.JPG"]);
    let landed = |name: &str| std::fs::read(folder.join(name)).unwrap();
    assert!(landed("2025_DSC00001.JPG") == PHOTO && landed("2025_DSC00001.ARW") == RAW);
}
