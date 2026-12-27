//! The store of the photos' vectors, which content search is answered from.
//!
//! It is one table for all libraries, a file's blake3 hash and the vector the model made of it, in
//! a file of its own for each model that every index searching by content attaches. A photo finds
//! its vector through `photos.blake3` alone, so the vector outlives a rename and an index rebuilt
//! for its schema. The rebuilt one takes the hashes over, while a rename leaves that column NULL
//! until the analysis pass has hashed the file again, which then finds the vector
//! ([`Index::has_vector`]) and does not make it again. Beside them lie the vectors of the words
//! tags are suggested by (`suggest`).

use std::path::{Path, PathBuf};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, ErrorCode, Transaction, params};

#[cfg(feature = "content")]
use super::Lacking;
use super::{Index, delete_db, lock_folder, stem};
use crate::{Error, Result};

/// What the model makes of a photo or of words, in bytes scaled so that the largest value either way
/// is 127. Its length is not 1, so how close two lie is their dot product over both lengths.
pub type Vector = [i8; 768];

/// What makes the vector of a search's words.
pub(super) type Words = dyn Fn(&str) -> Result<Vector> + Send + Sync;

/// The photos that get a vector: the rendered ones and the RAWs without a rendered partner, a file
/// of the same folder and stem.
const OWN: &str = "(kind = 0 OR kind = 1
         AND stem(rel) NOT IN (SELECT stem(rel) FROM photos WHERE kind = 0))";

/// Those of them that no pass has made one of yet, whose file's hash is unknown or has nothing in
/// the store.
pub(super) fn pending() -> String {
    format!("{OWN} AND NOT EXISTS (SELECT 1 FROM content.vectors WHERE hash = photos.blake3)")
}

/// The hash of the file whose vector a photo is searched by, its own or, for a RAW beside its
/// rendered partner, which gets no vector, the partner's, so a pair is found whole. The files of its
/// stem lie between `<stem>.` and `<stem>/`, the next character, in the index of `rel`.
pub(super) const HASH: &str = "IFNULL(
     CASE photos.kind WHEN 1 THEN (SELECT rendered.blake3 FROM photos AS rendered
         WHERE rendered.rel > stem(photos.rel) || '.' AND rendered.rel < stem(photos.rel) || '/'
             AND rendered.kind = 0 AND stem(rendered.rel) = stem(photos.rel)) END,
     photos.blake3)";

/// How far each photo tagged with a search's words moves their vector, and how far all of them do at
/// most, as a part of the way that lies between the mean of those photos and the usual photo.
///
/// Among the first ten photos after three tagged ones, 8.2 were right by the German names of 79 bird
/// species and 9.4 by their English ones, where the words alone found 3.7 and 9.0 and the mean alone
/// 8.9. Twice as far finds 0.4 more by a German name from ten tagged photos on, but one fewer for a
/// common thing whose photos are all one burst (2026-12-25).
const EACH: f32 = 1.0 / 6.0;
const FARTHEST: f32 = 0.5;

/// The photos a mean is taken of at most, those with the lowest hashes, which are as good as picked
/// at random.
const MOST: usize = 1000;

/// Where the vectors of the model `id` live under `cache`: `content/<id>.db`, beside the model's
/// own files.
pub fn content_path_in(cache: &Path, id: &str) -> PathBuf {
    cache.join("content").join(format!("{id}.db"))
}

