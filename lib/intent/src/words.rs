//! Text as the rules see it: words without case, accents and typing errors.

use alloc::string::String;
use alloc::vec::Vec;

use unicode_normalization::char::{decompose_canonical, is_combining_mark};

/// Longest goal that is analysed word by word; dictated text may be longer.
pub const MAX_TOKENS: usize = 120;

/// Lower case, `ä` → `ae`, `ß` → `ss`, no other accents.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_char(c, &mut out);
    }
    out
}

fn fold_char(c: char, out: &mut String) {
    match c {
        _ if c.is_ascii() => out.push(c.to_ascii_lowercase()),
        'ä' | 'Ä' => out.push_str("ae"),
        'ö' | 'Ö' => out.push_str("oe"),
        'ü' | 'Ü' => out.push_str("ue"),
        'ß' | 'ẞ' => out.push_str("ss"),
        // A combining diaeresis after a, o, u.
        '\u{308}' if out.ends_with(['a', 'o', 'u']) => out.push('e'),
        '’' | '‘' => out.push('\''),
        '–' | '—' => out.push('-'),
        '\u{a0}' | '\u{202f}' => out.push(' '),
        _ => decompose_canonical(c, |part| {
            if !is_combining_mark(part) {
                out.extend(part.to_lowercase());
            }
        }),
    }
}

/// Only letters and digits, words separated by one space: names compare equal
/// if this does.
pub fn key(text: &str) -> String {
    let folded = fold(text);
    let mut out = String::with_capacity(folded.len());
    for word in folded.split(|c: char| !c.is_alphanumeric()) {
        if !word.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out
}

/// Words that change nothing about a goal.
pub const FILLERS: &[&str] = &[
    "bitte", "mal", "doch", "eben", "kurz", "einfach", "jetzt", "gleich", "schnell", "gerne",
    "gern", "mir", "uns", "please", "just", "now", "quickly", "me", "kindly",
];

/// Words that make a sentence of some words, so that they are no name and
/// nothing to search for.
const SENTENCE: &[&str] = &[
    "ich",
    "du",
    "er",
    "wir",
    "ihr",
    "sie",
    "es",
    "mich",
    "dich",
    "ist",
    "sind",
    "war",
    "waren",
    "wird",
    "werden",
    "wurde",
    "wurden",
    "kann",
    "kannst",
    "koennen",
    "soll",
    "sollen",
    "muss",
    "muessen",
    "will",
    "wollen",
    "hat",
    "haben",
    "habe",
    "hast",
    "was",
    "wer",
    "wie",
    "warum",
    "wann",
    "welche",
    "welcher",
    "und",
    "oder",
    "nicht",
    "wenn",
    "dass",
    "i",
    "you",
    "he",
    "she",
    "it",
    "we",
    "they",
    "my",
    "is",
    "are",
    "was",
    "were",
    "be",
    "would",
    "can",
    "could",
    "should",
    "must",
    "do",
    "does",
    "did",
    "have",
    "has",
    "had",
    "what",
    "who",
    "why",
    "how",
    "where",
    "when",
    "which",
    "and",
    "or",
    "not",
    "if",
    "that",
    "gemeint",
    "gespeichert",
    "passiert",
    "saved",
    "stored",
    "meant",
];

/// Whether words are more than a name: longer than `most` words, or with a
/// word that only a sentence has. What is quoted is a name.
pub fn is_sentence(words: &[Token], most: usize) -> bool {
    let words: Vec<&Token> = words.iter().filter(|t| t.kind != Kind::Mark).collect();
    words.len() > most || words.len() > 1 && words.iter().any(|token| token.is_any(SENTENCE))
}

/// Whether words that nothing is called are no name at all, but part of a
/// sentence that was read wrongly.
pub fn no_name(text: &str, most: usize) -> bool {
    let (words, _) = tokens(text);
    let preposition = words.first().is_some_and(|first| {
        first.is_any(&[
            "in", "im", "vom", "von", "zu", "zur", "to", "from", "of", "for",
        ])
    });
    words.len() > 1 && preposition || is_sentence(&words, most)
}

/// Articles as they are spoken, and as they are written.
pub const SPOKEN: &[(&str, &str)] = &[
    ("ne", "eine"),
    ("'ne", "eine"),
    ("nen", "einen"),
    ("'nen", "einen"),
    ("nem", "einem"),
    ("ner", "einer"),
    ("n", "ein"),
    ("'n", "ein"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// Text in quotation marks; `norm` is its content.
    Quoted,
    Mark,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: Kind,
    pub norm: String,
    /// Bytes of the text, without quotation marks.
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn is(&self, word: &str) -> bool {
        self.kind != Kind::Quoted && self.norm == word
    }

    pub fn is_any(&self, words: &[&str]) -> bool {
        self.kind != Kind::Quoted && words.contains(&self.norm.as_str())
    }
}

fn closing(open: char) -> Option<&'static [char]> {
    Some(match open {
        '"' => &['"'],
        '„' => &['“', '”', '"'],
        '“' => &['”', '“', '"'],
        '»' => &['«'],
        '«' => &['»'],
        '‚' => &['‘', '’'],
        '‘' => &['’'],
        '\'' => &['\''],
        _ => return None,
    })
}

/// Splits into words, quoted texts and marks. Stops after [`MAX_TOKENS`];
/// the second result is false then.
pub fn tokens(text: &str) -> (Vec<Token>, bool) {
    let mut out: Vec<Token> = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        if out.len() == MAX_TOKENS {
            return (out, false);
        }
        if let Some((start, end, next)) = quoted(text, at, c) {
            out.push(Token {
                kind: Kind::Quoted,
                norm: fold(&text[start..end]),
                start,
                end,
            });
            at = next;
            continue;
        }
        let end = word_end(text, at);
        if end > at {
            out.push(Token {
                kind: Kind::Word,
                norm: fold(&text[at..end]),
                start: at,
                end,
            });
            at = end;
        } else {
            let end = at + c.len_utf8();
            out.push(Token {
                kind: Kind::Mark,
                norm: fold(&text[at..end]),
                start: at,
                end,
            });
            at = end;
        }
    }
    (out, true)
}

