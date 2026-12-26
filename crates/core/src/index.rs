//! The SQLite index of what a library's files and sidecars say, kept in the cache dir.
//!
//! It is a disposable cache, as accent's is. An index of another schema version, or a file SQLite
//! cannot read, is deleted and built anew by the next walk, which costs the same however large
//! the file is. Every write is `BEGIN IMMEDIATE` ([`Index::write_tx`]), so a second writer waits
//! under the busy timeout and never fails at once with "database is locked".

mod filter;
#[cfg(feature = "content")]
mod suggest;
mod vectors;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::photo::{Exif, Flag, Gps, Kind, Label, Meta, Photo};
use crate::quality::{Measures, Reason, Suspect, Thresholds};
use crate::query::Query;
use crate::stack::Stack;
use crate::{Error, Result};

pub use crate::walk::{File, Stat};
use vectors::Words;
pub use vectors::{Vector, content_path_in, put_hash, put_vector};

/// Bump on any change to [`SCHEMA`], or to what a walk reads into a row, since a row whose stat
/// stays is never read again: an index of another version is deleted and built anew. 6 read the
/// EXIF of the RAWs kamadak-exif cannot read through rawler, 7 came with RAW development, 8
/// reads when a video was filmed, 9 the copyright notice, 10 measures the RAWs that hold no
/// preview, and 11 reads when an MKV, a WebM and an AVI were filmed, names a RAW's camera as its
/// file does and reads the size of a HEIF, an AVIF and a RAW.
const SCHEMA_VERSION: i64 = 11;

const SCHEMA: &str = r#"
-- Every folder the walk kept, the root being ''.
CREATE TABLE folders(rel TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE photos(
    id           INTEGER PRIMARY KEY,
    rel          TEXT UNIQUE NOT NULL,
    folder       TEXT NOT NULL,
    name         TEXT NOT NULL,
    kind         INTEGER NOT NULL,
    size         INTEGER NOT NULL,
    mtime_ns     INTEGER NOT NULL,
    ino          INTEGER NOT NULL,
    -- NULL while the photo has no sidecar.
    xmp_mtime_ns INTEGER,
    -- Milliseconds since 1970 as if the capture time were UTC, since EXIF names no zone.
    taken        INTEGER,
    -- Seconds east of UTC the capture time was in, NULL where the file names no zone.
    zone         INTEGER,
    make         TEXT NOT NULL,
    model        TEXT NOT NULL,
    lens         TEXT NOT NULL,
    focal_mm     REAL,
    aperture     REAL,
    exposure_s   REAL,
    iso          INTEGER,
    -- The EXIF's place, and the sidecar's, which a photo read from here shows before it.
    lat          REAL,
    lon          REAL,
    xmp_lat      REAL,
    xmp_lon      REAL,
    xmp_ele      REAL,
    orientation  INTEGER NOT NULL,
    width        INTEGER NOT NULL,
    height       INTEGER NOT NULL,
    -- 0 for unrated, so `rating:<2` takes the unrated along with one star.
    rating       INTEGER NOT NULL,
    flag         INTEGER NOT NULL,
    label        INTEGER,
    caption      TEXT NOT NULL,
    title        TEXT NOT NULL,
    -- The EXIF's notice and the sidecar's, each on its own, so an emptied one shows the other.
    copyright     TEXT NOT NULL,
    xmp_copyright TEXT NOT NULL,
    -- The analysis pass's (`quality`): the mtime of the file it measured, NULL until it has, and
    -- what it measured, NULL for a file it could not decode. A photo whose mtime has moved on is
    -- measured again, and its old measures are not read meanwhile.
    analysed_mtime_ns INTEGER,
    -- The 64-bit pHash, as SQLite's signed integer.
    phash        INTEGER,
    sharpness    REAL,
    highlights   REAL,
    shadows      REAL,
    brightness   REAL,
    -- The file's blake3 hash, NULL until a duplicates find has read it, kept while the row's size
    -- and mtime stay what they were, so a find reads only the files new or changed since.
    blake3       BLOB
);
CREATE TABLE tags(photo INTEGER NOT NULL, tag TEXT NOT NULL);
-- A folder's photos in the order they are shown, and the two filters a search narrows most by.
CREATE INDEX photos_folder ON photos(folder, taken, name);
CREATE INDEX photos_taken  ON photos(taken);
CREATE INDEX photos_rating ON photos(rating);
CREATE INDEX tags_photo    ON tags(photo);
-- What the analysis pass has yet to measure, the rendered photos alone since RAW and video have
-- no pixels yet. Empty once it is done, so finding its next batch costs nothing.
CREATE INDEX photos_unanalysed ON photos(id) WHERE kind = 0 AND analysed_mtime_ns IS NOT mtime_ns;
"#;

/// What a [`Photo`] is read from, in [`photo`]'s order, [`WIDTH`] of them. Tags come joined by
/// the unit separator, and the place is the sidecar's where it has one, whose latitude and
/// longitude are only ever set together.
const COLUMNS: &str = "rel, kind, size, mtime_ns, taken, make, model, lens, focal_mm, aperture, \
     exposure_s, iso, IFNULL(xmp_lat, lat), IFNULL(xmp_lon, lon), orientation, width, height, \
     rating, flag, label, caption, title, \
     (SELECT group_concat(tag, char(31)) FROM tags WHERE photo = photos.id), \
     zone, xmp_lat, xmp_lon, xmp_ele, copyright, xmp_copyright";
const WIDTH: usize = 29;

/// The condition that a row has a place, from its sidecar or its EXIF.
const LOCATED: &str = "(xmp_lat IS NOT NULL OR lat IS NOT NULL)";

/// When a photo counts as taken in a listing, a search and the timeline: its own capture time, or
/// where it has none, as a RAW of a camera rawler does not know, the earliest of its partners, the
/// files of its folder that share its stem. [`Exif::taken`] stays its own, so none of this is
/// written anywhere.
///
/// Cut to its last dot, a path is its stem's, and all that begin with one lie together in `rel`.
const TAKEN: &str = "IFNULL(taken, (SELECT min(p.taken) FROM photos AS p, \
         (SELECT rtrim(photos.rel, replace(photos.rel, '.', '')) AS stem) \
     WHERE p.rel >= stem AND p.rel < substr(stem, 1, length(stem) - 1) || '/' \
         AND rtrim(p.rel, replace(p.rel, '.', '')) = stem))";

/// How many photos were taken on each day, for a timeline by year, month and day.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Timeline {
    /// Each day with photos, oldest first, and how many it has.
    pub days: Vec<(NaiveDate, u32)>,
    /// The photos with no capture time.
    pub undated: u32,
}