impl Index {
    /// Attach the store at `db` ([`content_path_in`]), making it where there is none and anew where
    /// SQLite cannot read it, and remove the stores of other models beside it. From then on `shows:`
    /// is answered, `words` making the vector of what it says once for each statement, and fails as
    /// [`Error::ContentOff`] on an index without a store.
    ///
    /// [`write_tx`](Self::write_tx) then takes the store's write lock along with the index's, so
    /// the writes of all libraries wait for each other under the busy timeout.
    pub fn attach_content(
        &mut self,
        db: &Path,
        words: impl Fn(&str) -> Result<Vector> + Send + Sync + 'static,
    ) -> Result<()> {
        let failed = |e: rusqlite::Error| Error::Library(format!("{}: {e}", db.display()));
        // One at a time, as every window attaches at once when content search goes on.
        let making = lock_folder(db)?;
        let made = match make(db) {
            // Any other error, such as a lock held too long, says nothing against the vectors.
            Err(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
                ) =>
            {
                tracing::info!("{}: it does not read ({e}), beginning anew", db.display());
                delete_db(db)?;
                make(db)
            }
            made => made,
        };
        made.map_err(failed)?;
        remove_others(db);
        drop(making);
        let flags = FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS;
        self.conn
            .create_scalar_function("stem", 1, flags, |ctx| {
                Ok(stem(ctx.get_raw(0).as_str()?).to_string())
            })
            .map_err(failed)?;
        self.conn
            .create_scalar_function("closeness", 2, flags, |ctx| {
                let (vector, words) = (ctx.get_raw(0).as_blob_or_null()?, ctx.get_raw(1));
                let words = words.as_blob()?;
                Ok(vector.and_then(|vector| closeness(vector, words)))
            })
            .map_err(failed)?;
        // The path as its bytes, since it need not be UTF-8.
        let path = db.as_os_str().as_encoded_bytes();
        (self.conn)
            .execute("ATTACH CAST(?1 AS TEXT) AS content", [path])
            .map_err(failed)?;
        self.conn
            .pragma_update(Some("content"), "synchronous", "NORMAL")
            .map_err(failed)?;
        // A search reads every vector, which a map of the file, up to 1 GiB of it, makes faster than
        // SQLite's own reads into a cache of 2 MB.
        self.conn
            .pragma_update(Some("content"), "mmap_size", 1_i64 << 30)
            .map_err(failed)?;
        self.words = Some(Box::new(words));
        Ok(())
    }

    /// Let go of the store, after which `shows:` fails as [`Error::ContentOff`] again.
    pub fn detach_content(&mut self) -> Result<()> {
        #[cfg(feature = "content")]
        {
            self.own = None;
        }
        if self.words.take().is_some() {
            self.conn.execute("DETACH content", [])?;
        }
        Ok(())
    }

    /// The photos that have yet to get a vector, the newest first and the undated last.
    #[cfg(feature = "content")]
    pub(crate) fn owed(&self) -> Result<Vec<Lacking>> {
        self.lacking_by(&format!(
            "SELECT id, rel, mtime_ns, 0, 1 FROM photos WHERE {} ORDER BY +dated DESC, mtime_ns DESC",
            pending()
        ))
    }

    /// How many photos get a vector and how many of them have yet to, [`Error::ContentOff`] without
    /// a store.
    pub(crate) fn vector_counts(&self) -> Result<(usize, usize)> {
        if self.words.is_none() {
            return Err(Error::ContentOff);
        }
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE {}) FROM photos WHERE {OWN}",
            pending()
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let count = |r: &rusqlite::Row, at| r.get::<_, i64>(at).map(|n| n as usize);
        Ok(stmt.query_row([], |r| Ok((count(r, 0)?, count(r, 1)?)))?)
    }

    /// Whether the store knows the file of `hash`, by its vector or as one that does not decode, so
    /// [`put_hash`] is all its photo needs.
    pub fn has_vector(&self, hash: &blake3::Hash) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT 1 FROM content.vectors WHERE hash = ?1")?;
        Ok(stmt.exists([hash.as_bytes()])?)
    }
}

/// Keep `vector` for the photo `id`, whose file was read at `mtime_ns` and has `hash`, and the hash
/// in its row ([`put_hash`]). `None`, for a file that does not decode, is kept as an empty vector,
/// which matches nothing and is not tried again.
// ponytail: nothing removes a deleted photo's vector, about 800 bytes each. Sweep the hashes no
// library's index holds if a store ever grows by it.
pub fn put_vector(
    tx: &Transaction,
    id: i64,
    mtime_ns: i64,
    hash: &blake3::Hash,
    vector: Option<&Vector>,
) -> Result<()> {
    // Another library may have made the same photo's meanwhile.
    tx.prepare_cached("INSERT OR IGNORE INTO content.vectors(hash, vector) VALUES (?1, ?2)")?
        .execute(params![
            hash.as_bytes(),
            vector.map_or_else(Vec::new, bytes)
        ])?;
    put_hash(tx, id, mtime_ns, hash)
}

