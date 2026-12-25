//! Cutting a text into the pieces that are embedded on their own.

use alloc::vec::Vec;
use core::ops::Range;

/// Text beyond this is not looked at, as in the word index of the store.
pub const MAX_TEXT: usize = 512 << 10;
/// Longest piece in bytes; longer sentences are cut between words.
pub const MAX_PIECE: usize = 400;

/// Byte ranges of the lines and sentences of `text`, without surrounding
/// white space and without pieces that hold no letter or digit.
pub fn pieces(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    // The last white space inside of the piece that is open.
    let mut space = None;
    let mut previous = ' ';
    for (at, c) in text.char_indices() {
        if at >= MAX_TEXT {
            break;
        }
        // "z. B." and "3. Mai" stay together: a sentence ends after a word of
        // at least two letters.
        let sentence = c.is_whitespace() && matches!(previous, '.' | '!' | '?') && {
            let before = &text[start..at - 1];
            before
                .chars()
                .rev()
                .take_while(|c| c.is_alphabetic())
                .count()
                != 1
                && !before.ends_with(|c: char| c.is_ascii_digit())
        };
        if c == '\n' || sentence {
            keep(&mut out, text, start..at);
            (start, space) = (at, None);
        } else if at + c.len_utf8() - start > MAX_PIECE {
            let cut = space.unwrap_or(at);
            keep(&mut out, text, start..cut);
            (start, space) = (cut, None);
        }
        if c.is_whitespace() && at > start {
            space = Some(at);
        }
        previous = c;
    }
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    keep(&mut out, text, start..end);
    out
}

fn keep(out: &mut Vec<Range<usize>>, text: &str, range: Range<usize>) {
    let Some(piece) = text.get(range.clone()) else {
        return;
    };
    if !piece.chars().any(char::is_alphanumeric) {
        return;
    }
    let start = range.start + (piece.len() - piece.trim_start().len());
    out.push(start..start + piece.trim().len());
}
