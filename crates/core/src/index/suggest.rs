//! Suggested tags, from how close a photo's vector lies to those of the user's tags and of a list
//! of words. The figures beside the rules are of 2026-12-25, on photos the rules were not chosen on.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{OptionalExtension, params};

use super::Index;
use super::vectors::{HASH, Vector, bytes, closeness};
use crate::{Error, Result};

/// The words a photo may be tagged with, a line each with its names in the languages of the first
/// line, whose first makes the vector. Behind the blank line come the species.
///
/// No word may stand in it twice, in whichever language. Gorilla and monkey are left out for good,
/// since image models are known to put them on people.
const LIST: &str = include_str!("words.tsv");

/// The cosine a photo's vector and a word's lie over where the word is suggested. Three in four were
/// right on 60 photos looked at. Going by the captions of 900 it is 62 % at 1.4 words a photo, with
/// none for a third of the photos, and 0.09 gave 2.6 words a photo of which 54 % were right.
const WORD: f64 = 0.10;

/// How far the closest species leads every other one where its name is suggested. It named 26 % of
/// the listed species' photos rightly and 2 % wrongly, where the closest alone was wrong on 43 %.
const LEAD: f64 = 0.02;

/// The cosine a photo's vector and the mean of a tag's photos lie over where the tag is suggested.
/// Tags put on photos at random never came up, and those of lookalike species, ten of them tagged,
/// on 10 % of the birds of other species.
const OWN: f64 = 0.90;

/// The photos a tag needs to be suggested by them, as the mean of fewer is mostly their own.
const PHOTOS: usize = 3;

/// The suggestions a photo gets at most.
const MOST: usize = 5;

/// The user's tags in lower case, and when they were read ([`Index::version`]).
pub(super) type OwnTags = ((i64, i64, u64), BTreeMap<String, Own>);

/// One of the user's tags, whatever its case.
#[derive(Default)]
pub(super) struct Own {
    /// As it was first met.
    tag: String,
    uses: usize,
    /// The files behind [`sum`](Self::sum), so a RAW and its JPEG count once.
    files: HashSet<Vec<u8>>,
    /// Their vectors, each at the length 1, added up.
    sum: Vec<f32>,
}

