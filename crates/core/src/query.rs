//! A search as one text with qualifiers, as `rating:>=4 tag:beach taken:2026 -flag:reject`.
//!
//! Every token that is no qualifier is a word of the text, and each word has to be in the
//! photo's name, title, caption, tags or camera. A quoted token is one text whatever it says, its
//! quotes taken off, which is how a phrase or a text that reads as a qualifier is looked for. A
//! `-` leaves out what a qualifier or a quoted text names, and before anything else it is text. A
//! name this does not know is text (`IMG:`), and so is a known one with a value it cannot read
//! (`rating:lots`), while a known one with nothing after it yet (`tag:` as it is typed) is passed
//! over. Qualifier names are read in any case.

use std::ops::RangeInclusive;

use chrono::{Months, NaiveDate};

use crate::photo::{Flag, Kind, Label};

/// A parsed search: the words that are no qualifier and the filters, all of which must hold.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    /// The words left once the qualifiers are taken out, one space between them, each matched
    /// against name, title, caption, tags and camera.
    pub text: String,
    pub filters: Vec<Filter>,
}

/// One qualifier or quoted text, `negated` by a leading `-`.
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
    /// `"a phrase"`, matched whole where the text's words are matched.
    Text(String),
}

/// The qualifier names, as a query writes them.
const NAMES: [&str; 8] = [
    "rating", "flag", "label", "tag", "taken", "camera", "path", "kind",
];

impl Query {
    /// Read `text` into its words and qualifiers.
    pub fn parse(text: &str) -> Query {
        let mut query = Query::default();
        let mut words = Vec::new();
        for token in tokens(text) {
            let term = match token.qualifier {
                _ if token.quoted => Some(Term::Text(token.text.clone())),
                Some(name) => match token.text.split_once(':') {
                    Some((_, "")) => continue,
                    Some((_, value)) => term(name, value),
                    None => None,
                },
                None => None,
            };
            match term {
                Some(Term::Text(t)) if t.is_empty() => {}
                Some(term) => query.filters.push(Filter {
                    negated: token.negated,
                    term,
                }),
                None if token.negated => words.push(format!("-{}", token.text)),
                None => words.push(token.text),
            }
        }
        query.text = words.join(" ");
        query
    }
}

/// One whitespace-separated token of a query.
#[derive(Debug, Default)]
struct Token {
    /// Written with a `-` before it, which `text` leaves out.
    negated: bool,
    /// As typed, less a quoted token's quotes and a quoted qualifier value's.
    text: String,
    /// It opened with a quote, so it is text whatever it says.
    quoted: bool,
    /// The qualifier it names, lower case, `None` for text.
    qualifier: Option<&'static str>,
}

/// Cut `q` at whitespace. A token that opens with a quote is held together up to its closing quote
/// or the end of the query, and so is a qualifier's quoted value (`tag:"places/New York"`).
fn tokens(q: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut rest = q;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return out;
        }
        let mut token = Token::default();
        // A `-` alone is text, which the token's own text then starts with.
        if let Some(after) = rest.strip_prefix('-')
            && after.starts_with(|c: char| !c.is_whitespace())
        {
            token.negated = true;
            rest = after;
        }
        if let Some(after) = rest.strip_prefix('"') {
            let (inside, after) = quoted(after);
            (token.quoted, token.text, rest) = (true, inside, after);
        } else if let Some((name, value)) = rest.split_once(':')
            && let Some(known) = name_of(name)
        {
            token.qualifier = Some(known);
            if let Some(after) = value.strip_prefix('"') {
                let (inside, after) = quoted(after);
                (token.text, rest) = (format!("{name}:{inside}"), after);
            }
        }
        // What follows up to the next whitespace is the token's too, as typed.
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        token.text.push_str(&rest[..end]);
        rest = &rest[end..];
        out.push(token);
    }
}

/// What a quote encloses, up to its closing quote or the end of `s`, and what follows it.
fn quoted(s: &str) -> (String, &str) {
    let (inside, after) = s.split_once('"').unwrap_or((s, ""));
    (inside.to_string(), after)
}

/// The qualifier `name` is, in any case, where it is one.
fn name_of(name: &str) -> Option<&'static str> {
    (!name.contains(char::is_whitespace))
        .then(|| NAMES.iter().find(|n| n.eq_ignore_ascii_case(name)))
        .flatten()
        .copied()
}

/// The term the qualifier `name` makes of `value`, `None` where the value does not read.
fn term(name: &str, value: &str) -> Option<Term> {
    let word = value.to_ascii_lowercase();
    Some(match name {
        "rating" => Term::Rating(rating(value)?),
        "flag" => Term::Flag(match word.as_str() {
            "pick" => Flag::Pick,
            "reject" => Flag::Reject,
            "none" => Flag::None,
            _ => return None,
        }),
        "label" => Term::Label(match word.as_str() {
            "red" => Label::Red,
            "yellow" => Label::Yellow,
            "green" => Label::Green,
            "blue" => Label::Blue,
            "purple" => Label::Purple,
            _ => return None,
        }),
        "tag" => Term::Tag(value.to_string()),
        "taken" => Term::Taken(match value.split_once("..") {
            Some((from, to)) => *span(from)?.start()..=*span(to)?.end(),
            None => span(value)?,
        }),
        "camera" => Term::Camera(value.to_string()),
        "path" => Term::Path(value.to_string()),
        "kind" => Term::Kind(match word.as_str() {
            "image" => Kind::Image,
            "raw" => Kind::Raw,
            "video" => Kind::Video,
            _ => return None,
        }),
        _ => return None,
    })
}

