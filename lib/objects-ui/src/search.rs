//! Where a search has found something: the same words the index of the object
//! store compares, without case and accents, by their beginnings.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::{links, markup};
use synordel_appkit::ui::{RichText, TextSpan, Tone, rich_text, span};
use unicode_normalization::char::{canonical_combining_class, decompose_canonical};

/// A word as it is compared: `Übung` as `ubung` and as `uebung`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Folded {
    plain: String,
    spelled: String,
}

fn fold(word: &str) -> Folded {
    let mut out = Folded::default();
    let mut both = |plain: &str, spelled: &str| {
        out.plain.push_str(plain);
        out.spelled.push_str(spelled);
    };
    for c in word.chars() {
        match c {
            'ß' | 'ẞ' => both("ss", "ss"),
            'ø' | 'Ø' => both("o", "oe"),
            'æ' | 'Æ' => both("ae", "ae"),
            'œ' | 'Œ' => both("oe", "oe"),
            'ä' | 'Ä' => both("a", "ae"),
            'ö' | 'Ö' => both("o", "oe"),
            'ü' | 'Ü' => both("u", "ue"),
            _ => decompose_canonical(c, |part| {
                if canonical_combining_class(part) == 0 {
                    for part in part.to_lowercase() {
                        let mut buffer = [0; 4];
                        let part = &*part.encode_utf8(&mut buffer);
                        both(part, part);
                    }
                }
            }),
        }
    }
    out
}

fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut at = 0;
    core::iter::from_fn(move || {
        let rest = &text[at..];
        let start = at + rest.find(char::is_alphanumeric)?;
        let length = text[start..].find(|c: char| !c.is_alphanumeric() && !is_mark(c));
        at = length.map_or(text.len(), |length| start + length);
        Some(start..at)
    })
}

fn is_mark(c: char) -> bool {
    unicode_normalization::char::is_combining_mark(c)
}

/// What the user has typed, ready to be compared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wanted(Vec<Folded>);

impl Wanted {
    pub fn new(query: &str) -> Wanted {
        Wanted(words(query).map(|range| fold(&query[range])).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether every word wanted is the beginning of a word of `text`.
    pub fn covers(&self, text: &str) -> bool {
        let found: Vec<Folded> = words(text).map(|range| fold(&text[range])).collect();
        self.0.iter().all(|wanted| {
            found.iter().any(|word| {
                word.plain.starts_with(&wanted.plain) || word.spelled.starts_with(&wanted.spelled)
            })
        })
    }

    fn fits(&self, word: &str) -> bool {
        let word = fold(word);
        self.0.iter().any(|wanted| {
            word.plain.starts_with(&wanted.plain) || word.spelled.starts_with(&wanted.spelled)
        })
    }

    /// Words of `text` that begin with a wanted one.
    pub fn places(&self, text: &str) -> Vec<Range<usize>> {
        if self.is_empty() {
            return Vec::new();
        }
        words(text)
            .filter(|range| self.fits(&text[range.clone()]))
            .collect()
    }

    /// The line with the most different matches, cut to about `longest`
    /// characters around the first one. `None` if nothing in `text` fits.
    pub fn excerpt(&self, text: &str, longest: usize) -> Option<String> {
        // Of a link only what it says is read.
        let text = links::plain(text);
        let mut best: Option<(usize, &str, usize)> = None;
        for line in text.lines() {
            // Without the sign of a heading or list.
            let line = &line[markup::line(line).text..];
            let places = self.places(line);
            if let Some(first) = places.first()
                && best.is_none_or(|(count, ..)| places.len() > count)
            {
                best = Some((places.len(), line, first.start));
            }
        }
        let (_, line, first) = best?;
        // A third of the room is for what is before the match.
        let before = line[..first].char_indices().rev();
        let start = before.take(longest / 3).last().map_or(first, |(at, _)| at);
        let start = match line[..start].is_empty() {
            true => 0,
            // At the beginning of a word.
            false => line[start..first]
                .find(' ')
                .map_or(start, |at| start + at + 1),
        };
        let mut out = String::new();
        if start > 0 {
            out.push_str("… ");
        }
        let mut rest = line[start..].char_indices();
        match rest.nth(longest) {
            None => out.push_str(line[start..].trim()),
            Some((end, _)) => {
                out.push_str(line[start..start + end].trim());
                out.push_str(" …");
            }
        }
        Some(out)
    }

    /// The text with its matches marked by weight and colour.
    pub fn marked<M>(&self, text: &str) -> RichText<M> {
        let mut spans: Vec<TextSpan<M>> = Vec::new();
        let mut at = 0;
        for place in self.places(text) {
            if at < place.start {
                spans.push(span(&text[at..place.start]));
            }
            at = place.end;
            spans.push(span(&text[place]).strong().tone(Tone::AccentText));
        }
        if at < text.len() {
            spans.push(span(&text[at..]));
        }
        rich_text(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(query: &str, text: &'a str) -> Vec<&'a str> {
        let places = Wanted::new(query).places(text);
        places.into_iter().map(|range| &text[range]).collect()
    }

    #[test]
    fn words_without_case_and_accents() {
        assert_eq!(found("ubung", "Die Übung, UEBUNG"), ["Übung"]);
        assert_eq!(found("uebung", "Die Übung, UEBUNG"), ["Übung", "UEBUNG"]);
        assert_eq!(found("übu", "Übungen und uebung"), ["Übungen", "uebung"]);
        assert_eq!(found("strasse", "Straße 5"), ["Straße"]);
        assert_eq!(found("cafe", "Café · Cafe\u{301}"), ["Café", "Cafe\u{301}"]);
        assert_eq!(found("alk", "Balkon Alkohol"), ["Alkohol"]);
        assert_eq!(found("", "Balkon"), [""; 0]);
        assert_eq!(found(" ,.", "Balkon"), [""; 0]);
    }

    #[test]
    fn an_excerpt_shows_the_match() {
        let wanted = Wanted::new("lavendel");
        let text = "Plan\nKasten 1, links: 4 Lavendel\nJuli: Lavendel, Lavendel nach der Blüte";
        assert_eq!(
            wanted.excerpt(text, 80).unwrap(),
            "Juli: Lavendel, Lavendel nach der Blüte"
        );
        assert_eq!(wanted.excerpt("nichts", 80), None);
        let long = alloc::format!("{} Lavendel {}", "wort ".repeat(30), "ende ".repeat(30));
        let excerpt = wanted.excerpt(&long, 60).unwrap();
        assert!(
            excerpt.starts_with("… wort") && excerpt.ends_with("ende …"),
            "{excerpt}"
        );
        assert!(excerpt.contains("Lavendel") && excerpt.chars().count() < 70);
        // Cuts on borders of characters.
        for longest in 1..40 {
            let _ = wanted.excerpt("äöü€ äöü€ äöü€ lavendel äöü€ äöü€", longest);
        }
    }
}
