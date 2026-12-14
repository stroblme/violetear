//! Fuzzy matching for the palette, after accent's.
//!
//! [`rank`] orders a whole corpus, a library's photo paths or the commands' labels.
//! `nucleo-matcher` rewards word and path starts and contiguous matches, so `dscf41` finds
//! `2025/DSCF0401.JPG`.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Haystack kind used to choose match bonuses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corpus {
    /// `/`-separated paths: the start of a segment scores like the start of a word.
    Paths,
    /// Plain labels: a command's name.
    Words,
}

/// A parsed query matched against one haystack at a time, the matcher reusing one scratch
/// matrix across haystacks.
struct Query {
    matcher: Matcher,
    pattern: Pattern,
    buf: Vec<char>,
}

impl Query {
    /// The query as a list asks it: each word matched on its own, in any order, with fzf's `^`,
    /// `$`, `!` and `'`, and `cafe` finding `café`.
    fn new(query: &str, corpus: Corpus) -> Query {
        let config = match corpus {
            Corpus::Paths => Config::DEFAULT.match_paths(),
            Corpus::Words => Config::DEFAULT,
        };
        Query {
            matcher: Matcher::new(config),
            pattern: Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart),
            buf: Vec::new(),
        }
    }

    /// How well `haystack` matches, or `None` when it does not. Higher is better, and an empty
    /// query matches everything with 0.
    fn score(&mut self, haystack: &str) -> Option<u32> {
        let text = Utf32Str::new(haystack, &mut self.buf);
        self.pattern.score(text, &mut self.matcher)
    }
}

/// The file name of `rel`, the part after its last `/`.
fn basename(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Indices matching `query`, best first; score ties retain corpus order.
///
/// Last-segment matches precede whole-path-only matches because queries usually name the file,
/// e.g. `test.md` precedes `tes/t.md` for "tes". Labels without a delimiter form one segment.
///
/// `recent` is empty or has one entry per haystack, with 0 most recent. Within each tier,
/// previously used entries lead in recency order; unused entries follow by score.
pub fn rank(
    haystacks: &[impl AsRef<str>],
    recent: &[Option<usize>],
    query: &str,
    corpus: Corpus,
) -> Vec<usize> {
    let mut q = Query::new(query, corpus);
    // (index, score against the last segment, score against the whole path).
    let mut hits: Vec<(usize, Option<u32>, u32)> = haystacks
        .iter()
        .enumerate()
        .filter_map(|(i, h)| {
            let h = h.as_ref();
            let path = q.score(h)?;
            let name = basename(h);
            // Scoring the whole path again when it has no folder in it would give the same number.
            let base = match name.len() == h.len() {
                true => Some(path),
                false => q.score(name),
            };
            Some((i, base, path))
        })
        .collect();
    let used = |i: usize| recent.get(i).copied().flatten().unwrap_or(usize::MAX);
    hits.sort_by(|a, b| {
        a.1.is_none()
            .cmp(&b.1.is_none())
            .then(used(a.0).cmp(&used(b.0)))
            .then(b.1.cmp(&a.1))
            .then(b.2.cmp(&a.2))
            .then(a.0.cmp(&b.0))
    });
    hits.into_iter().map(|(i, _, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rank_keeps_matches_and_drops_the_rest() {
        let c = corpus(&[
            "2025/2025-03 Lisbon/PXL_0001.jpg",
            "2025/2025-08 Alps/IMG_0002.JPG",
            "2026/2026-01 Family/DSCF0401.JPG",
        ]);
        assert_eq!(rank(&c, &[], "dscf41", Corpus::Paths), vec![2]);
        assert_eq!(rank(&c, &[], "alps", Corpus::Paths), vec![1]);
        assert!(rank(&c, &[], "zzzz", Corpus::Paths).is_empty());
        // An empty pattern matches everything, in corpus order.
        assert_eq!(rank(&c, &[], "", Corpus::Paths), vec![0, 1, 2]);
    }

    #[test]
    fn rank_puts_a_filename_match_above_a_path_match() {
        let c = corpus(&["tes/t.jpg", "test.jpg"]);
        assert_eq!(rank(&c, &[], "tes", Corpus::Paths), vec![1, 0]);
        // Recency orders the photos whose name matches; it does not promote one whose folder does.
        assert_eq!(rank(&c, &[Some(0), None], "tes", Corpus::Paths), vec![1, 0]);
    }

    #[test]
    fn rank_leads_with_what_was_used_before() {
        let c = corpus(&["d-e-e-p.jpg", "deep-work.jpg"]);
        assert_eq!(rank(&c, &[], "deep", Corpus::Paths), vec![1, 0]);
        // The worse match was used last, so it leads; score decides everything below.
        assert_eq!(
            rank(&c, &[Some(0), None], "deep", Corpus::Paths),
            vec![0, 1]
        );
        // Recency never rescues a non-match.
        assert!(rank(&c, &[Some(0), Some(1)], "zzzz", Corpus::Paths).is_empty());
    }

    #[test]
    fn a_query_matches_words_in_any_order_and_folds_accents() {
        let words = corpus(&["Print…", "Rename…", "Café Photos"]);
        assert_eq!(rank(&words, &[], "ren", Corpus::Words), vec![1]);
        assert_eq!(rank(&words, &[], "photos cafe", Corpus::Words), vec![2]);
    }
}
