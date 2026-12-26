//! Search by content on the phone: the model's files, which the app fetches, the one model a process
//! has.
//!
//! Nothing here opens a connection or begins any work by itself.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use colibri_core::content::{MODEL, Model};
use colibri_core::query::{self, Query};
use colibri_tether::lock;

use crate::Answer;

/// A file of the model.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ModelFile {
    pub name: String,
    /// Its address, `https://`, which redirects to another host.
    pub url: String,
    /// Its bytes, about 380 million over all the files.
    pub size: u64,
    /// Whether it lies in the folder, told by its name and its size.
    pub there: bool,
}

/// The files of the model, and which of them are in the folder `dir`. Content search can go on once
/// all are.
#[uniffi::export]
pub fn model_files(dir: String) -> Vec<ModelFile> {
    let files = MODEL.files.iter().zip(MODEL.there(Path::new(&dir)));
    files
        .map(|((name, size, _), there)| ModelFile {
            name: name.to_string(),
            url: format!("{}{name}", MODEL.from),
            size: *size,
            there,
        })
        .collect()
}

/// Give the file fetched to `fetched` the `name` of the [`ModelFile`] it is, in the folder it lies in,
/// so it is best fetched there, under a name of its own. It is read once for its hash, and one that
/// is another than it should be is refused and removed.
#[uniffi::export]
pub fn keep_model_file(fetched: String, name: String) -> Answer<()> {
    Ok(MODEL.keep(Path::new(&fetched), &name)?)
}

/// Plain words of a search as a search for what photos show, for a button that offers it.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ContentOffer {
    /// The words, as Photos That Show “dog on a beach” names them.
    pub words: String,
    /// The search the button turns the one typed into, which keeps its qualifiers.
    pub query: String,
}

/// What to offer for the search `typed`, `None` where it has no plain words.
#[uniffi::export]
pub fn content_offer(typed: String) -> Option<ContentOffer> {
    let (words, query) = query::by_content(&typed)?;
    Some(ContentOffer { words, query })
}

/// Whether [`PhotoLibrary::photos`](crate::PhotoLibrary::photos) lists what `query` finds with the
/// closest match first, so days say nothing of the order.
#[uniffi::export]
pub fn ranks(query: String) -> bool {
    query::ranks(&Query::parse(&query))
}

/// How far a library's photos have their vectors.
#[derive(Debug, PartialEq, Eq, uniffi::Record)]
pub struct ContentCount {
    /// The photos that get one, a RAW+JPEG pair once and a video never.
    pub photos: u32,
    /// Those of them that still wait for it.
    pub waiting: u32,
}

/// Content search's model, for every library. Each part of it loads once it is needed.
#[derive(uniffi::Object)]
pub struct ContentModel(pub(crate) Arc<Model>);

#[uniffi::export]
impl ContentModel {
    /// The model whose files lie in the folder `dir`. While one is held anywhere in the process this
    /// is that one, so nothing is ever loaded twice, and otherwise 91 MB are read for its hash.
    #[uniffi::constructor]
    pub fn open(dir: String) -> Answer<Self> {
        static OPEN: Mutex<BTreeMap<String, Weak<Model>>> = Mutex::new(BTreeMap::new());
        #[cfg(target_os = "android")]
        crate::log_to_logcat();
        let mut open = lock(&OPEN);
        if let Some(model) = open.get(&dir).and_then(Weak::upgrade) {
            return Ok(ContentModel(model));
        }
        let model = Arc::new(Model::open(Path::new(&dir))?);
        open.insert(dir, Arc::downgrade(&model));
        Ok(ContentModel(model))
    }

    /// Load the part that reads a search's words, which took a second and about 400 MB on a desktop,
    /// so the search field asks for it as it opens. A search waits for it, and it goes by itself
    /// once none has needed it for three minutes.
    pub fn load_text(&self) -> Answer<()> {
        Ok(self.0.load_text()?)
    }

    /// Let go of that part now, as the app leaves the front. The next search loads it again,
    /// unless its words are among the last asked for.
    pub fn unload_text(&self) {
        self.0.unload_text();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use colibri_core::testing;
    use tempfile::TempDir;

    fn text(folder: &TempDir) -> String {
        folder.path().display().to_string()
    }

    #[test]
    fn a_process_has_one_model_and_takes_no_file_but_its_own() {
        let dir = tempfile::tempdir().unwrap();
        testing::content_model(dir.path());
        let open = || ContentModel::open(text(&dir)).unwrap();
        assert!(Arc::ptr_eq(&open().0, &open().0));

        // The stand-in's files have the names alone.
        let files = model_files(text(&dir));
        assert_eq!(files.len(), 3);
        for file in files {
            assert!(file.url.starts_with("https://") && file.url.ends_with(&file.name));
            assert!(!file.there);
            let fetched = dir.path().join("fetched");
            std::fs::write(&fetched, "an error page").unwrap();
            let kept = keep_model_file(fetched.display().to_string(), file.name);
            assert!(kept.is_err() && !fetched.exists());
        }
    }
}
