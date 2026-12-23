//! Steps through text as people make them: visible characters, words,
//! paragraphs. Offsets are bytes on character borders.

use core::ops::Range;
use unicode_segmentation::GraphemeCursor;

/// What a click selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Character,
    Word,
    Paragraph,
}

impl Unit {
    /// Double click selects words, triple click paragraphs.
    pub fn for_clicks(clicks: u32) -> Self {
        match clicks.max(1) % 3 {
            1 => Self::Character,
            2 => Self::Word,
            _ => Self::Paragraph,
        }
    }

    /// The unit around `at`.
    pub fn around(self, text: &str, at: usize) -> Range<usize> {
        match self {
            Self::Character => at..at,
            Self::Word => word_at(text, at),
            Self::Paragraph => {
                let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
                let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
                start..end
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Symbol,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36F}').contains(&c) {
        Class::Word
    } else {
        Class::Symbol
    }
}

pub fn next_grapheme(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true)
        .next_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(text.len())
}

pub fn previous_grapheme(text: &str, at: usize) -> usize {
    GraphemeCursor::new(at, text.len(), true)
        .prev_boundary(text, 0)
        .ok()
        .flatten()
        .unwrap_or(0)
}

/// Start of the next word, as Ctrl+Right moves on a PC.
pub fn next_word(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    let Some(first) = rest.chars().next().map(class) else {
        return at;
    };
    let past = rest.trim_start_matches(|c| class(c) == first && first != Class::Space);
    let past = past.trim_start_matches(|c: char| class(c) == Class::Space);
    text.len() - past.len()
}

/// Start of this or the previous word.
pub fn previous_word(text: &str, at: usize) -> usize {
    let before = text[..at].trim_end_matches(|c: char| class(c) == Class::Space);
    let Some(last) = before.chars().next_back().map(class) else {
        return 0;
    };
    before.trim_end_matches(|c| class(c) == last).len()
}

/// Run of characters of one kind around `at`; between two kinds the word
/// wins.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    let before = text[..at].chars().next_back().map(class);
    let after = text[at..].chars().next().map(class);
    let kind = match (before, after) {
        (None, None) => return at..at,
        (Some(Class::Word), _) | (_, Some(Class::Word)) => Class::Word,
        (_, Some(kind)) => kind,
        (Some(kind), None) => kind,
    };
    let start = text[..at].trim_end_matches(|c| class(c) == kind).len();
    let end = text.len() - text[at..].trim_start_matches(|c| class(c) == kind).len();
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_steps() {
        let text = "Größe: 12 px, e\u{301}tat  end";
        let mut stops = std::vec![0];
        while *stops.last().unwrap() < text.len() {
            stops.push(next_word(text, *stops.last().unwrap()));
        }
        let words: Vec<&str> = stops.windows(2).map(|w| &text[w[0]..w[1]]).collect();
        assert_eq!(
            words,
            ["Größe", ": ", "12 ", "px", ", ", "e\u{301}tat  ", "end"]
        );
        let mut at = text.len();
        let mut back = std::vec![at];
        while at > 0 {
            at = previous_word(text, at);
            back.push(at);
        }
        back.reverse();
        assert_eq!(back, stops);
    }

    #[test]
    fn selection_units() {
        let text = "one two\nthree";
        let at = |unit: Unit, at| &text[unit.around(text, at)];
        assert_eq!(at(Unit::Word, 4), "two");
        assert_eq!(at(Unit::Word, 3), "one");
        assert_eq!(at(Unit::Word, 7), "two");
        assert_eq!(at(Unit::Paragraph, 2), "one two");
        assert_eq!(at(Unit::Paragraph, 13), "three");
        assert_eq!(Unit::for_clicks(4), Unit::Character);
        assert_eq!(word_at("", 0), 0..0);
    }

    #[test]
    fn graphemes_stay_whole() {
        let text = "ae\u{301}🇩🇪x";
        let steps: Vec<usize> = core::iter::successors(Some(0), |&at| {
            (at < text.len()).then(|| next_grapheme(text, at))
        })
        .collect();
        assert_eq!(steps, [0, 1, 4, 12, 13]);
        assert_eq!(previous_grapheme(text, 12), 4);
        assert_eq!(previous_grapheme(text, 0), 0);
    }
}
