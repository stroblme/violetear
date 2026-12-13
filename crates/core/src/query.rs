//! A search as one text with qualifiers, as `rating:>=4 tag:beach taken:2026 -flag:reject`.

use std::ops::RangeInclusive;

use chrono::NaiveDate;

use crate::photo::{Flag, Kind, Label};

/// A parsed search: the words that are no qualifier and the filters, all of which must hold.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    /// What is left once the qualifiers are taken out, matched against path, caption and tags.
    pub text: String,
    pub filters: Vec<Filter>,
}

/// One qualifier, `negated` by a leading `-`.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub negated: bool,
    pub term: Term,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    /// `rating:>=3` or `rating:2`, as the stars it takes, 0 being unrated.
    Rating(RangeInclusive<u8>),
    /// `flag:pick`, `flag:reject` or `flag:none`.
    Flag(Flag),
    /// `label:red`.
    Label(Label),
    /// `tag:a/b`, the tag or one nested under it.
    Tag(String),
    /// `taken:2026-05` or `taken:2026-05-01..2026-05-14`, as the days it spans.
    Taken(RangeInclusive<NaiveDate>),
    /// `camera:`, a piece of the make or model.
    Camera(String),
    /// `path:`, a piece of the path relative to the library root.
    Path(String),
    /// `kind:raw`.
    Kind(Kind),
}

impl Query {
    /// Read `text` into its words and qualifiers.
    pub fn parse(_text: &str) -> Query {
        Query::default()
    }
}