/// The stars `3`, `>=3`, `>3`, `<=2`, `<2` or `1..3` take, 0 to 5.
fn rating(value: &str) -> Option<RangeInclusive<u8>> {
    let stars = |s: &str| s.parse::<u8>().ok().filter(|n| *n <= 5);
    Some(if let Some((from, to)) = value.split_once("..") {
        stars(from)?..=stars(to)?
    } else if let Some(n) = value.strip_prefix(">=") {
        stars(n)?..=5
    } else if let Some(n) = value.strip_prefix("<=") {
        0..=stars(n)?
    } else if let Some(n) = value.strip_prefix('>') {
        stars(n)?.checked_add(1).filter(|n| *n <= 5)?..=5
    } else if let Some(n) = value.strip_prefix('<') {
        0..=stars(n)?.checked_sub(1)?
    } else {
        let n = stars(value)?;
        n..=n
    })
}

/// The days a year (`2026`), a month (`2026-05`) or a day (`2026-05-03`) spans.
fn span(value: &str) -> Option<RangeInclusive<NaiveDate>> {
    let mut parts = value.split('-').map(str::parse::<u32>);
    let year = i32::try_from(parts.next()?.ok()?).ok()?;
    let month = parts.next().transpose().ok()?;
    let day = parts.next().transpose().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(match (month, day) {
        (None, _) => NaiveDate::from_ymd_opt(year, 1, 1)?..=NaiveDate::from_ymd_opt(year, 12, 31)?,
        (Some(month), None) => {
            let first = NaiveDate::from_ymd_opt(year, month, 1)?;
            first..=(first + Months::new(1)).pred_opt()?
        }
        (Some(month), Some(day)) => {
            let day = NaiveDate::from_ymd_opt(year, month, day)?;
            day..=day
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn only(negated: bool, term: Term) -> Query {
        Query {
            text: String::new(),
            filters: vec![Filter { negated, term }],
        }
    }

    #[test]
    fn a_query_reads_into_words_and_qualifiers() {
        let text = |t: &str| Query {
            text: t.to_string(),
            filters: Vec::new(),
        };
        let cases = [
            ("", text("")),
            ("  beach   sunset ", text("beach sunset")),
            ("rating:3", only(false, Term::Rating(3..=3))),
            ("RATING:>=3", only(false, Term::Rating(3..=5))),
            ("rating:>3", only(false, Term::Rating(4..=5))),
            ("rating:<2", only(false, Term::Rating(0..=1))),
            ("rating:1..3", only(false, Term::Rating(1..=3))),
            ("rating:9", text("rating:9")),
            ("flag:pick", only(false, Term::Flag(Flag::Pick))),
            ("-flag:reject", only(true, Term::Flag(Flag::Reject))),
            ("label:Red", only(false, Term::Label(Label::Red))),
            (
                "tag:places/beach",
                only(false, Term::Tag("places/beach".into())),
            ),
            (
                r#"tag:"places/New York""#,
                only(false, Term::Tag("places/New York".into())),
            ),
            (
                "taken:2026",
                only(false, Term::Taken(day(2026, 1, 1)..=day(2026, 12, 31))),
            ),
            (
                "taken:2026-02",
                only(false, Term::Taken(day(2026, 2, 1)..=day(2026, 2, 28))),
            ),
            (
                "taken:2026-05-03",
                only(false, Term::Taken(day(2026, 5, 3)..=day(2026, 5, 3))),
            ),
            (
                "taken:2025-08..2026-01",
                only(false, Term::Taken(day(2025, 8, 1)..=day(2026, 1, 31))),
            ),
            ("taken:soon", text("taken:soon")),
            ("camera:fuji", only(false, Term::Camera("fuji".into()))),
            ("path:Alps", only(false, Term::Path("Alps".into()))),
            ("kind:raw", only(false, Term::Kind(Kind::Raw))),
            (r#"-"red eye""#, only(true, Term::Text("red eye".into()))),
            (r#""rating:5""#, only(false, Term::Text("rating:5".into()))),
            ("-word", text("-word")),
            ("- a", text("- a")),
            ("IMG:1 tag:", text("IMG:1")),
        ];
        for (input, want) in cases {
            assert_eq!(Query::parse(input), want, "{input:?}");
        }
        let both = Query::parse("lisbon rating:>=4 pixel");
        assert_eq!(both.text, "lisbon pixel");
        assert_eq!(both.filters.len(), 1);
    }
}