impl Timeline {
    /// How many photos each year has, oldest first.
    pub fn years(&self) -> Vec<(i32, u32)> {
        self.sum_by(|day| day.year())
    }

    /// How many photos each month has, as its year and month, oldest first.
    pub fn months(&self) -> Vec<((i32, u32), u32)> {
        self.sum_by(|day| (day.year(), day.month()))
    }

    /// `stacks` counted once each, as the grid shows them while it shows stacks, on the day of
    /// their first photo with a capture time, the top's where it has one.
    pub fn of_stacks(stacks: &[Stack]) -> Timeline {
        counted(stacks.iter().map(|stack| {
            let taken = stack.photos.iter().find_map(|p| p.exif.taken);
            taken.map(|t| t.date())
        }))
    }

    /// The days' counts summed over each run of days that share a `key`.
    fn sum_by<K: PartialEq>(&self, key: impl Fn(NaiveDate) -> K) -> Vec<(K, u32)> {
        let mut sums: Vec<(K, u32)> = Vec::new();
        for &(day, count) in &self.days {
            let key = key(day);
            match sums.last_mut() {
                Some((last, sum)) if *last == key => *sum += count,
                _ => sums.push((key, count)),
            }
        }
        sums
    }
}

/// A photo that shares its size with another, which a duplicates find hashes, and the blake3
/// hash its row keeps, `None` until one is read.
pub(crate) struct SameSize {
    pub rel: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub hash: Option<blake3::Hash>,
}

/// A photo the analysis pass has yet to look at, and for what: its `measures`, its `vector` or both.
pub(crate) struct Lacking {
    pub id: i64,
    pub rel: String,
    pub mtime_ns: i64,
    pub measures: bool,
    pub vector: bool,
}

/// The rendered photos the analysis pass has yet to measure, as the index `photos_unanalysed` holds
/// them.
const UNMEASURED: &str = "kind = 0 AND analysed_mtime_ns IS NOT mtime_ns";

/// One connection to a library's index.
pub struct Index {
    conn: Connection,
    /// What makes the vector of a search's words, `None` with content search off.
    words: Option<Box<Words>>,
    /// The user's tags as a suggestion last read them.
    #[cfg(feature = "content")]
    own: Option<suggest::OwnTags>,
}

/// Where the index of the library at `root` lives under `cache`: `index/<hash>.db`, the hash
/// taken of the canonical root, so two spellings of one folder share an index.
pub fn path_in(cache: &Path, root: &Path) -> Result<PathBuf> {
    let canonical = root
        .canonicalize()
        .map_err(|e| Error::io(root.display(), e))?;
    let hash = blake3::hash(canonical.as_os_str().as_encoded_bytes()).to_hex();
    Ok(cache.join("index").join(format!("{}.db", &hash[..16])))
}

impl Index {
    /// Open the index at `db`, making it where there is none, and deleting it first where it
    /// holds another schema version or is no SQLite file at all.
    pub fn open_at(db: &Path) -> Result<Index> {
        let failed = |e: rusqlite::Error| Error::Library(format!("{}: {e}", db.display()));
        let making = lock_folder(db)?;
        if let Some(why) = unusable(db) {
            tracing::info!("{}: {why}, building a new index", db.display());
            delete_db(db)?;
        }
        let mut conn = Connection::open(db).map_err(failed)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(failed)?;
        // From here on SQLite waits by itself, and a long write to one library holds up no other's.
        drop(making);
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(failed)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(failed)?;
        // Unicode lower case, which SQLite's own `lower()` gives ASCII alone: what a search
        // compares names, captions, tags and paths by (`filter`).
        conn.create_scalar_function(
            "fold",
            1,
            FunctionFlags::SQLITE_UTF8
                | FunctionFlags::SQLITE_DETERMINISTIC
                | FunctionFlags::SQLITE_INNOCUOUS,
            |ctx| Ok(ctx.get_raw(0).as_str_or_null()?.map(str::to_lowercase)),
        )
        .map_err(failed)?;
        // Asked again inside the transaction, which a second opener of a new file waits for.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(failed)?;
        if version(&tx).map_err(failed)? != SCHEMA_VERSION {
            tx.execute_batch(SCHEMA).map_err(failed)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(failed)?;
        }
        tx.commit().map_err(failed)?;
        Ok(Index {
            conn,
            words: None,
            #[cfg(feature = "content")]
            own: None,
        })
    }

