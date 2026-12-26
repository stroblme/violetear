//! A search as one text with qualifiers, as `rating:>=4 tag:beach taken:2026 -flag:reject`.
//!
//! The qualifiers are `rating:`, `flag:`, `label:`, `tag:` (the tag or one nested under it),
//! `taken:` (a year, a month, a day, a span `a..b`, the last days, weeks, months or years up to
//! today as `last-30-days`, or `none` for no capture time), `camera:`, `path:` (a piece of the path), `folder:` (the folder or one
//! below it, from the library root), `kind:` and `shows:` (words for what the photo shows, once
//! content search is on).
//!
//! Every token that is no qualifier is a word of the text, and each word has to be in the
//! photo's name, title, caption, tags or camera. A quoted token is one text whatever it says, its
//! quotes taken off, which is how a phrase or a text that reads as a qualifier is looked for. A
//! `-` leaves out what a qualifier or a quoted text names, and before anything else it is text. A
//! name this does not know is text (`IMG:`), and so is a known one with a value it cannot read
//! (`rating:lots`), while a known one with nothing after it yet (`tag:` as it is typed) is passed
//! over. Qualifier names are read in any case.

use std::ops::RangeInclusive;

use chrono::{Days, Local, Months, NaiveDate};

use crate::photo::{Flag, Kind, Label};

/// A parsed search: the words that are no qualifier and the filters, all of which must hold.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Query {
    /// The words left once the qualifiers are taken out, one space between them, each matched
    /// against name, title, caption, tags and camera.
    pub text: String,
    pub filters: Vec<Filter>,
}

/// One qualifier or quoted text, `negated` by a leading `-`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Filter {
    pub negated: bool,
    /// Whether a folder matches by its case too, as a hidden one does and a typed one does not. A
    /// host's server of a version before leaves it unread and folds case.
    #[serde(default)]
    pub exact: bool,
    pub term: Term,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Term {
    /// `rating:>=3` or `rating:2`, as the stars it takes, 0 being unrated.
    Rating(RangeInclusive<u8>),
    /// `flag:pick`, `flag:reject` or `flag:none`.
    Flag(Flag),
    /// `label:red`.
    Label(Label),
    /// `tag:a/b`, the tag or one nested under it.
    Tag(String),
    /// `taken:2026-05`, `taken:2026-05-01..2026-05-14` or `taken:last-30-days`, as the days it
    /// spans, the last of them today.
    Taken(RangeInclusive<NaiveDate>),
    /// `taken:none`, a photo with no capture time.
    Undated,
    /// `camera:`, a piece of the make or model.
    Camera(String),
    /// `path:`, a piece of the path relative to the library root.
    Path(String),
    /// `folder:2025/Alps`, the folder or one below it, from the library root.
    Folder(String),
    /// `kind:raw`.
    Kind(Kind),
    /// `shows:"dog on a beach"`, what the photo shows in the user's own words.
    Shows(String),
    /// `"a phrase"`, matched whole where the text's words are matched.
    Text(String),
}

/// The qualifier names, as a query writes them.
const NAMES: [&str; 10] = [
    "rating", "flag", "label", "tag", "taken", "camera", "path", "folder", "kind", "shows",
];

impl Query {
    /// This query leaving out each of `hidden`, folders hidden from the grid, that lies below
    /// `folder`, with the folders inside it, as a listing of `folder` does, while one of them or a
    /// folder inside it lists its own photos.
    pub fn hiding(mut self, hidden: &[String], folder: &str) -> Query {
        let below = |h: &str| match folder {
            "" => !h.is_empty(),
            folder => h
                .strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/')),
        };
        self.filters
            .extend(hidden.iter().filter(|h| below(h)).map(|h| Filter {
                negated: true,
                exact: true,
                term: Term::Folder(h.clone()),
            }));
        self
    }

