//! The store of the photos' vectors, which content search is answered from.
//!
//! It is one table for all libraries, a file's blake3 hash and the vector the model made of it, in
//! a file of its own for each model that every index searching by content attaches. A photo finds
//! its vector through `photos.blake3` alone, so the vector outlives a rename and an index rebuilt
//! for its schema. Both leave that column NULL until the analysis pass has hashed the file again,
//! which then finds the vector ([`Index::has_vector`]) and does not make it again.

use std::fs::File;
use std::path::{Path, PathBuf};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, ErrorCode, Transaction, params};

use super::{Index, delete_db};
use crate::{Error, Result};

/// What the model makes of a photo or of words, in bytes scaled so that the largest value either way
/// is 127. Its length is not 1, so how close two lie is their dot product over both lengths.
pub type Vector = [i8; 768];

/// What makes the vector of a search's words.
pub(super) type Words = dyn Fn(&str) -> Result<Vector> + Send + Sync;

/// The photos the analysis pass has yet to make a vector of: the rendered ones and the RAWs without
/// a rendered partner, a file of the same folder and stem, whose file's hash is unknown or has
/// nothing in the store.
// ponytail: no index can cover a table of another file, so this looks every photo up, about 70 ms
// for 50,000. Ask it once for each burst of news and count down, not once for each batch.
const PENDING: &str = "(kind = 0 OR kind = 1
         AND stem(rel) NOT IN (SELECT stem(rel) FROM photos WHERE kind = 0))
     AND NOT EXISTS (SELECT 1 FROM content.vectors WHERE hash = photos.blake3)";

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
        let folder = db.parent().unwrap_or(Path::new(""));
        std::fs::create_dir_all(folder).map_err(|e| Error::io(folder.display(), e))?;
        // One at a time, as every window attaches at once when content search goes on, and SQLite
        // does not wait for a lock while it turns a new file to WAL.
        let making = File::open(folder).and_then(|folder| folder.lock().map(|()| folder));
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
                let rel = ctx.get_raw(0).as_str()?;
                Ok(rel
                    .rsplit_once('.')
                    .map_or(rel, |(stem, _)| stem)
                    .to_string())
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
        self.words = Some(Box::new(words));
        Ok(())
    }

    /// Let go of the store, after which `shows:` fails as [`Error::ContentOff`] again.
    pub fn detach_content(&mut self) -> Result<()> {
        if self.words.take().is_some() {
            self.conn.execute("DETACH content", [])?;
        }
        Ok(())
    }

    /// Up to `limit` of the photos the analysis pass has yet to make a vector of, `usize::MAX` being
    /// all of them, by their id, path and mtime. It fails without a store, as all that reads the vectors does.
    pub fn without_vector(&self, limit: usize) -> Result<Vec<(i64, String, i64)>> {
        let sql = format!("SELECT id, rel, mtime_ns FROM photos WHERE {PENDING} LIMIT ?1");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many photos [`without_vector`](Self::without_vector) has to hand out.
    pub fn without_vector_count(&self) -> Result<usize> {
        let sql = format!("SELECT count(*) FROM photos WHERE {PENDING}");
        let count: i64 = (self.conn.prepare_cached(&sql)?).query_row([], |r| r.get(0))?;
        Ok(count as usize)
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
fn closeness(a: &[u8], b: &[u8]) -> Option<f64> {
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

/// Make the store at `db` where there is none.
fn make(db: &Path) -> rusqlite::Result<()> {
    Connection::open(db)?.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS vectors(hash BLOB PRIMARY KEY, vector BLOB NOT NULL);",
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
mod tests {
    use super::super::tests::put_image;
    use super::super::{SCHEMA_VERSION, remove};
    use super::*;
    use crate::photo::Exif;
    use crate::query::Query;

    const ID: &str = "0123456789abcdef";

    /// The index `name` under `cache` with the store attached, and the words red, green and blue.
    fn open(cache: &Path, name: &str) -> Index {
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
    fn colour(rgb: [i8; 3]) -> Vector {
        std::array::from_fn(|i| rgb.get(i).copied().unwrap_or(0))
    }

    /// The paths of the photos without a vector, in order.
    fn pending(index: &Index) -> Vec<String> {
        let mut rels: Vec<String> = (index.without_vector(usize::MAX).unwrap().into_iter())
            .map(|(_, rel, _)| rel)
            .collect();
        assert_eq!(index.without_vector_count().unwrap(), rels.len());
        rels.sort();
        rels
    }

    /// Hash the photo at `rel`, whose bytes stand for its file's, as the pass does, making a vector
    /// where the store has none. Whether it had to.
    fn pass(index: &mut Index, rel: &str, bytes: &[u8], vector: Option<&Vector>) -> bool {
        let (id, _, mtime_ns) = (index.without_vector(100).unwrap().into_iter())
            .find(|(_, r, _)| r == rel)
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
        assert_eq!(index.without_vector(2).unwrap().len(), 2);
        // One that does not decode is not tried again.
        pass(&mut index, "a/IMG_1.JPG", b"damaged", None);
        assert_eq!(pending(&index), owed[1..]);

        // A file written meanwhile is another photo.
        let (id, _, mtime_ns) = index.without_vector(1).unwrap().remove(0);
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
            // Its cosine to red is 0.04, under the cutoff.
            ("green.jpg", Some(Some([5, 127, 0]))),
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
        assert_eq!(found("shows:red"), ["red.jpg", "orange.jpg", "yellow.jpg"]);
        assert_eq!(found("shows:red path:e.jpg"), ["orange.jpg"]);
        assert_eq!(found("shows:blue"), [""; 0]);
        // Orange is closer to red, and yellow to both together.
        assert_eq!(found("shows:red shows:green"), ["yellow.jpg", "orange.jpg"]);
        assert_eq!(found("shows:red -shows:green"), ["red.jpg"]);
        let not_red = ["unseen.jpg", "damaged.jpg", "green.jpg"];
        assert_eq!(found("-shows:red"), not_red);

        let red = Query::parse("shows:red");
        assert_eq!(index.timeline("", &red).unwrap().days, [(taken, 3)]);
        assert_eq!(index.located("", &red).unwrap().len(), 3);
        // The words' own error comes through as it is.
        let failed = index.photos("", true, &Query::parse("shows:mauve"));
        assert_eq!(failed, Err(Error::Decode("no word mauve".to_string())));
    }

    #[test]
    fn shows_fails_as_its_own_error_with_content_search_off() {
        let index = Index::open_at(Path::new(":memory:")).unwrap();
        for q in ["shows:red", "-shows:red rating:5"].map(Query::parse) {
            assert_eq!(index.photos("", true, &q), Err(Error::ContentOff));
            assert_eq!(index.timeline("", &q), Err(Error::ContentOff));
            assert_eq!(index.located("", &q), Err(Error::ContentOff));
            let suspects = index.suspects("", &q, &Default::default());
            assert_eq!(suspects, Err(Error::ContentOff));
        }
    }

    /// Times a search by content over 50,000 random vectors, which about 3 % of them pass.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn shows_in_50000_photos() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("a.db")).unwrap();
        let db = content_path_in(cache.path(), ID);
        index.attach_content(&db, |_| Ok(random(50_000))).unwrap();
        fill(&mut index, &["JPG"], 50_000);
        let q = Query::parse("shows:boat");
        for (what, run) in [
            (
                "photos",
                &(|| index.photos("", true, &q).unwrap().len()) as &dyn Fn() -> usize,
            ),
            ("timeline", &|| {
                index.timeline("", &q).unwrap().undated as usize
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
                "bench shows {what} found={} first {:.0} ms, best {best:.0} ms",
                run(),
                ms[0]
            );
        }
    }

    /// Times the query for the photos without a vector once 50,000 photos have theirs, each
    /// rendered photo alone or half of them RAWs beside their JPEGs, which never get one.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn without_vector_of_50000_photos() {
        for (exts, photos) in [(&["JPG"][..], 50_000), (&["JPG", "CR3"], 25_000)] {
            let cache = tempfile::tempdir().unwrap();
            let mut index = open(cache.path(), "a.db");
            fill(&mut index, exts, photos);
            let took = |what: &str, run: &dyn Fn(&Index) -> usize| {
                let ms = (0..5).map(|_| {
                    let started = std::time::Instant::now();
                    assert_eq!(run(&index), 0);
                    started.elapsed().as_secs_f64() * 1000.0
                });
                println!(
                    "bench {what} {exts:?} {:.1} ms",
                    ms.fold(f64::MAX, f64::min)
                );
            };
            took("without_vector", &|index| {
                index.without_vector(16).unwrap().len()
            });
            took("without_vector_count", &|index| {
                index.without_vector_count().unwrap()
            });
            let sql = format!("EXPLAIN QUERY PLAN SELECT id FROM photos WHERE {PENDING}");
            let mut plan = index.conn.prepare(&sql).unwrap();
            let lines = plan.query_map([], |r| r.get::<_, String>(3)).unwrap();
            lines.for_each(|line| println!("  {}", line.unwrap()));
        }
    }

    /// `photos` photos of each of `exts` that share their stems, 500 stems a folder, the first of
    /// each with a random vector.
    fn fill(index: &mut Index, exts: &[&str], photos: usize) {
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
