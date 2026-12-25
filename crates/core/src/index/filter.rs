//! A [`Query`] as one SQL condition on a `photos` row, its values bound and never spliced in.
//!
//! Texts are compared by `instr` on `fold`ed columns, so a `%` or `_` a user types is a character
//! like any other, and a tag or folder is matched by `substr`, which has no wildcards either.

use rusqlite::types::Value;

use super::vectors::{HASH, Words, bytes};
use super::{flag_code, kind_code, label_code};
use crate::query::{Query, Term};
use crate::{Error, Result};

/// The cosine a photo's vector and the words' lie over where the photo shows what they say, which
/// only takes the tail off a list that has the closest first. Of 900 captioned web photos and some
/// 120 searches in each language it kept 86 % of the photos whose captions name the thing in
/// English and 80 % in German, and listed 8 % of all. Among 100 photos 1 % of the searches for
/// something they show ended empty, where 0.07 left 6 % empty in English and 9 % in German
/// (2026-12-25).
const CUTOFF: f64 = 0.05;

/// `q` as a condition, the values its `?2`, `?3`… take, in order, as the statement it goes into
/// binds `?1` itself, and how close a photo comes to what `q` wants shown, `None` where it wants
/// nothing shown. `words` makes the vector of a `shows:`, `None` with content search off.
///
/// The words' vectors are made here and bound, so each is made once a statement, and an error of
/// `words` stays what it is, where one raised inside an SQL function comes back as its text alone.
pub(super) fn condition(
    q: &Query,
    words: Option<&Words>,
) -> Result<(String, Vec<Value>, Option<String>)> {
    let mut shown = Vec::new();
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
                    "taken >= {} AND taken < {}",
                    param(ms(*days.start())),
                    param(ms(after))
                )
            }
            Term::Undated => "taken IS NULL".to_string(),
            Term::Camera(camera) => {
                let p = param(camera.to_lowercase().into());
                format!("instr(fold(make), {p}) OR instr(fold(model), {p})")
            }
            Term::Path(path) => format!("instr(fold(rel), {})", param(path.to_lowercase().into())),
            Term::Folder(folder) => {
                let folder = folder.to_lowercase();
                let below = param(format!("{folder}/").into());
                format!(
                    "fold(folder) = {} OR substr(fold(folder), 1, length({below})) = {below}",
                    param(folder.into())
                )
            }
            Term::Kind(kind) => format!("kind = {}", param(kind_code(*kind).into())),
            Term::Shows(text) => {
                let vector = words.ok_or(Error::ContentOff)?(text)?;
                let closeness = format!(
                    "closeness((SELECT vector FROM content.vectors WHERE hash = {HASH}), {})",
                    param(bytes(&vector).into())
                );
                let cond = format!("{closeness} > {CUTOFF}");
                if !filter.negated {
                    shown.push(closeness);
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
    let closeness = (!shown.is_empty()).then(|| shown.join(" + "));
    Ok((cond, values, closeness))
}

/// The photo's name, title, caption, camera or one of its tags holds the folded text at `p`.
fn text(p: &str) -> String {
    format!(
        "(instr(fold(name), {p}) OR instr(fold(title), {p}) OR instr(fold(caption), {p}) \
         OR instr(fold(make), {p}) OR instr(fold(model), {p}) \
         OR EXISTS (SELECT 1 FROM tags WHERE photo = photos.id AND instr(fold(tag), {p})))"
    )
}
