//! The tokenizer of the original model (XLM-R), reproduced: the precompiled
//! character map of SentencePiece, punctuation as words of its own, `▁` for
//! spaces and the most probable split into vocabulary tokens.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use unicode_segmentation::UnicodeSegmentation;

use crate::model::Model;

/// Longer texts are cut before they are worked on.
const MAX_INPUT: usize = 64 << 10;
/// Graphemes from this many bytes on are mapped character by character.
const WHOLE_GRAPHEME: usize = 6;
/// What an unknown character costs more than the rarest token.
const UNKNOWN_PENALTY: f32 = 10.0;

/// The character map: a length, a double array trie of that many bytes and the
/// replacements, each ended by a zero byte.
struct Charsmap<'a> {
    trie: &'a [u8],
    replacements: &'a [u8],
}

fn charsmap(bytes: &[u8]) -> Option<Charsmap<'_>> {
    let (length, rest) = bytes.split_first_chunk::<4>()?;
    let (trie, replacements) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
    Some(Charsmap { trie, replacements })
}

/// Empty (no mapping), or the two parts fit into it.
pub(crate) fn charsmap_is_sound(bytes: &[u8]) -> bool {
    bytes.is_empty() || charsmap(bytes).is_some_and(|c| c.trie.len() % 4 == 0)
}

impl<'a> Charsmap<'a> {
    fn unit(&self, position: usize) -> Option<u32> {
        let bytes = self.trie.get(position.checked_mul(4)?..)?;
        bytes.first_chunk().map(|b| u32::from_le_bytes(*b))
    }

    /// The replacement of the shortest beginning of `text` that has one.
    fn replacement(&self, text: &str) -> Option<&'a str> {
        let offset = |unit: u32| ((unit >> 10) << ((unit & (1 << 9)) >> 6)) as usize;
        let mut position = offset(self.unit(0)?);
        for byte in text.bytes().take_while(|b| *b != 0) {
            position ^= usize::from(byte);
            let unit = self.unit(position)?;
            if unit & 0x8000_00ff != u32::from(byte) {
                return None;
            }
            position ^= offset(unit);
            if (unit >> 8) & 1 == 1 {
                let value = (self.unit(position)? & 0x7fff_ffff) as usize;
                let rest = self.replacements.get(value..)?;
                let end = rest.iter().position(|b| *b == 0)?;
                return core::str::from_utf8(&rest[..end]).ok();
            }
        }
        None
    }
}

/// The text as the vocabulary knows it: words joined by `▁`, one in front.
fn normalise(map: &[u8], text: &str) -> String {
    let mut end = text.len().min(MAX_INPUT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    let mapped = match charsmap(map) {
        Some(map) => {
            let mut mapped = String::new();
            for grapheme in text.graphemes(true) {
                if grapheme.len() < WHOLE_GRAPHEME
                    && let Some(replacement) = map.replacement(grapheme)
                {
                    mapped.push_str(replacement);
                    continue;
                }
                for (at, c) in grapheme.char_indices() {
                    match map.replacement(&grapheme[at..at + c.len_utf8()]) {
                        Some(replacement) => mapped.push_str(replacement),
                        None => mapped.push(c),
                    }
                }
            }
            mapped
        }
        None => String::from(text),
    };
    let mut out = String::new();
    let mut apart = true;
    for c in mapped.chars() {
        if c.is_whitespace() {
            apart = true;
            continue;
        }
        let punctuation = c.is_ascii_punctuation();
        if apart || punctuation {
            out.push('▁');
        }
        out.push(c);
        apart = punctuation;
    }
    out
}

pub(crate) fn tokenize(model: &Model<'_>, text: &str) -> Vec<u32> {
    let text = normalise(model.charsmap, text);
    let bytes = text.as_bytes();
    // Best way to each position: score, where its last token starts, the token
    // (`None`: an unknown character).
    let mut best: Vec<(f32, usize, Option<u32>)> =
        vec![(f32::NEG_INFINITY, 0, None); bytes.len() + 1];
    best[0].0 = 0.0;
    let offer =
        |best: &mut Vec<(f32, usize, Option<u32>)>, from: usize, to: usize, score, token| {
            let total = best[from].0 + score;
            if total > best[to].0 {
                best[to] = (total, from, token);
            }
        };
    for (start, c) in text.char_indices() {
        let mut range = 0..model.count();
        let mut single = false;
        for length in 1..=bytes.len() - start {
            let at = length - 1;
            let wanted = Some(bytes[start + at]);
            let byte = |index| model.token_bytes(index).get(at).copied();
            let low = partition(range.clone(), |i| byte(i) < wanted);
            let high = partition(low..range.end, |i| byte(i) <= wanted);
            range = low..high;
            if range.is_empty() {
                break;
            }
            // A token that is exactly this long sorts in front of its
            // continuations.
            if model.token_bytes(range.start).len() == length {
                let token = range.start;
                offer(
                    &mut best,
                    start,
                    start + length,
                    model.score(token),
                    Some(token as u32),
                );
                single |= length == c.len_utf8();
            }
        }
        if !single {
            let score = model.min_score - UNKNOWN_PENALTY;
            offer(&mut best, start, start + c.len_utf8(), score, None);
        }
    }
    let mut out = Vec::new();
    let mut at = bytes.len();
    while at > 0 {
        let (_, from, token) = best[at];
        out.extend(token);
        // Every position that is reached was reached from before it.
        at = from;
    }
    out.reverse();
    out
}

/// The first index of the range for which `before` is false.
fn partition(range: core::ops::Range<usize>, before: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (range.start, range.end);
    while low < high {
        let middle = low + (high - low) / 2;
        if before(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}