/// Content and end of a quotation that starts at `at`.
fn quoted(text: &str, at: usize, open: char) -> Option<(usize, usize, usize)> {
    let closing = closing(open)?;
    let start = at + open.len_utf8();
    let mut from = start;
    loop {
        let found = text[from..].find(closing)? + from;
        let length = text[found..].chars().next()?.len_utf8();
        let next = found + length;
        // An apostrophe inside of a word closes nothing.
        let inside = text[next..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric());
        if open == '\'' && inside {
            from = next;
            continue;
        }
        return (!text[start..found].trim().is_empty()).then_some((start, found, next));
    }
}

/// End of a word: letters and digits, and marks between them that belong to
/// it: `Müller-Lüdenscheidt`, `v1.2`, `3,5`, `don't`, `23.12.2026`.
fn word_end(text: &str, at: usize) -> usize {
    let mut end = at;
    let mut chars = text[at..].char_indices().peekable();
    let mut before: Option<char> = None;
    while let Some((offset, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        let joins = match (before, c, next) {
            (_, c, _) if c.is_alphanumeric() || c == '_' || is_combining_mark(c) => true,
            // `3.` and `24.12.` in dates, `1.` in names.
            (Some(a), '.', None | Some(' ')) => {
                let word = &text[at..at + offset];
                let digits = word.bytes().all(|b| b.is_ascii_digit() || b == b'.');
                a.is_ascii_digit() && digits && (next.is_some() || word.contains('.'))
            }
            (Some(a), '.' | ',' | ':', Some(b)) => {
                let digits = |a: char, b: char| a.is_ascii_digit() && b.is_ascii_digit();
                digits(a, b) || c == '.' && char::is_alphanumeric(b)
            }
            (Some(_), '-' | '\'' | '’' | '&' | '@', Some(b)) => char::is_alphanumeric(b),
            // `°C` and `§5` are words of their own.
            (None, '°' | '§' | '#' | '€' | '$', Some(b)) => char::is_alphanumeric(b),
            _ => false,
        };
        if !joins {
            break;
        }
        end = at + offset + c.len_utf8();
        before = Some(c);
    }
    end
}

/// The part of a word that stays when it is inflected. Light: `öffne`,
/// `öffnen`, `öffnest` → `oeffn`; `Notizen` → `notiz`; `notes` → `not`.
pub fn stem(word: &str) -> &str {
    const ENDINGS: [&str; 9] = ["est", "en", "em", "er", "es", "st", "e", "s", "n"];
    if !word.is_ascii() {
        return word;
    }
    for ending in ENDINGS {
        if let Some(rest) = word.strip_suffix(ending)
            && rest.len() >= 3
        {
            return rest;
        }
    }
    word
}

/// Letters of a word as bits: two words with `n` typing errors differ in at
/// most `2 n` of them. Far cheaper than the distance itself.
pub fn letters(word: &str) -> u32 {
    word.bytes().fold(0, |bits, byte| match byte {
        b'a'..=b'z' => bits | 1 << (byte - b'a'),
        b'0'..=b'9' => bits | 1 << 26,
        _ => bits | 1 << 27,
    })
}

/// Number of typing errors (wrong, missing, additional or exchanged letters),
/// `None` if there are more than `limit`.
pub fn typos(a: &str, b: &str, limit: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    let differing = (letters(a) ^ letters(b)).count_ones() as usize;
    // Letters have at most four bytes.
    if a.len().abs_diff(b.len()) > limit * 4 || differing > 2 * limit {
        return None;
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > limit || a.len() > 200 || b.len() > 200 {
        return None;
    }
    let width = b.len() + 1;
    // The rows for the letters before and two before the current one.
    let mut previous: Vec<usize> = (0..width).collect();
    let mut before = alloc::vec![0; width];
    let mut row = alloc::vec![0; width];
    for (i, &x) in a.iter().enumerate() {
        row[0] = i + 1;
        let mut best = row[0];
        for (j, &y) in b.iter().enumerate() {
            let change = previous[j] + (x != y) as usize;
            let mut cost = change.min(previous[j + 1] + 1).min(row[j] + 1);
            if i > 0 && j > 0 && x == b[j - 1] && a[i - 1] == y {
                cost = cost.min(before[j - 1] + 1);
            }
            row[j + 1] = cost;
            best = best.min(cost);
        }
        if best > limit {
            return None;
        }
        core::mem::swap(&mut before, &mut previous);
        core::mem::swap(&mut previous, &mut row);
    }
    let distance = previous[width - 1];
    (distance <= limit).then_some(distance)
}

/// One text compared with many: [`typos`] in a few operations per letter
/// (the bits are a column of its table; Hyyrö 2003).
pub struct Matcher {
    /// Positions of each letter.
    places: [u64; 128],
    text: String,
    pub letters: u32,
}

impl Matcher {
    pub fn new(text: &str) -> Matcher {
        let mut places = [0; 128];
        if text.is_ascii() && text.len() <= 64 {
            for (at, byte) in text.bytes().enumerate() {
                places[usize::from(byte)] |= 1 << at;
            }
        }
        Matcher {
            places,
            text: text.into(),
            letters: letters(text),
        }
    }

    pub fn typos(&self, other: &str, limit: usize) -> Option<usize> {
        let length = self.text.len();
        if !(1..=64).contains(&length) || !self.text.is_ascii() || !other.is_ascii() {
            return typos(&self.text, other, limit);
        }
        if length.abs_diff(other.len()) > limit {
            return None;
        }
        let (mut up, mut down) = (!0u64, 0u64);
        let (mut diagonal, mut before) = (0u64, 0u64);
        let mut distance = length;
        let last = 1u64 << (length - 1);
        for byte in other.bytes() {
            let equal = self.places[usize::from(byte)];
            let exchanged = ((!diagonal & equal) << 1) & before;
            diagonal = ((equal & up).wrapping_add(up) ^ up) | equal | down | exchanged;
            let mut more = down | !(diagonal | up);
            let mut fewer = diagonal & up;
            distance += usize::from(more & last != 0);
            distance -= usize::from(fewer & last != 0);
            more = more << 1 | 1;
            fewer <<= 1;
            up = fewer | !(diagonal | more);
            down = more & diagonal;
            before = equal;
        }
        (distance <= limit).then_some(distance)
    }
}

/// How many typing errors a word of this length may have.
pub fn tolerance(length: usize) -> usize {
    match length {
        0..=3 => 0,
        4..=7 => 1,
        8..=14 => 2,
        _ => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn split(text: &str) -> Vec<String> {
        tokens(text).0.into_iter().map(|t| t.norm).collect()
    }

    #[test]
    fn folds() {
        assert_eq!(fold("Übergröße"), "uebergroesse");
        assert_eq!(fold("U\u{308}bung Café"), "uebung cafe");
        assert_eq!(key("  Reise-Plan, „Rom“ "), "reise plan rom");
    }

    #[test]
    fn splits() {
        assert_eq!(
            split("Lege „Mein Plan“ in Müller-Haus, bitte!"),
            vec!["lege", "mein plan", "in", "mueller-haus", ",", "bitte", "!"]
        );
        assert_eq!(
            split("v1.2 am 23.12.2026: 3,5"),
            ["v1.2", "am", "23.12.2026", ":", "3,5"]
        );
        assert_eq!(split("am 3. Dezember."), ["am", "3.", "dezember", "."]);
        assert_eq!(split("don't 'a b' it's"), ["don't", "a b", "it's"]);
        // Never closed: an ordinary mark.
        assert_eq!(split("\"offen"), ["\"", "offen"]);
        assert!(!tokens(&"a ".repeat(500)).1);
    }

    #[test]
    fn stems() {
        for (a, b) in [
            ("oeffne", "oeffnen"),
            ("loesche", "loeschst"),
            ("notiz", "notizen"),
            ("notes", "note"),
            ("neue", "neuer"),
            ("lege", "legen"),
        ] {
            assert_eq!(stem(a), stem(b), "{a} {b}");
        }
    }

    #[test]
    fn both_ways_to_count_agree() {
        let mut state = 88_172_645_463_325_252u64;
        let mut word = || {
            let mut text = String::new();
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let mut bits = state;
            for _ in 0..1 + bits % 12 {
                bits >>= 3;
                text.push(['a', 'b', 'c', 'd'][(bits % 4) as usize]);
            }
            text
        };
        for _ in 0..20_000 {
            let (a, b) = (word(), word());
            let limit = a.len() + b.len();
            assert_eq!(
                Matcher::new(&a).typos(&b, limit),
                typos(&a, &b, limit),
                "{a} {b}"
            );
        }
    }

    #[test]
    fn counts_typing_errors() {
        assert_eq!(typos("notiz", "notiz", 0), Some(0));
        assert_eq!(typos("notiz", "notitz", 1), Some(1));
        assert_eq!(typos("einkauf", "eikauf", 1), Some(1));
        assert_eq!(typos("einkauf", "enikauf", 1), Some(1));
        assert_eq!(typos("einkauf", "einklauf", 2), Some(1));
        assert_eq!(typos("einkauf", "verkauf", 2), None);
        assert_eq!(typos("kitten", "sitting", 3), Some(3));
        assert_eq!(typos("kitten", "sitting", 2), None);
        assert_eq!(typos("ab", "ba", 1), Some(1));
        assert_eq!(typos("", "abc", 3), Some(3));
    }
}
