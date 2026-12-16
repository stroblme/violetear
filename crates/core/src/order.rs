//! The order of names that GNOME Files sorts by, which the Folders pane lists its rows in.

use std::cmp::Ordering;

/// `a` against `b` as GNOME Files sorts file names, runs of digits by their value and the rest
/// without case, so `IMG_2.JPG` comes before `img_10.jpg`. Names equal so are then ordered byte by
/// byte, which keeps it a total order.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a, b);
    loop {
        let (Some(c), Some(d)) = (x.chars().next(), y.chars().next()) else {
            return match (x.is_empty(), y.is_empty()) {
                (true, true) => a.cmp(b),
                (true, false) => Ordering::Less,
                _ => Ordering::Greater,
            };
        };
        let by = if c.is_ascii_digit() && d.is_ascii_digit() {
            let (m, rest) = digits(x);
            x = rest;
            let (n, rest) = digits(y);
            y = rest;
            // By value with no parse, so no run of digits is too long for it.
            let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            x = &x[c.len_utf8()..];
            y = &y[d.len_utf8()..];
            c.to_lowercase().cmp(d.to_lowercase())
        };
        if by.is_ne() {
            return by;
        }
    }
}

/// The run of digits `s` starts with, and the rest.
fn digits(s: &str) -> (&str, &str) {
    s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_go_by_value_and_letters_by_case_alone() {
        let mut names = [
            "img_10.jpg",
            "IMG_2.JPG",
            "IMG_1a.JPG",
            "img_1.jpg",
            "IMG_1.JPG",
            "IMG_01.JPG",
            "Alps",
            "IMG_123456789012345678901234567890.JPG",
        ];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(
            names,
            [
                "Alps",
                "IMG_01.JPG",
                "IMG_1.JPG",
                "img_1.jpg",
                "IMG_1a.JPG",
                "IMG_2.JPG",
                "img_10.jpg",
                "IMG_123456789012345678901234567890.JPG",
            ]
        );
    }
}