impl Index {
    /// The words of the list the store has nothing on yet.
    pub(crate) fn lacking_words(&self) -> Result<Vec<&'static str>> {
        let made = self.words()?;
        let (_, words, species) = parse(LIST);
        let words = words.into_iter().chain(species).map(|names| names[0]);
        Ok(words.filter(|word| !made.contains_key(*word)).collect())
    }

    /// Keep the vectors of `made`, empty for a word the model fails on, which is then left alone.
    pub(crate) fn put_words(&mut self, made: &[(&str, Option<Vector>)]) -> Result<()> {
        let tx = self.write_tx()?;
        for (word, vector) in made {
            // Another library may have made the same word's meanwhile.
            tx.prepare_cached("INSERT OR IGNORE INTO content.words(word, vector) VALUES (?1, ?2)")?
                .execute(params![word, vector.as_ref().map_or_else(Vec::new, bytes)])?;
        }
        Ok(tx.commit()?)
    }

    fn words(&self) -> Result<HashMap<String, Vec<u8>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT word, vector FROM content.words")?;
        let words = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(words.collect::<rusqlite::Result<_>>()?)
    }

    /// See [`Library::suggested_tags`](crate::library::Library::suggested_tags).
    pub(crate) fn suggested_tags(&mut self, rel: &str, language: &str) -> Result<Vec<String>> {
        self.suggest(LIST, rel, language)
    }

    /// The tags to suggest for the photo at `rel`, the words among them from `list`.
    fn suggest(&mut self, list: &str, rel: &str, language: &str) -> Result<Vec<String>> {
        if self.words.is_none() {
            return Err(Error::ContentOff);
        }
        let photo = self.conn.query_row(
            &format!(
                "SELECT photo, hash, vector FROM content.vectors
                 JOIN (SELECT id AS photo, {HASH} AS file FROM photos WHERE rel = ?1) ON hash = file
                 WHERE vector != x''"
            ),
            [rel],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        );
        let Some((id, file, vector)): Option<(i64, Vec<u8>, Vec<u8>)> = photo.optional()? else {
            return Ok(Vec::new());
        };
        let mut has = HashSet::new();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag FROM tags WHERE photo = ?1")?;
        for tag in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            let tag = tag?.to_lowercase();
            has.extend(tag.split('/').map(String::from));
            has.insert(tag);
        }
        drop(stmt);
        let made = self.words()?;
        let own = self.own_tags()?;
        let photo = unit(&vector);
        let mut close: Vec<(f64, &Own)> = (own.iter())
            .filter(|(tag, _)| !has.contains(*tag) && !has.contains(last(tag)))
            .filter_map(|(_, own)| Some((own.closeness(&photo, &file)?, own)))
            .filter(|(close, _)| *close > OWN)
            .collect();
        close.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut tags: Vec<String> = close.into_iter().map(|(_, own)| own.tag.clone()).collect();
        has.extend(tags.iter().map(|tag| last(tag).to_lowercase()));

        let (languages, words, species) = parse(list);
        let language = languages.iter().position(|l| *l == language).unwrap_or(0);
        let mut close = by_closeness(&words, &made, &vector);
        let named = by_closeness(&species, &made, &vector);
        // Until every species has its vector the closest may not be known.
        if species.iter().all(|names| made.contains_key(names[0]))
            && let Some(best) = named.first()
            && named.get(1).is_none_or(|next| best.0 - next.0 > LEAD)
        {
            close.push(*best);
            close.sort_by(|a, b| b.0.total_cmp(&a.0));
        }
        for (_, names) in close.into_iter().take_while(|(close, _)| *close > WORD) {
            let lower: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
            if lower.iter().any(|name| has.contains(name)) {
                continue;
            }
            let users = (own.iter())
                .filter(|(tag, _)| lower.iter().any(|name| name == last(tag)))
                .max_by_key(|(_, own)| own.uses);
            tags.push(users.map_or(names[language].to_string(), |(_, own)| own.tag.clone()));
        }
        tags.truncate(MOST);
        Ok(tags)
    }

    /// The user's tags with the vectors of their photos, kept until anything is written to the index
    /// or the store, as reading 300 tags of 10,000 photos among 50,000 takes some 170 ms.
    fn own_tags(&mut self) -> Result<&BTreeMap<String, Own>> {
        let version = self.version()?;
        let own = match self.own.take() {
            Some(own) if own.0 == version => own,
            _ => (version, self.read_own_tags()?),
        };
        Ok(&self.own.insert(own).1)
    }

    /// What moves on with any change of the index or the store, by another connection or this one.
    fn version(&self) -> Result<(i64, i64, u64)> {
        let of = |db| (self.conn).pragma_query_value(Some(db), "data_version", |r| r.get(0));
        Ok((of("main")?, of("content")?, self.conn.total_changes()))
    }

    fn read_own_tags(&self) -> Result<BTreeMap<String, Own>> {
        let mut own: BTreeMap<String, Own> = BTreeMap::new();
        // Each photo once with all its tags, as fetching its vector takes most of the time.
        let mut stmt = self.conn.prepare(&format!(
            "SELECT tags, hash, vector
             FROM (SELECT photo, group_concat(tag, char(31)) AS tags FROM tags GROUP BY photo)
             CROSS JOIN photos ON photos.id = photo
             LEFT JOIN content.vectors ON hash = {HASH} AND vector != x''"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let tags: String = row.get(0)?;
            let hash: Option<Vec<u8>> = row.get(1)?;
            let vector: Option<Vec<u8>> = row.get(2)?;
            let file = hash.zip(vector.map(|vector| unit(&vector)));
            for tag in tags.split('\u{1f}') {
                let own = own.entry(tag.to_lowercase()).or_insert_with(|| Own {
                    tag: tag.to_string(),
                    ..Own::default()
                });
                own.uses += 1;
                if let Some((hash, vector)) = &file
                    && own.files.insert(hash.clone())
                {
                    own.sum.resize(vector.len(), 0.0);
                    (own.sum.iter_mut().zip(vector)).for_each(|(sum, v)| *sum += v);
                }
            }
        }
        Ok(own)
    }
}

