//! What the grid's search bar offers of the search by content: a flat button under its entry that
//! turns the plain words typed into a `shows:`, while the library can be searched so.

use colibri_core::Query;
use gtk::prelude::*;

/// The button, in a revealer that takes no room until there are words to offer.
pub struct Offer {
    pub root: gtk::Revealer,
    pub button: gtk::Button,
    label: gtk::Label,
}

impl Offer {
    pub fn new() -> Offer {
        let label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let button = gtk::Button::builder()
            .child(&label)
            .halign(gtk::Align::Start)
            .margin_top(6)
            .css_classes(["flat"])
            .build();
        // Its name is the label's, which says what is searched for and not how.
        let how = "Searches the photos by what they show in place of their names and tags";
        button.update_property(&[gtk::accessible::Property::Description(how)]);
        let root = gtk::Revealer::builder().child(&button).build();
        Offer {
            root,
            button,
            label,
        }
    }

    /// Offer the plain words of the search `text`, or nothing for `None` or a search without any.
    pub fn set(&self, text: Option<&str>) {
        let words = text.and_then(by_content).map(|(words, _)| words);
        if let Some(words) = &words {
            self.label.set_label(&format!("Photos That Show “{words}”"));
        }
        self.root.set_reveal_child(words.is_some());
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ranks, shows};
    use colibri_core::query::Term;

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
