//! A [`Query`] as one SQL condition on a `photos` row, its values bound and never spliced in.
//!
//! Texts are compared by `instr` on `fold`ed columns, so a `%` or `_` a user types is a character
//! like any other, and a tag or folder is matched by `substr`, which has no wildcards either.

use std::collections::HashSet;

use rusqlite::Connection;
use rusqlite::types::Value;

use super::vectors::{HASH, Words, bytes, shifted, tagged};
use super::{TAKEN, flag_code, kind_code, label_code};
use crate::query::{Query, Term};
use crate::{Error, Result};

/// The cosine a photo's vector and the words' lie over where the photo shows what they say, which
/// only takes the tail off a list that has the closest first. Of 900 captioned web photos and some
/// 120 searches in each language it kept 86 % of the photos whose captions name the thing in
/// English and 80 % in German, and listed 8 % of all. Among 100 photos 1 % of the searches for
/// something they show ended empty, where 0.07 left 6 % empty in English and 9 % in German
/// (2026-12-25).
const CUTOFF: f64 = 0.05;

/// The part of the cosine that another photo of a tag can be expected to have ([`shifted`]) over
/// which a search for the tag lists a photo, where that is more than the [`CUTOFF`]. It kept 99 % of
/// the photos of 157 bird species and listed 9 % of a mixed library by a German name, where the words
/// alone list 24 %. Twelve names such as "Holiday 2025", each on ten photos at random, listed 23 to
/// 26 % on average, and 23 % by their words alone (2026-12-25).
const LIKE: f64 = 0.6;

/// `q` as a condition, the values its `?2`, `?3`… take, in order, as the statement it goes into
/// binds `?1` itself, and what its `ORDER BY` begins with for the photos that show best what `q`
/// wants to come first. `words` makes the vector of a `shows:`, `None` with content search off.
///
/// The photos with a tag of the words of a `shows:` come first and need no vector, as the user said
/// what they show, and the others by the words' vector moved towards theirs. A `-shows:` leaves the
/// tagged ones out too and goes by the words alone for the rest.
///
/// The words' vectors are made here and bound, so each is made once a statement, and an error of
/// `words` stays what it is, where one raised inside an SQL function comes back as its text alone.
pub(super) fn condition(
    q: &Query,
    words: Option<&Words>,
    conn: &Connection,
) -> Result<(String, Vec<Value>, String)> {
    let (mut said, mut close) = (Vec::new(), Vec::new());
    let mut values = Vec::new();
    let mut param = |value: Value| {
        values.push(value);
        format!("?{}", values.len() + 1)
    };
    let mut conds: Vec<String> = (q.text.split_whitespace())
        .map(|word| text(&param(word.to_lowercase().into())))
        .collect();
    for filter in &q.filters {
        let cond = match &filter.term {
            Term::Rating(stars) => format!(
                "rating BETWEEN {} AND {}",
                param(i64::from(*stars.start()).into()),
                param(i64::from(*stars.end()).into())
            ),
            Term::Flag(flag) => format!("flag = {}", param(flag_code(*flag).into())),
            Term::Label(label) => format!("label = {}", param(label_code(*label).into())),
            Term::Tag(tag) => {
                let tag = tag.to_lowercase();
                let nested = param(format!("{tag}/").into());
                format!(
                    "EXISTS (SELECT 1 FROM tags WHERE photo = photos.id AND (fold(tag) = {} \
                     OR substr(fold(tag), 1, length({nested})) = {nested}))",
                    param(tag.into())
                )
            }
            Term::Taken(days) => {
                let ms = |day: chrono::NaiveDate| {
                    Value::from(
                        day.and_time(chrono::NaiveTime::MIN)
                            .and_utc()
                            .timestamp_millis(),
                    )
                };
                let after = days.end().succ_opt().unwrap_or(*days.end());
                format!(
                    "{TAKEN} BETWEEN {} AND {} - 1",
                    param(ms(*days.start())),
                    param(ms(after))
                )
            }
            Term::Undated => format!("{TAKEN} IS NULL"),
            Term::Camera(camera) => {
                let p = param(camera.to_lowercase().into());
                format!("instr(fold(make), {p}) OR instr(fold(model), {p})")
            }
            Term::Path(path) => format!("instr(fold(rel), {})", param(path.to_lowercase().into())),
            Term::Folder(folder) => {
                let (held, folder) = match filter.exact {
                    true => ("folder", folder.clone()),
                    false => ("fold(folder)", folder.to_lowercase()),
                };
                let below = param(format!("{folder}/").into());
                format!(
                    "{held} = {} OR substr({held}, 1, length({below})) = {below}",
                    param(folder.into())
                )
            }
            Term::Kind(kind) => format!("kind = {}", param(kind_code(*kind).into())),
            Term::Shows(text) => {
                let vector = words.ok_or(Error::ContentOff)?(text)?;
                let tags = named(conn, text)?;
                let (vector, another) = match filter.negated || tags.is_empty() {
                    true => (bytes(&vector), 0.0),
                    false => shifted(conn, &vector, &tags)?,
                };
                let closeness = format!(
                    "closeness((SELECT vector FROM content.vectors WHERE hash = {HASH}), {})",
                    param(vector.into())
                );
                let mut cond = format!("{closeness} > {}", CUTOFF.max(LIKE * another));
                if !filter.negated {
                    close.push(closeness);
                }
                if !tags.is_empty() {
                    let tags: Vec<String> = tags.into_iter().map(|t| param(t.into())).collect();
                    let has = format!("({})", tagged(&tags.join(", ")));
                    cond = format!("{has} OR {cond}");
                    if !filter.negated {
                        said.push(has);
                    }
                }
                cond
            }
            Term::Text(phrase) => text(&param(phrase.to_lowercase().into())),
        };
        // `IS NOT TRUE` and not `NOT`, which leaves out the rows whose column is NULL too: an
        // undated photo is no photo of 2026, so `-taken:2026` keeps it, and `-shows:` keeps one
        // that has no vector yet.
        conds.push(match filter.negated {
            true => format!("({cond}) IS NOT TRUE"),
            false => format!("({cond})"),
        });
    }
    let cond = match conds.is_empty() {
        true => "1".to_string(),
        false => conds.join(" AND "),
    };
    let sums = [said, close].into_iter().filter(|sum| !sum.is_empty());
    let first = sums.map(|sum| format!("{} DESC, ", sum.join(" + ")));
    Ok((cond, values, first.collect()))
}

/// The user's tags that are `words` or end in them behind a `/`, whatever the case. They are compared
/// here, since a library has few tags beside the photos that have them.
fn named(conn: &Connection, words: &str) -> Result<Vec<String>> {
    let folded = |tag: &str| format!("/{}", tag.to_lowercase());
    let mut stmt = conn.prepare_cached("SELECT tag FROM tags")?;
    let tags = stmt.query_map([], |r| r.get(0))?;
    // `SELECT DISTINCT` takes 11 ms for 40,000 rows, five times as long as reading them.
    let mut tags: HashSet<String> = tags.collect::<rusqlite::Result<_>>()?;
    tags.retain(|tag| folded(tag).ends_with(&folded(words)));
    Ok(tags.into_iter().collect())
}

/// The photo's name, title, caption, camera or one of its tags holds the folded text at `p`.
fn text(p: &str) -> String {
    format!(
        "(instr(fold(name), {p}) OR instr(fold(title), {p}) OR instr(fold(caption), {p}) \
         OR instr(fold(make), {p}) OR instr(fold(model), {p}) \
         OR EXISTS (SELECT 1 FROM tags WHERE photo = photos.id AND instr(fold(tag), {p})))"
    )
}