impl Own {
    /// The cosine of the angle between `photo`, the vector of `file` at the length 1, and the mean of
    /// the tag's photos without that one, `None` where they are fewer than [`PHOTOS`].
    fn closeness(&self, photo: &[f32], file: &[u8]) -> Option<f64> {
        let itself = self.files.contains(file);
        if self.files.len() - usize::from(itself) < PHOTOS {
            return None;
        }
        let dot = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(a, b)| a * b).sum() };
        let (along, square) = (dot(photo, &self.sum), dot(&self.sum, &self.sum));
        // The photo's own part in both, which would only say that it is like itself.
        let part = if itself { 1.0 } else { 0.0 };
        let square = square - part * (2.0 * along - 1.0);
        Some(f64::from((along - part) / square.sqrt()))
    }
}

/// A word of the list by its names, in the order of the list's languages.
type Names<'a> = Vec<&'a str>;

/// The languages of `list`, its words and its species.
fn parse(list: &str) -> (Vec<&str>, Vec<Names<'_>>, Vec<Names<'_>>) {
    let mut lines = list.lines().map(|line| line.split('\t').collect());
    let languages = lines.next().unwrap_or_default();
    let words = (lines.by_ref()).take_while(|names: &Names| !names[0].is_empty());
    let words = words.collect();
    (languages, words, lines.collect())
}

/// `words` that have a vector in `made`, the closest to `photo` first.
fn by_closeness<'a, 'b>(
    words: &'a [Names<'b>],
    made: &HashMap<String, Vec<u8>>,
    photo: &[u8],
) -> Vec<(f64, &'a Names<'b>)> {
    let mut close: Vec<_> = (words.iter())
        .filter_map(|names| Some((closeness(photo, made.get(names[0])?)?, names)))
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0));
    close
}

/// The last part of a tag, which names it without what it is nested in.
fn last(tag: &str) -> &str {
    tag.rsplit('/').next().unwrap_or(tag)
}