/// Keep `hash` in the row of the photo `id` while the row still holds the mtime its file was read
/// at.
pub fn put_hash(tx: &Transaction, id: i64, mtime_ns: i64, hash: &blake3::Hash) -> Result<()> {
    tx.prepare_cached("UPDATE photos SET blake3 = ?3 WHERE id = ?1 AND mtime_ns = ?2")?
        .execute(params![id, mtime_ns, hash.as_bytes()])?;
    Ok(())
}

/// The cosine of the angle between two vectors as [`bytes`] writes them, `None` for the empty vector
/// of a file that does not decode.
pub(super) fn closeness(a: &[u8], b: &[u8]) -> Option<f64> {
    if a.len() != b.len() {
        return None;
    }
    let (mut dot, mut aa, mut bb) = (0, 0, 0);
    for (&a, &b) in a.iter().zip(b) {
        let (a, b) = (i32::from(a as i8), i32::from(b as i8));
        dot += a * b;
        aa += a * a;
        bb += b * b;
    }
    Some(f64::from(dot) / (f64::from(aa) * f64::from(bb)).sqrt())
}

/// `vector` as the store's blob holds it.
pub(super) fn bytes(vector: &Vector) -> Vec<u8> {
    vector.iter().map(|v| *v as u8).collect()
}

/// `vector` as the store's blob holds it at the length 1, so each photo weighs the same in a mean.
pub(super) fn unit(vector: &[u8]) -> Vec<f32> {
    let values = vector.iter().map(|&v| i32::from(v as i8));
    let length = (values.clone().map(|v| v * v).sum::<i32>() as f32).sqrt();
    values.map(|v| v as f32 / length).collect()
}

/// That a photo has one of the tags at the parameters `tags`.
pub(super) fn tagged(tags: &str) -> String {
    format!("photos.id IN (SELECT photo FROM tags WHERE tag IN ({tags}))")
}

pub(super) fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// `words`, the vector of a search, moved towards what sets the photos with one of `tags` apart from
/// the usual photo, and the cosine another such photo can be expected to have to it, going by how
/// close they lie to each other, 0 where fewer than two have a vector.
pub(super) fn shifted(
    conn: &Connection,
    words: &Vector,
    tags: &[String],
) -> Result<(Vec<u8>, f64)> {
    let mean = |which: &str, tags: &[String]| -> Result<(usize, Vec<f32>)> {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT vector FROM content.vectors WHERE vector != x'' {which}
             ORDER BY hash LIMIT {MOST}"
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(tags))?;
        let (mut photos, mut mean) = (0, vec![0.0; words.len()]);
        while let Some(row) = rows.next()? {
            photos += 1;
            let photo = unit(&row.get::<_, Vec<u8>>(0)?);
            mean.iter_mut().zip(photo).for_each(|(sum, v)| *sum += v);
        }
        mean.iter_mut().for_each(|sum| *sum /= photos.max(1) as f32);
        Ok((photos, mean))
    };
    let with = tagged(&vec!["?"; tags.len()].join(", "));
    let with = format!("AND hash IN (SELECT {HASH} FROM photos WHERE {with})");
    let (photos, theirs) = mean(&with, tags)?;
    if photos == 0 {
        return Ok((bytes(words), 0.0));
    }
    let (_, usual) = mean("", &[])?;
    let (words, count) = (unit(&bytes(words)), photos as f32);
    let shift = (count * EACH).min(FARTHEST);
    let moved: Vec<f32> = (words.iter().zip(theirs.iter().zip(&usual)))
        .map(|(word, (their, usual))| word + shift * (their - usual))
        .collect();
    let another = if photos > 1 {
        let alike = (count * dot(&theirs, &theirs) - 1.0) / (count - 1.0);
        let along = dot(&words, &theirs) + shift * (alike - dot(&usual, &theirs));
        along / dot(&moved, &moved).sqrt()
    } else {
        0.0
    };
    let largest = moved.iter().fold(0.0, |most: f32, v| most.max(v.abs()));
    let scaled = moved.iter().map(|v| (v / largest * 127.0).round() as i8);
    Ok((scaled.map(|v| v as u8).collect(), f64::from(another)))
}

