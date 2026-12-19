//! What deleting photos takes from the library: each photo with its own sidecar and a RAW's
//! Lightroom sidecar, and with a closed stack's top the rest of its stack where whole stacks go.
//! Moving them to the Trash is the desktop's (`gio`), so this names them, and deletes them for
//! good only on a host, whose server has no trash.

use crate::stack::Stack;
use crate::{Error, Result, sidecar};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The photos deleting `chosen` takes: each one, and with `whole` the rest of the stack it heads
/// among `closed`, the stacks shown as their top alone, each photo once.
pub fn photos(chosen: &[String], closed: &[Stack], whole: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut photos = Vec::new();
    for rel in chosen {
        let stack = closed.iter().find(|s| whole && s.top().rel == *rel);
        let rels = match stack {
            Some(stack) => stack.photos.iter().map(|p| p.rel.clone()).collect(),
            None => vec![rel.clone()],
        };
        photos.extend(rels.into_iter().filter(|rel| seen.insert(rel.clone())));
    }
    photos
}

/// The files deleting the photos at `rels` takes from the library at `root`: each photo, then its
/// own sidecar and a RAW's Lightroom sidecar, where they are there and its.
pub fn files(root: &Path, rels: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for rel in rels {
        let photo = root.join(rel);
        let own = sidecar::path_for(&photo);
        let lightroom = sidecar::lightroom_for(&photo)?;
        files.push(photo);
        files.extend(own.is_file().then_some(own));
        files.extend(lightroom);
    }
    Ok(files)
}

/// Delete the photos at `rels` under `root` for good, each with the files [`files`] names, as the
/// server of a library on a host deletes, having no trash. Each file is answered with how its
/// delete went, by its path from `root`, a photo whose files cannot be named failing alone, and a
/// photo that stays keeps its sidecars.
pub fn delete(root: &Path, rels: &[String]) -> Result<Vec<(String, Result<()>)>> {
    let mut done = Vec::new();
    for rel in rels {
        let files = match files(root, std::slice::from_ref(rel)) {
            Ok(files) => files,
            Err(e) => {
                done.push((rel.clone(), Err(e)));
                continue;
            }
        };
        for path in files {
            let named = path.strip_prefix(root).unwrap_or(&path);
            let named = named.to_string_lossy().into_owned();
            let gone = std::fs::remove_file(&path).map_err(|e| Error::io(&named, e));
            let stays = gone.is_err();
            done.push((named, gone));
            if stays {
                break;
            }
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo::{Kind, Photo};

    fn photo(rel: &str) -> Photo {
        Photo {
            rel: rel.to_string(),
            kind: Kind::of(Path::new(rel)).unwrap(),
            size: 1,
            mtime_ns: 1,
            exif: Default::default(),
            meta: Default::default(),
        }
    }

    fn rels(rels: &[&str]) -> Vec<String> {
        rels.iter().map(|r| r.to_string()).collect()
    }

    #[test]
    fn a_closed_stack_goes_whole_only_with_the_switch_on() {
        let stack = Stack {
            photos: ["a/IMG_1.JPG", "a/IMG_1.CR3", "a/IMG_2.JPG"]
                .map(photo)
                .into(),
        };
        let closed = [stack];
        let top = rels(&["a/IMG_1.JPG"]);
        assert_eq!(
            photos(&top, &closed, true),
            closed[0]
                .photos
                .iter()
                .map(|p| p.rel.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(photos(&top, &closed, false), top);
        let shot = rels(&["a/IMG_2.JPG", "a/IMG_1.JPG"]);
        assert_eq!(
            photos(&shot, &closed, true),
            rels(&["a/IMG_2.JPG", "a/IMG_1.JPG", "a/IMG_1.CR3"]),
            "a photo that heads no stack goes alone, and each photo once"
        );
        assert_eq!(photos(&top, &[], true), top, "a stack shown open");
    }

    #[test]
    fn a_photo_takes_its_sidecar_and_a_raw_lightrooms() {
        let root = tempfile::tempdir().unwrap();
        let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#;
        std::fs::create_dir(root.path().join("a")).unwrap();
        for name in [
            "IMG_1.JPG",
            "IMG_1.JPG.xmp",
            "IMG_1.CR3",
            "IMG_1.CR3.xmp",
            "IMG_2.JPG",
        ] {
            std::fs::write(root.path().join("a").join(name), xmp).unwrap();
        }
        std::fs::write(root.path().join("a/IMG_1.xmp"), xmp).unwrap();
        let taken = |photos: &[&str]| -> Vec<String> {
            let files = files(root.path(), &rels(photos)).unwrap();
            (files.iter())
                .map(|f| f.strip_prefix(root.path()).unwrap().display().to_string())
                .collect()
        };
        assert_eq!(
            taken(&["a/IMG_1.JPG", "a/IMG_2.JPG"]),
            ["a/IMG_1.JPG", "a/IMG_1.JPG.xmp", "a/IMG_2.JPG"],
            "only the RAW takes Lightroom's sidecar"
        );
        assert_eq!(
            taken(&["a/IMG_1.CR3"]),
            ["a/IMG_1.CR3", "a/IMG_1.CR3.xmp", "a/IMG_1.xmp"]
        );
    }

    #[test]
    fn a_delete_for_good_takes_the_sidecars_of_the_photos_that_go() {
        let root = tempfile::tempdir().unwrap();
        let xmp = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#;
        for name in ["IMG_1.CR3", "IMG_1.CR3.xmp", "IMG_1.xmp", "IMG_2.JPG"] {
            std::fs::write(root.path().join(name), xmp).unwrap();
        }
        let done = delete(root.path(), &rels(&["IMG_1.CR3", "IMG_3.JPG", "IMG_2.JPG"])).unwrap();
        let said: Vec<(&str, bool)> = (done.iter())
            .map(|(rel, gone)| (rel.as_str(), gone.is_ok()))
            .collect();
        assert_eq!(
            said,
            [
                ("IMG_1.CR3", true),
                ("IMG_1.CR3.xmp", true),
                ("IMG_1.xmp", true),
                ("IMG_3.JPG", false),
                ("IMG_2.JPG", true)
            ],
            "a photo already gone fails alone"
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