/// `vector` as the store's blob holds it at the length 1, so each photo weighs the same in a mean.
fn unit(vector: &[u8]) -> Vec<f32> {
    let values = vector.iter().map(|&v| i32::from(v as i8));
    let length = (values.clone().map(|v| v * v).sum::<i32>() as f32).sqrt();
    values.map(|v| v as f32 / length).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::vectors::tests::{ID, colour, fill, open};
    use super::super::{File, Stat, content_path_in, put, put_vector};
    use super::*;
    use crate::photo::{Exif, Kind, Meta};

    const WORDS: &str = "en\tde\nred\tRot\nsea\tMeer\n\nkite\tMilan\nrobin\tRotkehlchen\n";
    const RED: [i8; 3] = [127, 0, 0];
    const BLUE: [i8; 3] = [0, 0, 127];

    /// Put a photo of `rgb` with `tags` into `index`, `rel` standing for its file's bytes too.
    fn photo(index: &mut Index, rel: &str, rgb: [i8; 3], tags: &[&str]) {
        let tx = index.write_tx().unwrap();
        let file = File {
            rel: rel.to_string(),
            kind: Kind::of(Path::new(rel)).unwrap(),
            stat: Stat {
                size: 1,
                mtime_ns: 1,
                xmp_mtime_ns: None,
            },
            ino: 1,
        };
        let meta = Meta {
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            ..Default::default()
        };
        put(&tx, &file, &Exif::default(), &meta).unwrap();
        let id = "SELECT id FROM photos WHERE rel = ?1";
        let id = tx.query_row(id, [rel], |r| r.get(0)).unwrap();
        // A RAW beside its JPEG has no vector.
        if file.kind == Kind::Image {
            let hash = blake3::hash(rel.as_bytes());
            put_vector(&tx, id, 1, &hash, Some(&colour(rgb))).unwrap();
        }
        tx.commit().unwrap();
    }

    /// An index with the store and the words of [`WORDS`] made but the robin's.
    fn index(cache: &Path) -> Index {
        let mut index = open(cache, "a.db");
        let made = [("red", RED), ("sea", BLUE), ("kite", [120, 40, 0])];
        let made = made.map(|(word, rgb)| (word, Some(colour(rgb))));
        index.put_words(&made).unwrap();
        index
    }

    #[test]
    fn words_come_closest_first_in_the_language_asked_for() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = index(cache.path());
        photo(&mut index, "red.jpg", RED, &[]);
        photo(&mut index, "violet.jpg", [60, 0, 127], &[]);
        photo(&mut index, "green.jpg", [0, 127, 0], &[]);
        photo(&mut index, "clip.mp4", RED, &[]);
        let suggest =
            |index: &mut Index, rel, language| index.suggest(WORDS, rel, language).unwrap();
        assert_eq!(suggest(&mut index, "violet.jpg", "en"), ["sea", "red"]);
        assert_eq!(suggest(&mut index, "violet.jpg", "de"), ["Meer", "Rot"]);
        assert_eq!(suggest(&mut index, "violet.jpg", "fr"), ["sea", "red"]);
        for none in ["clip.mp4", "gone.jpg"] {
            assert_eq!(suggest(&mut index, none, "en"), [""; 0], "{none}");
        }
        // The kite waits for the robin, and is named where it leads it.
        assert_eq!(suggest(&mut index, "red.jpg", "en"), ["red"]);
        let robin = |index: &mut Index, rgb| {
            index
                .conn
                .execute("DELETE FROM content.words WHERE word = 'robin'", [])
                .unwrap();
            index.put_words(&[("robin", Some(colour(rgb)))]).unwrap();
        };
        robin(&mut index, [120, 0, 45]);
        assert_eq!(suggest(&mut index, "red.jpg", "en"), ["red"], "as close");
        robin(&mut index, [100, 0, 100]);
        assert_eq!(suggest(&mut index, "red.jpg", "en"), ["red", "kite"]);
        assert_eq!(suggest(&mut index, "green.jpg", "de"), ["Milan"]);
    }

    #[test]
    fn a_users_tag_comes_from_three_photos_on_and_before_the_words() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = index(cache.path());
        photo(&mut index, "new.jpg", RED, &["Neu"]);
        photo(&mut index, "1.jpg", RED, &["Reise/Abend", "Neu"]);
        photo(&mut index, "2.jpg", [127, 20, 0], &["Reise/Abend", "Neu"]);
        // The RAW of a pair is no photo more, and the photo itself does not count for its own.
        photo(&mut index, "2.CR3", RED, &["Reise/Abend"]);
        let suggest = |index: &mut Index, rel| index.suggest(WORDS, rel, "de").unwrap();
        assert_eq!(suggest(&mut index, "new.jpg"), ["Rot"]);
        // As the worker writes it, through a connection of its own.
        let mut other = open(cache.path(), "a.db");
        photo(&mut other, "3.jpg", [127, 0, 20], &["reise/abend"]);
        photo(&mut index, "4.jpg", BLUE, &["See", "Reise"]);
        assert_eq!(suggest(&mut index, "new.jpg"), ["Reise/Abend", "Rot"]);
        assert_eq!(suggest(&mut index, "4.jpg"), ["Meer"]);
        assert_eq!(
            suggest(&mut index, "2.CR3"),
            ["Rot"],
            "the JPEG's, but what the RAW has"
        );
    }

    #[test]
    fn a_users_tag_stands_in_for_its_word_and_what_the_photo_has_is_left_out() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = index(cache.path());
        photo(&mut index, "a.jpg", RED, &[]);
        photo(&mut index, "b.jpg", BLUE, &["Farben/rot", "Orte/SEA/Kiel"]);
        for language in ["en", "de"] {
            let mut suggest = |rel| index.suggest(WORDS, rel, language).unwrap();
            assert_eq!(suggest("a.jpg"), ["Farben/rot"]);
            assert_eq!(suggest("b.jpg"), [""; 0], "the sea is a part of its tag");
        }
        // Suggested by its photos too it comes once.
        for rel in ["c.jpg", "d.jpg", "e.jpg"] {
            photo(&mut index, rel, RED, &["Farben/Rot"]);
        }
        assert_eq!(index.suggest(WORDS, "a.jpg", "en").unwrap(), ["Farben/rot"]);
        assert_eq!(index.suggest(WORDS, "c.jpg", "en").unwrap(), [""; 0]);
    }

    #[test]
    fn a_store_from_before_the_words_gains_them_and_keeps_its_vectors() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = open(cache.path(), "a.db");
        photo(&mut index, "a.jpg", RED, &[]);
        index.conn.execute("DROP TABLE content.words", []).unwrap();
        drop(index);
        let mut index = open(cache.path(), "a.db");
        assert!(index.has_vector(&blake3::hash(b"a.jpg")).unwrap());
        let lacking = index.lacking_words().unwrap();
        let made: Vec<_> = lacking.iter().map(|word| (*word, None)).collect();
        index.put_words(&made[1..]).unwrap();
        assert_eq!(
            index.lacking_words().unwrap(),
            lacking[..1],
            "failed ones are let be"
        );
    }

    #[test]
    fn the_list_names_each_word_once_in_every_language() {
        let (languages, words, species) = parse(LIST);
        assert_eq!(languages, ["en", "de"]);
        assert!(!words.is_empty() && !species.is_empty());
        let mut seen = HashSet::new();
        for names in words.iter().chain(&species) {
            assert_eq!(names.len(), languages.len(), "{names:?}");
            // Some are the same in both.
            let names: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
            for name in names {
                assert!(!name.is_empty() && seen.insert(name.clone()), "{name}");
            }
        }
    }

    /// Times the suggestions for a photo among 50,000, of which 10,000 have three of 300 tags each.
    #[test]
    #[ignore = "a timing, run with --release --ignored --nocapture"]
    fn suggested_in_50000_photos() {
        let cache = tempfile::tempdir().unwrap();
        let mut index = Index::open_at(&cache.path().join("a.db")).unwrap();
        let db = content_path_in(cache.path(), ID);
        index.attach_content(&db, |_| Ok([1; 768])).unwrap();
        fill(&mut index, &["JPG"], 50_000);
        let words = index.lacking_words().unwrap();
        let words: Vec<_> = words.iter().map(|word| (*word, Some([1; 768]))).collect();
        index.put_words(&words).unwrap();
        let tag = "INSERT INTO tags SELECT id, 'tag ' || ((id / 5 * (?1 * 2 + 1) + ?1) % 300)
                   FROM photos WHERE id % 5 = 0";
        for nth in 0..3 {
            assert_eq!(index.conn.execute(tag, [nth]).unwrap(), 10_000);
        }
        assert_eq!(index.own_tags().unwrap().len(), 300);
        index.own = None;
        let ms: Vec<f64> = (0..20)
            .map(|_| {
                let started = std::time::Instant::now();
                index.suggested_tags("0/IMG_00001.JPG", "de").unwrap();
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        let best = ms.iter().copied().fold(f64::MAX, f64::min);
        println!("bench suggested first {:.0} ms, best {best:.0} ms", ms[0]);
    }
}