/// Make the store at `db` where there is none, and in one from before the words had vectors their
/// table.
fn make(db: &Path) -> rusqlite::Result<()> {
    Connection::open(db)?.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS vectors(hash BLOB PRIMARY KEY, vector BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS words(word TEXT PRIMARY KEY, vector BLOB NOT NULL);",
    )
}

/// Remove the stores of other models beside `db`, told by their names alone, since the model's own
/// files lie in the same folder.
fn remove_others(db: &Path) {
    let folder = db.parent().and_then(|folder| folder.read_dir().ok());
    for entry in folder.into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some((id, rest)) = name.to_str().and_then(|name| name.split_at_checked(16)) else {
            continue;
        };
        if id.bytes().all(|b| b.is_ascii_hexdigit())
            && [".db", ".db-wal", ".db-shm"].contains(&rest)
            && db.file_stem() != Some(id.as_ref())
            && let Err(e) = std::fs::remove_file(entry.path())
        {
            tracing::warn!("another model's {}: {e}", entry.path().display());
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    #[cfg(not(feature = "content"))]
    use super::super::Lacking;
    use super::super::tests::put_image;
    use super::super::{SCHEMA_VERSION, remove};
    use super::*;
    use crate::photo::Exif;
    use crate::query::Query;

    pub(crate) const ID: &str = "0123456789abcdef";

    /// The index `name` under `cache` with the store attached, and the words red, green and blue.
    pub(crate) fn open(cache: &Path, name: &str) -> Index {
        let mut index = Index::open_at(&cache.join("index").join(name)).unwrap();
        let words = |text: &str| match text {
            "red" => Ok(colour([127, 0, 0])),
            "green" => Ok(colour([0, 127, 0])),
            "blue" => Ok(colour([0, 0, 127])),
            _ => Err(Error::Decode(format!("no word {text}"))),
        };
        (index.attach_content(&content_path_in(cache, ID), words)).unwrap();
        index
    }

    /// A vector on three axes, as the stand-in model makes them.
    pub(crate) fn colour(rgb: [i8; 3]) -> Vector {
        std::array::from_fn(|i| rgb.get(i).copied().unwrap_or(0))
    }

    /// The photos without a vector.
    fn without_vector(index: &Index) -> Vec<Lacking> {
        let lacking = index.lacking().unwrap().into_iter();
        lacking.filter(|photo| photo.vector).collect()
    }

    /// The paths of the photos without a vector, in order.
    fn pending(index: &Index) -> Vec<String> {
        let mut rels: Vec<String> = (without_vector(index).into_iter())
            .map(|photo| photo.rel)
            .collect();
        rels.sort();
        rels
    }

    /// Hash the photo at `rel`, whose bytes stand for its file's, as the pass does, making a vector
    /// where the store has none. Whether it had to.
    fn pass(index: &mut Index, rel: &str, bytes: &[u8], vector: Option<&Vector>) -> bool {
        let Lacking { id, mtime_ns, .. } = (without_vector(index).into_iter())
            .find(|photo| photo.rel == rel)
            .unwrap();
        let hash = blake3::hash(bytes);
        let known = index.has_vector(&hash).unwrap();
        let tx = index.write_tx().unwrap();
        match known {
            true => put_hash(&tx, id, mtime_ns, &hash).unwrap(),
            false => put_vector(&tx, id, mtime_ns, &hash, vector).unwrap(),
        }
        tx.commit().unwrap();
        !known
    }

    #[test]
    fn a_vector_outlives_a_rename_and_a_rebuilt_index_and_serves_every_library() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = open(cache.path(), "a.db");
        put_image(&mut index, "a.jpg", &Exif::default());
        assert!(pass(&mut index, "a.jpg", b"photo", Some(&[1; 768])));
        assert_eq!(pending(&index), [""; 0]);

        let tx = index.write_tx().unwrap();
        remove(&tx, "a.jpg").unwrap();
        tx.commit().unwrap();
        put_image(&mut index, "trip/b.jpg", &Exif::default());
        assert_eq!(pending(&index), ["trip/b.jpg"]);
        assert!(!pass(&mut index, "trip/b.jpg", b"photo", None));
        assert_eq!(pending(&index), [""; 0]);

        (index.conn)
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(index);
        for name in ["a.db", "another library's.db"] {
            let mut index = open(cache.path(), name);
            put_image(&mut index, "c.jpg", &Exif::default());
            assert!(!pass(&mut index, "c.jpg", b"photo", None), "{name}");
            assert_eq!(pending(&index), [""; 0]);
        }
    }

    /// The hashes come over to the index a new schema builds, though its first walk is stopped, but not
    /// that of a file changed since.
    #[test]
    fn an_index_rebuilt_for_its_schema_finds_the_vectors_once_walked() {
        let (cache, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for name in ["kept.jpg", "moved.jpg"] {
            std::fs::write(root.path().join(name), name).unwrap();
        }
        let walk = |index: &mut Index, stop: bool| {
            let stop = std::sync::atomic::AtomicBool::new(stop);
            crate::walk::walk(index, root.path(), "", &mut |_| {}, None, &stop).is_ok()
        };
        let mut index = open(cache.path(), "a.db");
        assert!(walk(&mut index, false));
        for name in ["kept.jpg", "moved.jpg"] {
            pass(
                &mut index,
                name,
                name.as_bytes(),
                Some(&colour([127, 0, 0])),
            );
        }
        (index.conn)
            .pragma_update(None, "user_version", SCHEMA_VERSION - 1)
            .unwrap();
        drop(index);
        let moved = std::fs::File::open(root.path().join("moved.jpg")).unwrap();
        moved.set_modified(std::time::UNIX_EPOCH).unwrap();

        assert!(!walk(&mut open(cache.path(), "a.db"), true));
        let mut index = open(cache.path(), "a.db");
        assert!(walk(&mut index, false));
        assert_eq!(pending(&index), ["moved.jpg"]);
        let found = index.photos("", true, &Query::parse("shows:red")).unwrap();
        let found: Vec<&str> = found.iter().map(|p| p.rel.as_str()).collect();
        assert_eq!(found, ["kept.jpg"]);
        let count = "SELECT count(*) FROM hashed";
        let left: i64 = index.conn.query_row(count, [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_vector_is_owed_to_rendered_photos_and_to_raws_without_one() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = open(cache.path(), "a.db");
        for rel in [
            "a/IMG_1.CR3",
            "a/IMG_1.JPG",
            // The stems of these only begin like the pair's, or lie in another folder.
            "a/IMG_10.CR3",
            "a/IMG_2.CR3",
            "a/IMG_2.edit.jpg",
            "b/IMG_2.jpg",
            "a/IMG_2.d/x.jpg",
            "a/clip.mp4",
        ] {
            put_image(&mut index, rel, &Exif::default());
        }
        let owed = [
            "a/IMG_1.JPG",
            "a/IMG_10.CR3",
            "a/IMG_2.CR3",
            "a/IMG_2.d/x.jpg",
            "a/IMG_2.edit.jpg",
            "b/IMG_2.jpg",
        ];
        assert_eq!(pending(&index), owed);
        assert_eq!(index.vector_counts(), Ok((6, 6)));
        // One that does not decode is not tried again.
        pass(&mut index, "a/IMG_1.JPG", b"damaged", None);
        assert_eq!(pending(&index), owed[1..]);
        assert_eq!(index.vector_counts(), Ok((6, 5)));

        // A file written meanwhile is another photo.
        let Lacking { id, mtime_ns, .. } = without_vector(&index).remove(0);
        let tx = index.write_tx().unwrap();
        put_vector(&tx, id, mtime_ns + 1, &blake3::hash(b"old"), None).unwrap();
        tx.commit().unwrap();
        assert_eq!(pending(&index), owed[1..]);
    }

    /// Every window attaches as content search goes on, each through a library's two connections.
    #[test]
    fn libraries_attach_a_new_store_at_once() {
        for _ in 0..10 {
            let cache = tempfile::tempdir().unwrap();
            let indexes: Vec<Index> = (0..8)
                .map(|at| cache.path().join(format!("index/{}.db", at / 2)))
                .map(|db| Index::open_at(&db).unwrap())
                .collect();
            std::thread::scope(|s| {
                for (at, mut index) in indexes.into_iter().enumerate() {
                    let db = content_path_in(cache.path(), ID);
                    s.spawn(move || {
                        index.attach_content(&db, |_| Ok([1; 768])).unwrap();
                        let rel = format!("{at}.jpg");
                        put_image(&mut index, &rel, &Exif::default());
                        pass(&mut index, &rel, b"photo", Some(&[1; 768]));
                    });
                }
            });
        }
    }

    #[test]
    fn attaching_removes_the_stores_of_other_models_and_one_that_does_not_read() {
        let cache = tempfile::tempdir().unwrap();
        let folder = cache.path().join("content");
        std::fs::create_dir(&folder).unwrap();
        let kept = [
            "image.onnx",
            "tokenizer.json",
            "0123456789abcdeg.db",
            "fedcba9876543210.db.part",
        ];
        let gone = [
            "fedcba9876543210.db",
            "fedcba9876543210.db-wal",
            "fedcba9876543210.db-shm",
        ];
        for name in kept.iter().chain(&gone) {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        std::fs::write(
            content_path_in(cache.path(), ID),
            b"damaged, as a disk leaves one",
        )
        .unwrap();
        let mut index = open(cache.path(), "a.db");
        put_image(&mut index, "a.jpg", &Exif::default());
        assert!(pass(&mut index, "a.jpg", b"photo", None));
        for name in kept {
            assert!(folder.join(name).exists(), "{name}");
        }
        for name in gone {
            assert!(!folder.join(name).exists(), "{name}");
        }
    }

    #[test]
    fn shows_lists_the_closest_first_and_its_negation_keeps_what_is_not_known() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = open(cache.path(), "a.db");
        let taken = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        for (at, (rel, vector)) in [
            ("unseen.jpg", None),
            ("damaged.jpg", Some(None)),
            // Their cosines to red are 0.04 and 0.06, either side of the cutoff.
            ("green.jpg", Some(Some([5, 127, 0]))),
            ("moss.jpg", Some(Some([8, 127, 0]))),
            ("orange.jpg", Some(Some([127, 60, 0]))),
            ("yellow.jpg", Some(Some([100, 100, 0]))),
            ("red.jpg", Some(Some([90, 0, 0]))),
        ]
        .into_iter()
        .enumerate()
        {
            let exif = Exif {
                taken: taken.and_hms_opt(at as u32, 0, 0),
                gps: Some((1.0, 1.0)),
                ..Default::default()
            };
            put_image(&mut index, rel, &exif);
            if let Some(vector) = vector {
                pass(&mut index, rel, rel.as_bytes(), vector.map(colour).as_ref());
            }
        }
        let found = |q: &str| -> Vec<String> {
            let photos = index.photos("", true, &Query::parse(q)).unwrap();
            photos.into_iter().map(|p| p.rel).collect()
        };
        let red = ["red.jpg", "orange.jpg", "yellow.jpg", "moss.jpg"];
        assert_eq!(found("shows:red"), red);
        assert_eq!(found("shows:red path:e.jpg"), ["orange.jpg"]);
        assert_eq!(found("shows:blue"), [""; 0]);
        // Orange is closer to red, and yellow to both together.
        let both = ["yellow.jpg", "orange.jpg", "moss.jpg"];
        assert_eq!(found("shows:red shows:green"), both);
        assert_eq!(found("shows:red -shows:green"), ["red.jpg"]);
        let not_red = ["unseen.jpg", "damaged.jpg", "green.jpg"];
        assert_eq!(found("-shows:red"), not_red);

        let red = Query::parse("shows:red");
        assert_eq!(index.timeline("", &red, None).unwrap().days, [(taken, 4)]);
        assert_eq!(index.located("", &red).unwrap().len(), 4);
        // The words' own error comes through as it is.
        let failed = index.photos("", true, &Query::parse("shows:mauve"));
        assert_eq!(failed, Err(Error::Decode("no word mauve".to_string())));
    }

    /// An index of `photos`, each with its tag and its vector, `""` and `None` where it has none.
    fn tagged(cache: &Path, photos: &[(&str, &str, Option<[i8; 3]>)]) -> Index {
        let mut index = open(cache, "a.db");
        for (rel, tag, vector) in photos {
            put_image(&mut index, rel, &Exif::default());
            let insert = "INSERT INTO tags SELECT id, ?2 FROM photos WHERE rel = ?1 AND ?2 != ''";
            index.conn.execute(insert, [rel, tag]).unwrap();
            if let Some(vector) = vector {
                pass(&mut index, rel, rel.as_bytes(), Some(&colour(*vector)));
            }
        }
        index
    }

    fn found(index: &Index, q: &str) -> Vec<String> {
        let photos = index.photos("", true, &Query::parse(q)).unwrap();
        photos.into_iter().map(|p| p.rel).collect()
    }

    #[test]
    fn shows_lists_the_photos_tagged_so_first_and_its_negation_leaves_them_out() {
        let cache = tempfile::tempdir().unwrap();
        let photos = [
            ("a.jpg", "", Some([127, 0, 0])),
            ("b.jpg", "", Some([0, 127, 0])),
            ("clip.mp4", "RED", None),
            ("green.jpg", "red", Some([5, 127, 0])),
            ("yellow.jpg", "Farben/Red", Some([100, 100, 0])),
            // Neither has the word as its last part.
            ("c.jpg", "Infrared", Some([0, 127, 0])),
            ("d.jpg", "Red/Evening", Some([0, 127, 0])),
        ];
        let index = tagged(cache.path(), &photos);
        let red = ["yellow.jpg", "green.jpg", "clip.mp4", "a.jpg"];
        assert_eq!(found(&index, "shows:red"), red);
        assert_eq!(found(&index, "-shows:red"), ["b.jpg", "c.jpg", "d.jpg"]);
        let both = found(&index, "shows:green shows:red");
        assert_eq!(both, ["yellow.jpg", "green.jpg"]);
        let red = ["clip.mp4", "a.jpg"];
        assert_eq!(found(&index, "shows:red -shows:green"), red);
    }

    #[test]
    fn shows_finds_photos_like_those_tagged_so_too() {
        let cache = tempfile::tempdir().unwrap();
        let (red, green, blue) = ([127, 0, 0], [0, 127, 0], [0, 0, 127]);
        let mut photos = vec![
            ("blue.jpg", "", Some(blue)),
            ("green.jpg", "", Some(green)),
            ("red.jpg", "", Some(red)),
            // Its cosine is 0.07, over the words' cutoff and too far off for a tag so alike.
            ("brown.jpg", "", Some([70, 45, 0])),
        ];
        photos.extend(["1.jpg", "2.jpg", "3.jpg"].map(|rel| (rel, "blue", Some(red))));
        let index = tagged(cache.path(), &photos);
        let like = ["1.jpg", "2.jpg", "3.jpg", "blue.jpg", "red.jpg"];
        assert_eq!(found(&index, "shows:blue"), like);
        // The words alone say what does not show it.
        let not = ["brown.jpg", "green.jpg", "red.jpg"];
        assert_eq!(found(&index, "-shows:blue"), not);
    }

    #[test]
    fn shows_fails_as_its_own_error_with_content_search_off() {
        let index = Index::open_at(Path::new(":memory:")).unwrap();
        assert_eq!(index.vector_counts(), Err(Error::ContentOff));
        for q in ["shows:red", "-shows:red rating:5"].map(Query::parse) {
            assert_eq!(index.photos("", true, &q), Err(Error::ContentOff));
            assert_eq!(index.timeline("", &q, None), Err(Error::ContentOff));
            assert_eq!(index.located("", &q), Err(Error::ContentOff));
            let suspects = index.suspects("", &q, &Default::default());
            assert_eq!(suspects, Err(Error::ContentOff));
        }
    }

    /// Times a search by content over 50,000 random vectors, which about 8 % of them pass, for words
    /// that are no tag, one of 300 tags on 10,000 photos and one on 10,000 alone.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn shows_in_50000_photos() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("a.db")).unwrap();
        let db = content_path_in(cache.path(), ID);
        index.attach_content(&db, |_| Ok(random(50_000))).unwrap();
        fill(&mut index, &["JPG"], 50_000);
        (index.conn)
            .execute_batch(
                "INSERT INTO tags SELECT id, 'tag ' || ((id / 5 * (n * 2 + 1) + n) % 300)
                 FROM photos, (SELECT 0 AS n UNION SELECT 1 UNION SELECT 2) WHERE id % 5 = 0;
                 INSERT INTO tags SELECT id, 'many' FROM photos WHERE id % 5 = 1;",
            )
            .unwrap();
        for words in ["boat", "tag 7", "many"] {
            let q = Query::parse(&format!(r#"shows:"{words}""#));
            for (what, run) in [
                (
                    "photos",
                    &(|| index.photos("", true, &q).unwrap().len()) as &dyn Fn() -> usize,
                ),
                ("timeline", &|| {
                    index.timeline("", &q, None).unwrap().undated as usize
                }),
            ] {
                let ms: Vec<f64> = (0..10)
                    .map(|_| {
                        let started = std::time::Instant::now();
                        run();
                        started.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                let best = ms.iter().copied().fold(f64::MAX, f64::min);
                println!(
                    "bench shows {words} {what} found={} first {:.0} ms, best {best:.0} ms",
                    run(),
                    ms[0]
                );
            }
        }
    }

    /// Times the list of what the analysis pass has left once 50,000 photos have their measures and
    /// vectors, and the count of them, each rendered photo alone or half of them RAWs beside their
    /// JPEGs.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn lacking_of_50000_photos() {
        for (exts, photos) in [(&["JPG"][..], 50_000), (&["JPG", "CR3"], 25_000)] {
            let cache = tempfile::tempdir().unwrap();
            let mut index = open(cache.path(), "a.db");
            fill(&mut index, exts, photos);
            let best = |run: &dyn Fn() -> bool| {
                let ms = (0..5).map(|_| {
                    let started = std::time::Instant::now();
                    assert!(run());
                    started.elapsed().as_secs_f64() * 1000.0
                });
                ms.fold(f64::MAX, f64::min)
            };
            let lacking = best(&|| index.lacking().unwrap().is_empty());
            let counts = best(&|| index.vector_counts() == Ok((photos, 0)));
            println!("bench lacking {exts:?} {lacking:.1} ms, counts {counts:.1} ms");
        }
    }

    /// `photos` photos of each of `exts` that share their stems, 500 stems a folder, the first of
    /// each with a random vector.
    pub(crate) fn fill(index: &mut Index, exts: &[&str], photos: usize) {
        let tx = index.write_tx().unwrap();
        for i in 0..photos {
            for (at, ext) in exts.iter().enumerate() {
                let rel = format!("{}/IMG_{i:05}.{ext}", i / 500);
                let file = super::super::File {
                    kind: crate::photo::Kind::of(Path::new(&rel)).unwrap(),
                    rel,
                    stat: super::super::Stat {
                        size: 1,
                        mtime_ns: 1,
                        xmp_mtime_ns: None,
                    },
                    ino: 1,
                };
                super::super::put(&tx, &file, &Exif::default(), &Default::default()).unwrap();
                if at == 0 {
                    let id = tx.last_insert_rowid();
                    let hash = blake3::hash(&i.to_le_bytes());
                    put_vector(&tx, id, 1, &hash, Some(&random(i))).unwrap();
                    super::super::put_measures(&tx, id, 1, None).unwrap();
                }
            }
        }
        tx.commit().unwrap();
    }

    /// The `nth` of a row of random vectors.
    fn random(nth: usize) -> Vector {
        let mut bytes = [0; 768];
        (blake3::Hasher::new()
            .update(&nth.to_le_bytes())
            .finalize_xof())
        .fill(&mut bytes);
        bytes.map(|b| b as i8)
    }
}