    /// Every folder of the library, the root being `""`, sorted by path.
    pub fn folders(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT rel FROM folders ORDER BY rel")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every tag the photos have, the one on most of them first.
    pub fn tags(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag FROM tags GROUP BY tag ORDER BY count(*) DESC, tag")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The photos directly in `folder`, or with `below` in every folder under it too, that `q`
    /// matches, sorted by capture time, name and folder, the undated first. With a `shows:` those
    /// tagged with its words come before that and then the closest to them, to all of them together
    /// where there are several.
    pub fn photos(&self, folder: &str, below: bool, q: &Query) -> Result<Vec<Photo>> {
        let (cond, values, closest) = self.scope(folder, below, q)?;
        let sql = format!(
            "SELECT {COLUMNS} FROM photos WHERE {cond} ORDER BY {closest}{TAKEN}, name, folder"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), photo)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The photos of the whole library that `q` matches, each once with all its partners, whether
    /// `q` matches those too or not, its rendered file on top. They come by the capture time of their
    /// tops, the undated first, or with a `shows:` where [`photos`](Self::photos) has the closest file
    /// of each. A file holds its path, kind, size, times, stars and flag alone, all a tile shows, since
    /// whole rows of the files a search did not match took longer than the search.
    pub fn pairs(&self, q: &Query) -> Result<Vec<Stack>> {
        // One transaction, as each statement outside of one locks the file anew, which takes twice
        // as long as looking up a pair.
        let _read = self.conn.unchecked_transaction()?;
        let (cond, values, closest) = self.scope("", true, q)?;
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT rel FROM photos WHERE {cond} ORDER BY {closest}{TAKEN}, name, folder"
        ))?;
        let found = stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))?;
        let found: Vec<String> = found.collect::<rusqlite::Result<_>>()?;
        let mut stmt = self.conn.prepare_cached(
            "SELECT rel, kind, size, mtime_ns, taken, rating, flag FROM photos
             WHERE rel > ?1 || '.' AND rel < ?1 || '/'",
        )?;
        let mut seen = HashSet::new();
        let mut pairs = Vec::new();
        for rel in &found {
            if !seen.insert(stem(rel)) {
                continue;
            }
            let files = stmt.query_map([stem(rel)], |r| {
                let rating: u8 = r.get(5)?;
                Ok(Photo {
                    rel: r.get(0)?,
                    kind: kind_of(r.get(1)?),
                    size: r.get::<_, i64>(2)? as u64,
                    mtime_ns: r.get(3)?,
                    exif: Exif {
                        taken: r.get::<_, Option<i64>>(4)?.and_then(taken),
                        ..Default::default()
                    },
                    meta: Meta {
                        rating: (rating > 0).then_some(rating),
                        flag: flag_of(r.get(6)?),
                        ..Default::default()
                    },
                })
            })?;
            let mut photos: Vec<Photo> = files.collect::<rusqlite::Result<_>>()?;
            // `a.b.jpg` lies among the files of `a` too.
            photos.retain(|p| stem(&p.rel) == stem(rel));
            let first = photos.iter().filter_map(|p| p.exif.taken).min();
            photos.sort_by_key(|p| (p.kind != Kind::Image, p.exif.taken.or(first)));
            pairs.push(Stack { photos });
        }
        if closest.is_empty() {
            // The file found may be from another time than the top.
            pairs.sort_by_key(|pair| pair.photos.iter().find_map(|p| p.exif.taken));
        }
        Ok(pairs)
    }

    /// How many photos `q` matches on each day, in `folder` and every folder below it, `""`
    /// being the whole library.
    pub fn timeline(&self, folder: &str, q: &Query) -> Result<Timeline> {
        let (cond, values, _) = self.scope(folder, true, q)?;
        let sql = format!("SELECT {TAKEN} FROM photos WHERE {cond}");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))?;
        let rows: Vec<Option<i64>> = rows.collect::<rusqlite::Result<_>>()?;
        // A capture time is read as UTC, so its UTC date is the day the camera said.
        Ok(counted(
            (rows.into_iter()).map(|at| at.and_then(taken).map(|t| t.date())),
        ))
    }

    /// The photos in `folder` and every folder below it that `q` matches and that the analysis
    /// pass found blurred or badly exposed by `limits`, sorted by capture time, name and folder.
    pub fn suspects(&self, folder: &str, q: &Query, limits: &Thresholds) -> Result<Vec<Suspect>> {
        let (cond, mut values, _) = self.scope(folder, true, q)?;
        let mut param = |value: f64| {
            values.push(value.into());
            format!("?{}", values.len())
        };
        let (blur, clipped) = (param(limits.blur), param(limits.clipped));
        let (dark, bright) = (param(limits.dark), param(limits.bright));
        let sql = format!(
            "SELECT {COLUMNS}, sharpness < {blur} AS blurred,
                 highlights > {clipped} OR brightness > {bright} AS over,
                 shadows > {clipped} OR brightness < {dark} AS under
             FROM photos WHERE {cond} AND analysed_mtime_ns = mtime_ns AND (blurred OR over OR under)
             ORDER BY {TAKEN}, name, folder"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |r| {
            let reasons = [Reason::Blurred, Reason::Overexposed, Reason::Underexposed];
            let mut why = Vec::new();
            for (at, reason) in reasons.into_iter().enumerate() {
                if r.get::<_, Option<bool>>(WIDTH + at)? == Some(true) {
                    why.push(reason);
                }
            }
            Ok(Suspect {
                photo: photo(r)?,
                reasons: why,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The photo at `rel`, `None` where it has no row.
    pub fn photo_at(&self, rel: &str) -> Result<Option<Photo>> {
        let sql = format!("SELECT {COLUMNS} FROM photos WHERE rel = ?1");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        Ok(stmt.query_row([rel], photo).optional()?)
    }

    /// Whether some photo has `size` bytes and was taken at `taken`, in milliseconds since 1970 as if
    /// the camera's clock were UTC, or a second to either side, since EXIF names whole seconds and
    /// whether a camera cuts or rounds its own time to them is not known. Two shots of a burst whose
    /// files are of one size pass for each other.
    pub fn holds(&self, size: u64, taken: i64) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM photos WHERE size = ?1 AND taken BETWEEN ?2 AND ?3)",
        )?;
        let second = taken - taken.rem_euclid(1000);
        let around = [second.saturating_sub(1000), second.saturating_add(1000)];
        Ok(stmt.query_row([size as i64, around[0], around[1]], |r| r.get(0))?)
    }

    /// Each photo in `folder` and every folder below it that `q` matches and that has a place,
    /// as its path, latitude and longitude, the sidecar's place before the EXIF's.
    pub fn located(&self, folder: &str, q: &Query) -> Result<Vec<(String, f64, f64)>> {
        let (cond, values, _) = self.scope(folder, true, q)?;
        let sql = format!(
            "SELECT rel, IFNULL(xmp_lat, lat), IFNULL(xmp_lon, lon) FROM photos
             WHERE {cond} AND {LOCATED} ORDER BY {TAKEN}, name, folder"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The photos that share their size with another, newest first, which are all an exact
    /// duplicate can be, each with the blake3 hash kept of it. An empty file, such as a
    /// placeholder, is no photo's duplicate.
    pub(crate) fn same_size(&self) -> Result<Vec<SameSize>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT rel, size, mtime_ns, blake3 FROM photos WHERE size IN
                 (SELECT size FROM photos WHERE size > 0 GROUP BY size HAVING count(*) > 1)
             ORDER BY taken DESC, rel",
        )?;
        let rows = stmt.query_map([], |r| {
            let kept: Option<[u8; 32]> = r.get(3)?;
            Ok(SameSize {
                rel: r.get(0)?,
                size: r.get(1)?,
                mtime_ns: r.get(2)?,
                hash: kept.map(blake3::Hash::from_bytes),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keep each blake3 hash of `read`, a file's from a duplicates find, in its row while the row
    /// still holds the size and mtime it was read at.
    pub(crate) fn put_hashes(&mut self, read: &[&SameSize]) -> Result<()> {
        if read.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        let mut put = tx.prepare_cached(
            "UPDATE photos SET blake3 = ?4 WHERE rel = ?1 AND size = ?2 AND mtime_ns = ?3",
        )?;
        for file in read {
            let hash = file.hash.as_ref().map(|h| h.as_bytes().as_slice());
            put.execute(params![file.rel, file.size, file.mtime_ns, hash])?;
        }
        drop(put);
        tx.commit()?;
        Ok(())
    }

    /// Each measured photo that `q` matches, by its path and pHash, newest first.
    pub(crate) fn hashes(&self, q: &Query) -> Result<Vec<(String, u64)>> {
        let (cond, values, _) = self.scope("", true, q)?;
        let sql = format!(
            "SELECT rel, phash FROM photos
             WHERE analysed_mtime_ns = mtime_ns AND phash IS NOT NULL AND {cond}
             ORDER BY taken DESC, rel"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |r| {
            Ok((r.get(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The photos the analysis pass has yet to look at, for their measures and, with content search
    /// on, their vectors.
    // ponytail: no index can cover the store's table, which lies in another file, so with content
    // search on this looks every photo up, about 110 ms for 50,000. The pass asks once for each
    // burst of news.
    pub(crate) fn lacking(&self) -> Result<Vec<Lacking>> {
        let (vector, lacking) = match self.words {
            Some(_) => {
                let pending = vectors::pending();
                (pending.clone(), format!("({UNMEASURED}) OR ({pending})"))
            }
            None => ("0".to_string(), UNMEASURED.to_string()),
        };
        self.lacking_by(&format!(
            "SELECT id, rel, mtime_ns, {UNMEASURED}, {vector} FROM photos WHERE {lacking}"
        ))
    }

    /// What `sql` selects of each photo, as [`Lacking`] has it.
    fn lacking_by(&self, sql: &str) -> Result<Vec<Lacking>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(Lacking {
                id: r.get(0)?,
                rel: r.get(1)?,
                mtime_ns: r.get(2)?,
                measures: r.get(3)?,
                vector: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many photos the analysis pass has yet to measure.
    pub(crate) fn unanalysed_count(&self) -> Result<usize> {
        let sql = format!("SELECT count(*) FROM photos WHERE {UNMEASURED}");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let count: i64 = stmt.query_row([], |r| r.get(0))?;
        Ok(count as usize)
    }

    /// The stat each photo's row was written from, at `dir` and below, `""` being the library.
    pub(crate) fn stats_under(&self, dir: &str) -> Result<HashMap<String, Stat>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT rel, size, mtime_ns, xmp_mtime_ns FROM photos
             WHERE ?1 = '' OR folder = ?1 OR substr(folder, 1, length(?1) + 1) = ?1 || '/'",
        )?;
        let rows = stmt.query_map([dir], |r| Ok((r.get(0)?, stat(r, 1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The stat the row of the photo at `rel` was written from, `None` where it has none.
    pub(crate) fn stat(&self, rel: &str) -> Result<Option<Stat>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT size, mtime_ns, xmp_mtime_ns FROM photos WHERE rel = ?1")?;
        Ok(stmt.query_row([rel], |r| stat(r, 0)).optional()?)
    }

    /// Whether the folder `rel` has a row.
    pub(crate) fn has_folder(&self, rel: &str) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT 1 FROM folders WHERE rel = ?1")?;
        Ok(stmt.exists([rel])?)
    }

    /// The folder rows at `dir` and below, `dir` itself included.
    pub(crate) fn folders_under(&self, dir: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT rel FROM folders
             WHERE ?1 = '' OR rel = ?1 OR substr(rel, 1, length(?1) + 1) = ?1 || '/'",
        )?;
        let rows = stmt.query_map([dir], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Write `meta` into the row of the photo at `rel`, its sidecars' stamp now `xmp_mtime_ns`, so
    /// the watcher's news of those sidecars finds the row up to date. A photo with no row is left
    /// to the watcher's news.
    pub fn set_meta(&mut self, rel: &str, meta: &Meta, xmp_mtime_ns: Option<i64>) -> Result<()> {
        let tx = self.write_tx()?;
        let id: Option<i64> = tx
            .query_row(
                "UPDATE photos SET xmp_mtime_ns = ?2, rating = ?3, flag = ?4, label = ?5,
                 caption = ?6, title = ?7, xmp_lat = ?8, xmp_lon = ?9, xmp_ele = ?10,
                 xmp_copyright = ?11
                 WHERE rel = ?1 RETURNING id",
                params![
                    rel,
                    xmp_mtime_ns,
                    meta.rating.unwrap_or(0),
                    flag_code(meta.flag),
                    meta.label.map(label_code),
                    meta.caption,
                    meta.title,
                    meta.gps.map(|g| g.lat),
                    meta.gps.map(|g| g.lon),
                    meta.gps.and_then(|g| g.ele),
                    meta.copyright,
                ],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = id {
            put_tags(&tx, id, &meta.tags)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The condition that a row lies in `folder`, or with `below` in any folder under it too, and
    /// that `q` matches, with the values of its `?1` (the folder), `?2`…, and what an `ORDER BY` of
    /// them begins with ([`filter::condition`]).
    fn scope(&self, folder: &str, below: bool, q: &Query) -> Result<(String, Vec<Value>, String)> {
        let (cond, mut values, closest) = filter::condition(q, self.words.as_deref(), &self.conn)?;
        let place = match below {
            false => "folder = ?1",
            true => "(?1 = '' OR folder = ?1 OR substr(folder, 1, length(?1) + 1) = ?1 || '/')",
        };
        // The condition's own `?`s are numbered after the folder's `?1`.
        values.insert(0, folder.to_string().into());
        Ok((format!("{place} AND {cond}"), values, closest))
    }

    /// Begin a write transaction that takes the write lock at once, so contention waits under the
    /// busy timeout. A deferred one that reads first fails with `SQLITE_BUSY` on promotion
    /// without the busy handler ever running.
    pub fn write_tx(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    /// The connection, whose reads a library over WebDAV takes its own table through, the etags
    /// its rows were read at. That table lives and dies with the file, as the rows do.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// `dates` counted by the day each names, oldest first, those that name none apart.
fn counted(dates: impl Iterator<Item = Option<NaiveDate>>) -> Timeline {
    let (mut days, mut undated) = (BTreeMap::new(), 0);
    for date in dates {
        match date {
            Some(day) => *days.entry(day).or_insert(0) += 1,
            None => undated += 1,
        }
    }
    Timeline {
        days: days.into_iter().collect(),
        undated,
    }
}

/// Write the row of `file`, read as `exif` and `meta`, over any row it had.
pub fn put(tx: &Transaction, file: &File, exif: &Exif, meta: &Meta) -> Result<()> {
    let (folder, name) = file.rel.rsplit_once('/').unwrap_or(("", &file.rel));
    let id: i64 = tx
        .prepare_cached(
            "INSERT INTO photos(rel, folder, name, kind, size, mtime_ns, ino, xmp_mtime_ns, taken,
             make, model, lens, focal_mm, aperture, exposure_s, iso, lat, lon, orientation, width,
             height, rating, flag, label, caption, title, zone, xmp_lat, xmp_lon, xmp_ele,
             copyright, xmp_copyright)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
             ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32)
         ON CONFLICT(rel) DO UPDATE SET kind = excluded.kind, size = excluded.size,
             mtime_ns = excluded.mtime_ns, ino = excluded.ino,
             xmp_mtime_ns = excluded.xmp_mtime_ns, taken = excluded.taken,
             make = excluded.make, model = excluded.model, lens = excluded.lens,
             focal_mm = excluded.focal_mm, aperture = excluded.aperture,
             exposure_s = excluded.exposure_s, iso = excluded.iso, lat = excluded.lat,
             lon = excluded.lon, orientation = excluded.orientation, width = excluded.width,
             height = excluded.height, rating = excluded.rating, flag = excluded.flag,
             label = excluded.label, caption = excluded.caption, title = excluded.title,
             zone = excluded.zone, xmp_lat = excluded.xmp_lat, xmp_lon = excluded.xmp_lon,
             xmp_ele = excluded.xmp_ele, copyright = excluded.copyright,
             xmp_copyright = excluded.xmp_copyright,
             blake3 = CASE WHEN size = excluded.size AND mtime_ns = excluded.mtime_ns
                 THEN blake3 END
         RETURNING id",
        )?
        .query_row(
            params![
                file.rel,
                folder,
                name,
                kind_code(file.kind),
                file.stat.size as i64,
                file.stat.mtime_ns,
                file.ino as i64,
                file.stat.xmp_mtime_ns,
                exif.taken.map(|t| t.and_utc().timestamp_millis()),
                exif.make,
                exif.model,
                exif.lens,
                exif.focal_mm.map(f64::from),
                exif.aperture.map(f64::from),
                exif.exposure_s.map(f64::from),
                exif.iso,
                exif.gps.map(|g| g.0),
                exif.gps.map(|g| g.1),
                exif.orientation,
                exif.width,
                exif.height,
                meta.rating.unwrap_or(0),
                flag_code(meta.flag),
                meta.label.map(label_code),
                meta.caption,
                meta.title,
                exif.zone.map(|z| z.local_minus_utc()),
                meta.gps.map(|g| g.lat),
                meta.gps.map(|g| g.lon),
                meta.gps.and_then(|g| g.ele),
                exif.copyright,
                meta.copyright,
            ],
            |r| r.get(0),
        )?;
    put_tags(tx, id, &meta.tags)
}

/// Write what the analysis pass `measured` of the photo `id`, its file at `mtime_ns`, `None` for
/// a file it could not decode.
pub(crate) fn put_measures(
    tx: &Transaction,
    id: i64,
    mtime_ns: i64,
    measured: Option<&Measures>,
) -> Result<()> {
    tx.prepare_cached(
        "UPDATE photos SET analysed_mtime_ns = ?2, phash = ?3, sharpness = ?4, highlights = ?5,
         shadows = ?6, brightness = ?7 WHERE id = ?1",
    )?
    .execute(params![
        id,
        mtime_ns,
        measured.map(|m| m.phash as i64),
        measured.map(|m| m.sharpness),
        measured.map(|m| m.highlights),
        measured.map(|m| m.shadows),
        measured.map(|m| m.brightness),
    ])?;
    Ok(())
}

/// Delete the row of the photo at `rel`, and its tags.
pub fn remove(tx: &Transaction, rel: &str) -> Result<()> {
    tx.prepare_cached("DELETE FROM tags WHERE photo IN (SELECT id FROM photos WHERE rel = ?1)")?
        .execute([rel])?;
    tx.prepare_cached("DELETE FROM photos WHERE rel = ?1")?
        .execute([rel])?;
    Ok(())
}

/// Record that the folder `rel` is there, or with `there` false that it is gone.
pub fn put_folder(tx: &Transaction, rel: &str, there: bool) -> Result<()> {
    let sql = match there {
        true => "INSERT OR IGNORE INTO folders(rel) VALUES (?1)",
        false => "DELETE FROM folders WHERE rel = ?1",
    };
    tx.prepare_cached(sql)?.execute([rel])?;
    Ok(())
}

/// Replace the tags of the photo `id` with `tags`.
fn put_tags(tx: &Transaction, id: i64, tags: &[String]) -> Result<()> {
    tx.prepare_cached("DELETE FROM tags WHERE photo = ?1")?
        .execute([id])?;
    let mut insert = tx.prepare_cached("INSERT INTO tags(photo, tag) VALUES (?1, ?2)")?;
    for tag in tags {
        insert.execute(params![id, tag])?;
    }
    Ok(())
}

/// The folder of the database at `db`, made where there is none and locked until the answer is
/// dropped, since SQLite does not wait for a lock while it turns a new file to WAL. One that takes
/// no lock is `None`.
fn lock_folder(db: &Path) -> Result<Option<std::fs::File>> {
    let folder = db.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(folder).map_err(|e| Error::io(folder.display(), e))?;
    let locked = std::fs::File::open(folder).and_then(|folder| folder.lock().map(|()| folder));
    Ok(locked.ok())
}

/// Delete the database at `db` with its WAL.
fn delete_db(db: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut path = db.as_os_str().to_owned();
        path.push(suffix);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Error::io(Path::new(&path).display(), e));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Why the file at `db` is no index this build can use, if it is not: a header or schema SQLite
/// cannot read, or the tables of another schema version. `None` for a new or empty file.
fn unusable(db: &Path) -> Option<String> {
    let conn = Connection::open(db).ok()?;
    let tables = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
        r.get::<_, i64>(0)
    });
    match tables {
        Err(e) => Some(format!("it does not read ({e})")),
        Ok(0) => None,
        Ok(_) => match version(&conn) {
            Ok(SCHEMA_VERSION) => None,
            Ok(v) => Some(format!(
                "it holds schema {v}, this build reads {SCHEMA_VERSION}"
            )),
            Err(e) => Some(format!("it does not read ({e})")),
        },
    }
}

fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
}

fn stat(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Stat> {
    Ok(Stat {
        size: r.get::<_, i64>(at)? as u64,
        mtime_ns: r.get(at + 1)?,
        xmp_mtime_ns: r.get(at + 2)?,
    })
}

/// A row read in [`COLUMNS`]' order.
// An added field of `Exif` or `Meta` keeps its default until the index stores it.
#[allow(clippy::needless_update)]
fn photo(r: &rusqlite::Row) -> rusqlite::Result<Photo> {
    let real =
        |at: usize| -> rusqlite::Result<_> { Ok(r.get::<_, Option<f64>>(at)?.map(|v| v as f32)) };
    let lat: Option<f64> = r.get(12)?;
    let lon: Option<f64> = r.get(13)?;
    let rating: u8 = r.get(17)?;
    let tags: Option<String> = r.get(22)?;
    let xmp_lat: Option<f64> = r.get(24)?;
    let xmp_lon: Option<f64> = r.get(25)?;
    let xmp_ele: Option<f64> = r.get(26)?;
    Ok(Photo {
        rel: r.get(0)?,
        kind: kind_of(r.get(1)?),
        size: r.get::<_, i64>(2)? as u64,
        mtime_ns: r.get(3)?,
        exif: Exif {
            taken: r.get::<_, Option<i64>>(4)?.and_then(taken),
            zone: r.get::<_, Option<i32>>(23)?.and_then(FixedOffset::east_opt),
            make: r.get(5)?,
            model: r.get(6)?,
            lens: r.get(7)?,
            copyright: r.get(27)?,
            focal_mm: real(8)?,
            aperture: real(9)?,
            exposure_s: real(10)?,
            iso: r.get(11)?,
            gps: lat.zip(lon),
            orientation: r.get(14)?,
            width: r.get(15)?,
            height: r.get(16)?,
            ..Default::default()
        },
        meta: Meta {
            rating: (rating > 0).then_some(rating),
            flag: flag_of(r.get(18)?),
            label: r.get::<_, Option<i64>>(19)?.and_then(label_of),
            tags: tags.map_or_else(Vec::new, |t| t.split('\u{1f}').map(String::from).collect()),
            caption: r.get(20)?,
            title: r.get(21)?,
            copyright: r.get(28)?,
            gps: xmp_lat.zip(xmp_lon).map(|(lat, lon)| Gps {
                lat,
                lon,
                ele: xmp_ele,
            }),
            ..Default::default()
        },
    })
}

/// The path of a photo up to its extension, which its partners share.
fn stem(rel: &str) -> &str {
    rel.rsplit_once('.').map_or(rel, |(stem, _)| stem)
}

fn taken(ms: i64) -> Option<NaiveDateTime> {
    DateTime::from_timestamp_millis(ms).map(|t| t.naive_utc())
}

fn kind_code(kind: Kind) -> i64 {
    match kind {
        Kind::Image => 0,
        Kind::Raw => 1,
        Kind::Video => 2,
    }
}

fn kind_of(code: i64) -> Kind {
    match code {
        1 => Kind::Raw,
        2 => Kind::Video,
        _ => Kind::Image,
    }
}

fn flag_code(flag: Flag) -> i64 {
    match flag {
        Flag::None => 0,
        Flag::Pick => 1,
        Flag::Reject => 2,
    }
}

fn flag_of(code: i64) -> Flag {
    match code {
        1 => Flag::Pick,
        2 => Flag::Reject,
        _ => Flag::None,
    }
}

fn label_code(label: Label) -> i64 {
    match label {
        Label::Red => 1,
        Label::Yellow => 2,
        Label::Green => 3,
        Label::Blue => 4,
        Label::Purple => 5,
    }
}

fn label_of(code: i64) -> Option<Label> {
    Some(match code {
        1 => Label::Red,
        2 => Label::Yellow,
        3 => Label::Green,
        4 => Label::Blue,
        5 => Label::Purple,
        _ => return None,
    })
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Error {
        Error::Library(format!("the index: {e}"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Write a row for a photo at `rel` with `exif`, of the kind its extension names, as a walk
    /// would have read it.
    pub(crate) fn put_image(index: &mut Index, rel: &str, exif: &Exif) {
        let file = File {
            rel: rel.to_string(),
            kind: Kind::of(Path::new(rel)).unwrap_or(Kind::Image),
            stat: Stat {
                size: 1,
                mtime_ns: 1,
                xmp_mtime_ns: None,
            },
            ino: 1,
        };
        let tx = index.write_tx().unwrap();
        put(&tx, &file, exif, &Meta::default()).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn the_timeline_counts_photos_a_day_month_and_year() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let taken = |at: &str, make: &str| Exif {
            taken: Some(NaiveDateTime::parse_from_str(at, "%Y-%m-%d %H:%M").unwrap()),
            make: make.to_string(),
            ..Default::default()
        };
        put_image(&mut index, "a.jpg", &taken("2025-08-03 06:15", "Canon"));
        put_image(&mut index, "b.jpg", &taken("2025-08-03 23:59", "FUJIFILM"));
        put_image(&mut index, "c.jpg", &taken("2025-08-29 12:00", "Canon"));
        put_image(&mut index, "d.jpg", &taken("2026-01-01 00:00", "Canon"));
        put_image(&mut index, "scan.png", &Exif::default());

        let timeline = index.timeline("", &Query::default()).unwrap();
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert_eq!(
            timeline.days,
            [
                (day(2025, 8, 3), 2),
                (day(2025, 8, 29), 1),
                (day(2026, 1, 1), 1)
            ]
        );
        assert_eq!(timeline.months(), [((2025, 8), 3), ((2026, 1), 1)]);
        assert_eq!(timeline.years(), [(2025, 3), (2026, 1)]);
        assert_eq!(timeline.undated, 1);
        let canon = index.timeline("", &Query::parse("camera:canon")).unwrap();
        assert_eq!(
            (canon.years(), canon.undated),
            (vec![(2025, 2), (2026, 1)], 0)
        );
        let count = |q: &str| index.photos("", true, &Query::parse(q)).unwrap().len();
        assert_eq!((count("taken:none"), count("-taken:none")), (1, 4));
    }

    /// Times the timeline's count of 50,000 photos, half of them CR3s beside their JPEGs, and
    /// the stacks worked out from every photo, as the timeline counts them while stacks show.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn timeline_of_50000_photos() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let start = NaiveDateTime::parse_from_str("2025-01-01 00:00", "%Y-%m-%d %H:%M").unwrap();
        let tx = index.write_tx().unwrap();
        for i in 0..25_000 {
            for (ext, kind) in [("JPG", Kind::Image), ("CR3", Kind::Raw)] {
                let file = File {
                    rel: format!("{}/IMG_{i:05}.{ext}", i / 500),
                    kind,
                    stat: Stat {
                        size: 1,
                        mtime_ns: 1,
                        xmp_mtime_ns: None,
                    },
                    ino: 1,
                };
                let exif = Exif {
                    taken: (kind == Kind::Image).then(|| start + chrono::Duration::seconds(i * 97)),
                    model: "R6".to_string(),
                    ..Default::default()
                };
                put(&tx, &file, &exif, &Meta::default()).unwrap();
            }
        }
        tx.commit().unwrap();
        let started = std::time::Instant::now();
        let counted = index.timeline("", &Query::default()).unwrap();
        let counted_ms = started.elapsed().as_secs_f64() * 1000.0;
        let started = std::time::Instant::now();
        let photos = index.photos("", true, &Query::default()).unwrap();
        let stacks = crate::stack::stacks(photos, std::time::Duration::from_secs(1));
        Timeline::of_stacks(&stacks);
        let stacked_ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "bench timeline 50000 photos counted {counted_ms:.0} ms undated={} stacked {stacked_ms:.0} ms stacks={}",
            counted.undated,
            stacks.len()
        );
    }

    /// A CR3 without a time of its own counts, is found and is sorted by its JPEG's, and while
    /// stacks show the pair and the burst it starts count once.
    #[test]
    fn a_raw_takes_its_partners_day_and_a_stack_counts_once() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let at = |t: &str| Exif {
            taken: NaiveDateTime::parse_from_str(&format!("2025-08-03 {t}"), "%Y-%m-%d %H:%M:%S")
                .ok(),
            model: "R6".to_string(),
            ..Default::default()
        };
        put_image(&mut index, "a/IMG_1.JPG", &at("10:00:00"));
        put_image(&mut index, "a/IMG_1.CR3", &Exif::default());
        put_image(&mut index, "a/IMG_2.JPG", &at("10:00:01"));
        // Neither stem is its own, though one begins like it and it begins like the other.
        put_image(&mut index, "a/IMG_10.CR3", &Exif::default());
        put_image(&mut index, "a/IMG_10.b.JPG", &at("10:00:09"));
        let day = NaiveDate::from_ymd_opt(2025, 8, 3).unwrap();

        let files = index.timeline("", &Query::default()).unwrap();
        assert_eq!((files.days, files.undated), (vec![(day, 4)], 1));
        let found = |q: &str| -> Vec<String> {
            let photos = index.photos("a", false, &Query::parse(q)).unwrap();
            photos.into_iter().map(|p| p.rel[2..].to_string()).collect()
        };
        let dated = ["IMG_1.CR3", "IMG_1.JPG", "IMG_2.JPG", "IMG_10.b.JPG"];
        assert_eq!(found("taken:2025-08-03"), dated);
        assert_eq!(found("taken:none"), ["IMG_10.CR3"]);
        assert_eq!(found(""), [&["IMG_10.CR3"], &dated[..]].concat());
        let photos = index.photos("", true, &Query::default()).unwrap();
        assert_eq!(photos[1].exif.taken, None, "its own time stays unsaid");
        let stacks = crate::stack::stacks(photos, std::time::Duration::from_secs(1));
        let stacked = Timeline::of_stacks(&stacks);
        assert_eq!((stacked.days, stacked.undated), (vec![(day, 2)], 1));
    }

    #[test]
    fn a_search_that_one_file_of_a_pair_matches_finds_the_whole_pair() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        for (rel, second) in [
            ("a/1.JPG", Some(0)),
            // Started before the next photo and written after it.
            ("a/1.MOV", Some(2)),
            ("a/2.CR3", None),
            ("a/2.JPG", Some(1)),
            // Neither the stem nor the folder is the pair's.
            ("a/2.b.JPG", Some(3)),
            ("b/2.JPG", Some(4)),
        ] {
            let day = NaiveDate::from_ymd_opt(2025, 8, 3).unwrap();
            let taken = second.and_then(|s| day.and_hms_opt(10, 0, s));
            let exif = Exif {
                taken,
                ..Default::default()
            };
            put_image(&mut index, rel, &exif);
        }
        let found = |q: &str| -> Vec<String> {
            let pairs = index.pairs(&Query::parse(q)).unwrap();
            let rels = |pair: Stack| pair.photos.into_iter().map(|p| p.rel).collect::<Vec<_>>();
            pairs.into_iter().map(|p| rels(p).join(" ")).collect()
        };
        let all = ["a/1.JPG a/1.MOV", "a/2.JPG a/2.CR3", "a/2.b.JPG", "b/2.JPG"];
        assert_eq!(found(""), all);
        assert_eq!(found("-kind:image"), all[..2]);
        assert_eq!(found("kind:raw"), all[1..2]);
        assert_eq!(found("-kind:raw"), all);
        assert_eq!(found("path:a/2"), all[1..3]);
    }

    /// A photo of the camera's card is known by its size and the second it was taken, which the
    /// camera counts in milliseconds, whatever the library calls it.
    #[test]
    fn a_photo_is_held_by_its_size_and_its_second() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let taken = DateTime::from_timestamp_millis(1_754_203_436_000).unwrap();
        let exif = Exif {
            taken: Some(taken.naive_utc()),
            ..Default::default()
        };
        // Of one byte.
        put_image(&mut index, "trip/renamed.jpg", &exif);
        put_image(&mut index, "undated.jpg", &Exif::default());
        let holds = |size, taken| index.holds(size, taken).unwrap();
        for ms in [0, 250, 999, 1500, -1] {
            assert!(holds(1, 1_754_203_436_000 + ms), "{ms} ms off");
        }
        assert!(!holds(2, 1_754_203_436_250));
        assert!(!holds(1, 1_754_203_438_000) && !holds(1, 1_754_203_434_999));
        // What a camera says is not trusted to be a time.
        assert!(!holds(u64::MAX, i64::MAX));
    }

    /// A listing leaves out a hidden folder below it, with the folders inside that one, while the
    /// hidden folder itself or one inside it lists its own photos, and a folder that only begins
    /// like the hidden one or differs from it by case stays, which a typed `folder:` finds too.
    #[test]
    fn a_listing_leaves_out_the_hidden_folders_below_it() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        for rel in [
            "a/x.jpg",
            "a/h/y.jpg",
            "a/h/s/z.jpg",
            "a/h/t/w.jpg",
            "a/hh/v.jpg",
            "a/H/u.jpg",
        ] {
            put_image(&mut index, rel, &Exif::default());
        }
        let hidden = ["a/h".to_string(), "a/h/t".to_string()];
        let listed = |folder: &str| {
            let q = Query::default().hiding(&hidden, folder);
            let mut rels: Vec<String> = (index.photos(folder, true, &q).unwrap().into_iter())
                .map(|p| p.rel)
                .collect();
            rels.sort();
            rels
        };
        assert_eq!(listed(""), ["a/H/u.jpg", "a/hh/v.jpg", "a/x.jpg"]);
        assert_eq!(listed("a"), ["a/H/u.jpg", "a/hh/v.jpg", "a/x.jpg"]);
        assert_eq!(listed("a/h"), ["a/h/s/z.jpg", "a/h/y.jpg"]);
        assert_eq!(listed("a/h/s"), ["a/h/s/z.jpg"]);
        assert_eq!(listed("a/h/t"), ["a/h/t/w.jpg"]);
        let counted = index
            .timeline("", &Query::default().hiding(&hidden, ""))
            .unwrap();
        assert_eq!(counted.undated, 3);
        let typed = index.photos("", true, &Query::parse("folder:A/h"));
        assert_eq!(typed.unwrap().len(), 4);
    }

    #[test]
    fn the_photos_left_to_analyse_are_counted_until_measured() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        put_image(&mut index, "a.jpg", &Exif::default());
        put_image(&mut index, "b.jpg", &Exif::default());
        assert_eq!(index.unanalysed_count().unwrap(), 2);
        let first = index.lacking().unwrap().remove(0);
        assert!(first.measures && !first.vector);
        let tx = index.write_tx().unwrap();
        put_measures(&tx, first.id, first.mtime_ns, None).unwrap();
        tx.commit().unwrap();
        assert_eq!(index.unanalysed_count().unwrap(), 1);
    }

    #[test]
    fn photos_alike_in_capture_time_and_name_come_by_folder() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let exif = Exif {
            taken: NaiveDateTime::parse_from_str("2025-08-03 06:15", "%Y-%m-%d %H:%M").ok(),
            ..Default::default()
        };
        put_image(&mut index, "b/x.jpg", &exif);
        put_image(&mut index, "a/x.jpg", &exif);
        let photos = index.photos("", true, &Query::default()).unwrap();
        let rels: Vec<&str> = photos.iter().map(|p| p.rel.as_str()).collect();
        assert_eq!(rels, ["a/x.jpg", "b/x.jpg"]);
    }

    /// Two windows, or a window and a command, make one library's index at the same time.
    #[test]
    fn many_open_a_new_index_at_once() {
        for _ in 0..100 {
            let cache = tempfile::tempdir().unwrap();
            let db = &cache.path().join("index/a.db");
            std::thread::scope(|s| {
                for at in 0..8 {
                    s.spawn(move || {
                        let mut index = Index::open_at(db).unwrap();
                        let tx = index.write_tx().unwrap();
                        put_folder(&tx, &at.to_string(), true).unwrap();
                        tx.commit().unwrap();
                    });
                }
            });
            // None made it anew under another.
            assert_eq!(Index::open_at(db).unwrap().folders().unwrap().len(), 8);
        }
    }

    #[test]
    fn the_tags_come_by_how_many_photos_have_them() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        for (rel, tags) in [
            ("a.jpg", &["sea", "boat"][..]),
            ("b.jpg", &["sea"]),
            ("c.jpg", &["Alps"]),
        ] {
            put_image(&mut index, rel, &Exif::default());
            let meta = Meta {
                tags: tags.iter().map(|t| t.to_string()).collect(),
                ..Default::default()
            };
            index.set_meta(rel, &meta, None).unwrap();
        }
        assert_eq!(index.tags().unwrap(), ["sea", "Alps", "boat"]);
    }

    #[test]
    fn a_sidecars_copyright_goes_before_the_exifs_which_shows_again_without_it() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("i.db")).unwrap();
        let exif = Exif {
            copyright: "camera".to_string(),
            ..Default::default()
        };
        put_image(&mut index, "a.jpg", &exif);
        for (sidecars, shown) in [("", "camera"), ("mine", "mine"), ("", "camera")] {
            let meta = Meta {
                copyright: sidecars.to_string(),
                ..Default::default()
            };
            index.set_meta("a.jpg", &meta, None).unwrap();
            let photo = &index.photos("", true, &Query::default()).unwrap()[0];
            assert_eq!(photo.copyright(), shown);
        }
    }

    #[test]
    fn a_schema_mismatch_or_damage_rebuilds_the_index() {
        let cache = tempfile::tempdir().unwrap();
        let db = cache.path().join("index/a.db");
        let index = Index::open_at(&db).unwrap();
        index
            .conn
            .execute("INSERT INTO folders(rel) VALUES ('x')", [])
            .unwrap();
        index
            .conn
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        drop(index);
        let index = Index::open_at(&db).unwrap();
        assert_eq!(index.folders().unwrap(), Vec::<String>::new());
        assert_eq!(version(&index.conn).unwrap(), SCHEMA_VERSION);
        drop(index);

        std::fs::write(&db, b"not an index, as a disk's damage leaves one").unwrap();
        let index = Index::open_at(&db).unwrap();
        assert_eq!(index.folders().unwrap(), Vec::<String>::new());
    }
}