    /// Read `text` into its words and qualifiers.
    pub fn parse(text: &str) -> Query {
        let mut query = Query::default();
        let mut words = Vec::new();
        for token in tokens(text) {
            let term = match token.qualifier {
                _ if token.quoted => Some(Term::Text(token.text.clone())),
                Some(name) => match token.text.split_once(':') {
                    // Not typed yet, as the blank before a word to show is, while a path may hold one.
                    Some((_, "")) => continue,
                    Some((_, words)) if name == "shows" && words.trim().is_empty() => continue,
                    Some((_, value)) => term(name, value),
                    None => None,
                },
                None => None,
            };
            match term {
                Some(Term::Text(t)) if t.is_empty() => {}
                Some(term) => query.filters.push(Filter {
                    negated: token.negated,
                    exact: false,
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

/// Whether `query` asks for what the photos show, or leaves it out, which only content search
/// answers.
pub fn shows(query: &Query) -> bool {
    (query.filters.iter()).any(|f| matches!(f.term, Term::Shows(_)))
}

/// Whether the index answers `query` with the closest match first and not in capture order.
pub fn ranks(query: &Query) -> bool {
    (query.filters.iter()).any(|f| !f.negated && matches!(f.term, Term::Shows(_)))
}

/// The plain words of the search `text`, and the search with them as a `shows:` after its
/// qualifiers, which stay as they are typed. `None` without such words, as a qualifier's own, one
/// half typed (`rating:>`) among them, or a text left out (`-"red eye"`) are none.
pub fn by_content(text: &str) -> Option<(String, String)> {
    let (mut words, mut kept) = (Vec::new(), Vec::new());
    let mut rest = text.trim_start();
    // Cut as `Query::parse` cuts it, at each space but one inside the quotes that a word or a
    // qualifier's value opens with.
    while !rest.is_empty() {
        let bare = rest.strip_prefix('-').unwrap_or(rest);
        let value = (bare.find(':').map(|at| at + 1))
            .filter(|&at| Query::parse(&bare[..at]) == Query::default());
        let opens = bare[value.unwrap_or(0)..].starts_with('"');
        let mut end = rest.len() - bare.len() + value.unwrap_or(0);
        if opens {
            end = rest[end + 1..]
                .find('"')
                .map_or(rest.len(), |closes| end + closes + 2);
        }
        end += rest[end..]
            .find(char::is_whitespace)
            .unwrap_or(rest.len() - end);
        let (token, after) = rest.split_at(end);
        match value.is_some() || opens && token.starts_with('-') {
            true => kept.push(token.to_string()),
            // Nothing escapes a quote inside a quoted text.
            false => words.extend(token.split(['"', ' ']).filter(|w| !w.is_empty())),
        }
        rest = after.trim_start();
    }
    if words.is_empty() {
        return None;
    }
    let words = words.join(" ");
    kept.push(format!("shows:\"{words}\""));
    Some((words, kept.join(" ")))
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
        "flag" => Term::Flag(
            ([Flag::Pick, Flag::Reject, Flag::None].into_iter()).find(|f| f.name() == word)?,
        ),
        "label" => Term::Label(Label::ALL.into_iter().find(|l| l.name() == word)?),
        "tag" => Term::Tag(value.to_string()),
        "taken" if word == "none" => Term::Undated,
        "taken" => Term::Taken(taken(&word, Local::now().date_naive())?),
        "camera" => Term::Camera(value.to_string()),
        "path" => Term::Path(value.to_string()),
        "folder" => match value.trim_matches('/') {
            "" => return None,
            folder => Term::Folder(folder.to_string()),
        },
        "kind" => Term::Kind(match word.as_str() {
            "image" => Kind::Image,
            "raw" => Kind::Raw,
            "video" => Kind::Video,
            _ => return None,
        }),
        "shows" => Term::Shows(value.trim().to_string()),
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

/// The days `taken:` names: a span `a..b` of two [`span`]s, or the last `n` days, weeks, months or
/// years up to `today` as `last-n-days`, today being the last of them and `last-1-days` today alone.
fn taken(value: &str, today: NaiveDate) -> Option<RangeInclusive<NaiveDate>> {
    if let Some((from, to)) = value.split_once("..") {
        return Some(*span(from)?.start()..=*span(to)?.end());
    }
    let Some(last) = value.strip_prefix("last-") else {
        return span(value);
    };
    let (n, unit) = last.split_once('-')?;
    let n = n.parse::<u32>().ok().filter(|n| *n > 0)?;
    let before = match unit.strip_suffix('s').unwrap_or(unit) {
        "day" => today.checked_sub_days(Days::new(n.into()))?,
        "week" => today.checked_sub_days(Days::new(7 * u64::from(n)))?,
        "month" => today.checked_sub_months(Months::new(n))?,
        "year" => today.checked_sub_months(Months::new(n.checked_mul(12)?))?,
        _ => return None,
    };
    Some(before.succ_opt()?..=today)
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
            filters: vec![Filter {
                negated,
                exact: false,
                term,
            }],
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
            ("-taken:None", only(true, Term::Undated)),
            ("camera:fuji", only(false, Term::Camera("fuji".into()))),
            ("path:Alps", only(false, Term::Path("Alps".into()))),
            (
                r#"folder:"2025/2025-08 Alps/""#,
                only(false, Term::Folder("2025/2025-08 Alps".into())),
            ),
            ("folder:/", text("folder:/")),
            ("kind:raw", only(false, Term::Kind(Kind::Raw))),
            (
                r#"shows:"dog on a beach""#,
                only(false, Term::Shows("dog on a beach".into())),
            ),
            ("-shows:Boot", only(true, Term::Shows("Boot".into()))),
            (r#"shows:" ""#, text("")),
            (r#"shows:"""#, text("")),
            (r#"path:" ""#, only(false, Term::Path(" ".into()))),
            (r#"-"red eye""#, only(true, Term::Text("red eye".into()))),
            (r#""rating:5""#, only(false, Term::Text("rating:5".into()))),
            ("-word", text("-word")),
            ("- a", text("- a")),
            ("IMG:1 tag:", text("IMG:1")),
        ];
        for (input, want) in cases {
            assert_eq!(Query::parse(input), want, "{input:?}");
        }
        let today = day(2026, 12, 14);
        let last = |value: &str| taken(value, today);
        assert_eq!(last("last-1-days"), Some(today..=today));
        assert_eq!(last("last-30-days"), Some(day(2026, 11, 15)..=today));
        assert_eq!(last("last-2-weeks"), Some(day(2026, 12, 1)..=today));
        assert_eq!(last("last-1-month"), Some(day(2026, 11, 15)..=today));
        assert_eq!(last("last-1-year"), Some(day(2025, 12, 15)..=today));
        assert_eq!(last("last-0-days"), None);
        assert_eq!(last("last-days"), None);
        let both = Query::parse("lisbon rating:>=4 pixel");
        assert_eq!(both.text, "lisbon pixel");
        assert_eq!(both.filters.len(), 1);
    }

    #[test]
    fn plain_words_turn_into_a_search_by_content_beside_the_qualifiers() {
        for (typed, offered) in [
            ("dog on a beach", Some(r#"shows:"dog on a beach""#)),
            (
                r#"dog rating:>=4 -tag:"New York" on a beach"#,
                Some(r#"rating:>=4 -tag:"New York" shows:"dog on a beach""#),
            ),
            (
                r#"a 12" "vinyl  record""#,
                Some(r#"shows:"a 12 vinyl record""#),
            ),
            (r#"cat shows:"dog"#, Some(r#"shows:"dog shows:"cat""#)),
            (r#"cat -"red eye""#, Some(r#"-"red eye" shows:"cat""#)),
            ("IMG:1 -word", Some(r#"shows:"IMG:1 -word""#)),
            ("  ", None),
            (r#"rating:4 shows:"dog on" tag:"#, None),
            ("rating:>", None),
            (r#"" "#, None),
        ] {
            let found = by_content(typed);
            assert_eq!(found.as_ref().map(|(_, s)| s.as_str()), offered, "{typed}");
        }
    }

    /// The search offered finds what the qualifiers of the one typed do among the photos that show
    /// its words.
    #[test]
    fn the_search_offered_reads_as_the_one_typed_with_its_words_shown() {
        let typed = r#"-flag:reject dog 12" "on a beach" tag:"a b" rating:>=4"#;
        let (words, search) = by_content(typed).unwrap();
        let (was, is) = (Query::parse(typed), Query::parse(&search));
        assert_eq!(
            (is.text.as_str(), words.as_str()),
            ("", "dog 12 on a beach")
        );
        let (shown, kept) = is.filters.split_last().unwrap();
        assert_eq!(shown.term, Term::Shows(words));
        let qualifiers = (was.filters.iter()).filter(|f| !matches!(f.term, Term::Text(_)));
        assert!(kept.iter().eq(qualifiers));
        assert!(ranks(&is) && shows(&is) && !shows(&was));
        assert!(!ranks(&Query::parse("-shows:dog")));
    }
}
