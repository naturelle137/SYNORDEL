//! Words for the search index: case and accents do not matter.
//!
//! `Übung` is indexed as `ubung` and `uebung`, so it is found by `übung`,
//! `UBUNG` and `Uebung`; `Straße` and `STRASSE` are the same word.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use unicode_normalization::char::{canonical_combining_class, decompose_compatible};

use crate::types::{Property, Value};

/// Longer words are cut, in the index and in queries alike.
const MAX_WORD: usize = 64;
/// Content beyond this is not indexed.
pub(crate) const MAX_INDEXED: usize = 512 << 10;
/// Different words indexed per object.
const MAX_WORDS: usize = 4096;

pub(crate) const IN_NAME: u8 = 1;
pub(crate) const IN_PROPERTY: u8 = 2;
pub(crate) const IN_CONTENT: u8 = 4;

/// A word without accents, and spelled out (ä → ae) where that differs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Word {
    pub plain: String,
    pub spelled: Option<String>,
}

#[derive(Default)]
struct Builder {
    word: Word,
}

impl Builder {
    fn push(&mut self, plain: &str, spelled: &str) {
        if self.word.spelled.is_none() && plain != spelled {
            self.word.spelled = Some(self.word.plain.clone());
        }
        if let Some(s) = &mut self.word.spelled
            && s.len() + spelled.len() <= MAX_WORD
        {
            s.push_str(spelled);
        }
        if self.word.plain.len() + plain.len() <= MAX_WORD {
            self.word.plain.push_str(plain);
        }
    }

    fn char(&mut self, c: char) {
        let mut buffer = [0; 4];
        let (plain, spelled): (&str, &str) = match c {
            'ß' | 'ẞ' => ("ss", "ss"),
            'ø' => ("o", "oe"),
            'æ' => ("ae", "ae"),
            'œ' => ("oe", "oe"),
            'å' => ("a", "aa"),
            'đ' | 'ð' => ("d", "d"),
            'ł' => ("l", "l"),
            'þ' => ("th", "th"),
            'ı' => ("i", "i"),
            'ħ' => ("h", "h"),
            'ς' => ("σ", "σ"),
            _ => {
                let s = &*c.encode_utf8(&mut buffer);
                (s, s)
            }
        };
        self.push(plain, spelled);
    }

    /// An accent after a letter. Only the diaeresis is spelled out.
    fn accent(&mut self, accent: char) {
        let umlaut = accent == '\u{308}' && self.word.plain.ends_with(['a', 'o', 'u']);
        if umlaut {
            self.push("", "e");
        }
    }

    fn finish(&mut self, each: &mut impl FnMut(Word)) {
        let word = core::mem::take(&mut self.word);
        if !word.plain.is_empty() {
            each(word);
        }
    }
}

/// Scripts written without spaces: every character is a word.
fn stands_alone(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

pub(crate) fn words(text: &str, mut each: impl FnMut(Word)) {
    let mut builder = Builder::default();
    for c in text.chars() {
        if c.is_ascii() {
            if c.is_ascii_alphanumeric() {
                let mut buffer = [0; 4];
                let s = &*c.to_ascii_lowercase().encode_utf8(&mut buffer);
                builder.push(s, s);
            } else {
                builder.finish(&mut each);
            }
            continue;
        }
        if stands_alone(c) {
            builder.finish(&mut each);
            builder.char(c);
            builder.finish(&mut each);
            continue;
        }
        decompose_compatible(c, |part| {
            for part in part.to_lowercase() {
                if canonical_combining_class(part) != 0 {
                    builder.accent(part);
                } else if part.is_alphanumeric()
                    || unicode_normalization::char::is_combining_mark(part)
                {
                    builder.char(part);
                } else {
                    builder.finish(&mut each);
                }
            }
        });
    }
    builder.finish(&mut each);
}

/// Terms of an object and where they occur.
pub(crate) type Terms = BTreeMap<String, u8>;

/// What a link of a text begins its address with (see `docs/contracts.md`).
const LINK: &str = "](synordel:";
/// Of it, what stays a word of the text.
const KEPT: usize = "](".len();

pub(crate) fn add_terms(terms: &mut Terms, text: &str, place: u8) {
    // The address of a link is nothing a user searches for.
    let mut rest = text;
    while let Some(at) = rest.find(LINK) {
        let after = &rest[at + LINK.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_hexdigit).count();
        let is_link = digits == 32 && after.as_bytes().get(32) == Some(&b')');
        let before = if is_link { at + KEPT } else { at + LINK.len() };
        add_words(terms, &rest[..before], place);
        rest = &after[if is_link { 33 } else { 0 }..];
    }
    add_words(terms, rest, place);
}

fn add_words(terms: &mut Terms, text: &str, place: u8) {
    words(text, |word| {
        for term in [Some(word.plain), word.spelled].into_iter().flatten() {
            if let Some(places) = terms.get_mut(&term) {
                *places |= place;
            } else if terms.len() < MAX_WORDS {
                terms.insert(term, place);
            }
        }
    });
}

pub(crate) fn add_properties(terms: &mut Terms, properties: &[Property]) {
    fn add(terms: &mut Terms, value: &Value) {
        match value {
            Value::Text(text) => add_terms(terms, text, IN_PROPERTY),
            Value::List(items) => items.iter().for_each(|v| add(terms, v)),
            _ => {}
        }
    }
    properties.iter().for_each(|p| add(terms, &p.value));
}

/// Words of a query, without duplicates.
pub(crate) fn query_words(text: &str) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    words(text, |word| {
        if !out.contains(&word) && out.len() < 16 {
            out.push(word);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn terms(text: &str) -> Vec<String> {
        let mut t = Terms::new();
        add_terms(&mut t, text, IN_NAME);
        t.into_keys().collect()
    }

    #[test]
    fn folds_german() {
        assert_eq!(terms("Übung"), ["ubung", "uebung"]);
        // Decomposed input, as some systems write names.
        assert_eq!(terms("U\u{308}bung"), ["ubung", "uebung"]);
        assert_eq!(terms("Straße"), ["strasse"]);
        assert_eq!(terms("STRASSE"), ["strasse"]);
        assert_eq!(terms("GROẞE"), ["grosse"]);
        assert_eq!(
            terms("Äpfel-Öl_2026.txt"),
            ["2026", "aepfel", "apfel", "oel", "ol", "txt"]
        );
    }

    #[test]
    fn folds_other_scripts() {
        assert_eq!(terms("Café Ærø ŁÓDŹ"), ["aero", "aeroe", "cafe", "lodz"]);
        assert_eq!(terms("ΟΔΟΣ οδος"), ["οδοσ"]);
        assert_eq!(terms("東京 x"), ["x", "京", "東"]);
        assert_eq!(terms("ﬁnal ①"), ["1", "final"]);
        assert_eq!(terms("naïve"), ["naive"]);
        assert_eq!(terms("  ... \u{301}"), Vec::<String>::new());
    }

    #[test]
    fn long_words_are_cut_alike() {
        let long = "ä".repeat(100);
        let words = query_words(&long);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].plain.len(), 64);
        let mut all = terms(&long);
        all.sort();
        assert_eq!(all, vec!["a".repeat(64), words[0].spelled.clone().unwrap()]);
    }

    #[test]
    fn the_address_of_a_link_is_no_word() {
        let link = "[Plan](synordel:000102030405060708090a0b0c0d0e0f)";
        assert_eq!(terms(link), ["plan"]);
        assert_eq!(terms("a](synordel:42) b"), ["42", "a", "b", "synordel"]);
    }
}
