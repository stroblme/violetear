//! A [`Query`] as one SQL condition on a `photos` row, its values bound and never spliced in.
//!
//! Texts are compared by `instr` on `fold`ed columns, so a `%` or `_` a user types is a character
//! like any other, and a tag or folder is matched by `substr`, which has no wildcards either.

use rusqlite::types::Value;

use super::{flag_code, kind_code, label_code};
use crate::query::{Query, Term};

/// `q` as a condition and the values its `?2`, `?3`… take, in order: the statement it goes into
/// binds `?1` itself.
pub(super) fn condition(q: &Query) -> (String, Vec<Value>) {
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
            Term::Text(phrase) => text(&param(phrase.to_lowercase().into())),
        };
        // `IS NOT TRUE` and not `NOT`, which leaves out the rows whose column is NULL too: an
        // undated photo is no photo of 2026, so `-taken:2026` keeps it.
        conds.push(match filter.negated {
            true => format!("({cond}) IS NOT TRUE"),
            false => format!("({cond})"),
        });
    }
    match conds.is_empty() {
        true => ("1".to_string(), values),
        false => (conds.join(" AND "), values),
    }
}

/// The photo's name, title, caption, camera or one of its tags holds the folded text at `p`.
fn text(p: &str) -> String {
    format!(
        "(instr(fold(name), {p}) OR instr(fold(title), {p}) OR instr(fold(caption), {p}) \
         OR instr(fold(make), {p}) OR instr(fold(model), {p}) \
         OR EXISTS (SELECT 1 FROM tags WHERE photo = photos.id AND instr(fold(tag), {p})))"
    )
}
