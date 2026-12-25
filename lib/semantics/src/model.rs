//! The model file.
//!
//! All numbers little endian, sections without padding:
//!
//! | Part | Bytes |
//! |---|---|
//! | magic `SYNSEM\x01\0` | 8 |
//! | dimensions, tokens, charsmap length, string length (`u32`) | 16 |
//! | score of the rarest token of the original vocabulary (`f32`) | 4 |
//! | charsmap of the original normaliser | |
//! | end of each token in the strings (`u32`) | 4 · tokens |
//! | token strings, ascending by bytes | |
//! | token scores, then row scales (`f32`) | 8 · tokens |
//! | rows (`i8`) | tokens · dimensions |

use alloc::vec;
use alloc::vec::Vec;

use crate::index::Vector;
use crate::tokenizer;

const MAGIC: &[u8; 8] = b"SYNSEM\x01\0";
const HEADER: usize = 28;
const MAX_DIMENSIONS: usize = 1024;
const MAX_TOKENS: usize = 1 << 22;
/// Tokens of one embedded text; what follows is ignored.
const MAX_TOKENS_PER_TEXT: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a model file, or of a version this code does not know.
    Format,
    /// The parts do not fit together.
    Damaged,
}

/// One entry of the vocabulary, as [`build`] takes it.
pub struct Token<'a> {
    pub text: &'a str,
    pub score: f32,
    pub vector: &'a [f32],
}

pub struct Model<'a> {
    dimensions: usize,
    count: usize,
    pub(crate) min_score: f32,
    pub(crate) charsmap: &'a [u8],
    ends: &'a [u8],
    strings: &'a [u8],
    scores: &'a [u8],
    scales: &'a [u8],
    rows: &'a [u8],
}

fn word(bytes: &[u8], index: usize) -> [u8; 4] {
    bytes
        .get(index * 4..index * 4 + 4)
        .and_then(|b| b.try_into().ok())
        .unwrap_or_default()
}

impl<'a> Model<'a> {
    pub fn load(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < HEADER || &bytes[..8] != MAGIC {
            return Err(Error::Format);
        }
        let number = |index| u32::from_le_bytes(word(&bytes[8..HEADER], index)) as usize;
        let (dimensions, count) = (number(0), number(1));
        let (charsmap_len, strings_len) = (number(2), number(3));
        let min_score = f32::from_le_bytes(word(&bytes[8..HEADER], 4));
        if !(1..=MAX_DIMENSIONS).contains(&dimensions)
            || !(1..=MAX_TOKENS).contains(&count)
            || !min_score.is_finite()
        {
            return Err(Error::Damaged);
        }
        let mut rest = &bytes[HEADER..];
        let mut take = |length: usize| -> Result<&'a [u8], Error> {
            let (part, after) = rest.split_at_checked(length).ok_or(Error::Damaged)?;
            rest = after;
            Ok(part)
        };
        let charsmap = take(charsmap_len)?;
        let ends = take(count * 4)?;
        let strings = take(strings_len)?;
        let scores = take(count * 4)?;
        let scales = take(count * 4)?;
        let rows = take(count.checked_mul(dimensions).ok_or(Error::Damaged)?)?;
        if !rest.is_empty() || !tokenizer::charsmap_is_sound(charsmap) {
            return Err(Error::Damaged);
        }
        let model = Model {
            dimensions,
            count,
            min_score,
            charsmap,
            ends,
            strings,
            scores,
            scales,
            rows,
        };
        // The search of the tokenizer relies on the order.
        let mut start = 0;
        let mut previous: &[u8] = &[];
        for index in 0..count {
            let end = u32::from_le_bytes(word(ends, index)) as usize;
            let token = strings.get(start..end).ok_or(Error::Damaged)?;
            let finite = f32::from_le_bytes(word(scores, index)).is_finite()
                && f32::from_le_bytes(word(scales, index)).is_finite();
            if token <= previous || !finite {
                return Err(Error::Damaged);
            }
            (previous, start) = (token, end);
        }
        if start != strings_len {
            return Err(Error::Damaged);
        }
        Ok(model)
    }

    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    /// Tokens of the vocabulary.
    pub fn count(&self) -> usize {
        self.count
    }

    pub(crate) fn token_bytes(&self, index: usize) -> &'a [u8] {
        let start = match index {
            0 => 0,
            n => u32::from_le_bytes(word(self.ends, n - 1)) as usize,
        };
        let end = u32::from_le_bytes(word(self.ends, index)) as usize;
        self.strings.get(start..end).unwrap_or_default()
    }

    pub(crate) fn score(&self, index: usize) -> f32 {
        f32::from_le_bytes(word(self.scores, index))
    }

    /// The token as text.
    pub fn token(&self, index: u32) -> &'a str {
        core::str::from_utf8(self.token_bytes(index as usize)).unwrap_or_default()
    }

    /// Indices of the tokens of a text; unknown characters are left out.
    pub fn tokenize(&self, text: &str) -> Vec<u32> {
        tokenizer::tokenize(self, text)
    }

    /// The normalised mean of the token vectors. `None`: nothing in the text
    /// is known.
    pub fn embed(&self, text: &str) -> Option<Vector> {
        let mut tokens = self.tokenize(text);
        tokens.truncate(MAX_TOKENS_PER_TEXT);
        let mut sum = vec![0f32; self.dimensions];
        for token in tokens {
            let token = token as usize;
            let scale = f32::from_le_bytes(word(self.scales, token));
            let Some(row) = self
                .rows
                .get(token * self.dimensions..(token + 1) * self.dimensions)
            else {
                continue;
            };
            for (sum, value) in sum.iter_mut().zip(row) {
                *sum += scale * f32::from(*value as i8);
            }
        }
        Vector::normalised(&sum)
    }
}

/// Writes a model file. The same input gives the same bytes. Tokens may come
/// in any order; a token given twice keeps its first entry. `None`: the input
/// cannot be a model (no tokens, or a vector of the wrong length).
pub fn build(
    dimensions: usize,
    min_score: f32,
    charsmap: &[u8],
    mut tokens: Vec<Token<'_>>,
) -> Option<Vec<u8>> {
    tokens.retain(|t| !t.text.is_empty());
    tokens.sort_by(|a, b| a.text.as_bytes().cmp(b.text.as_bytes()));
    tokens.dedup_by(|later, first| later.text == first.text);
    if tokens.is_empty() || tokens.iter().any(|t| t.vector.len() != dimensions) {
        return None;
    }
    let strings_len: usize = tokens.iter().map(|t| t.text.len()).sum();
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    for number in [dimensions, tokens.len(), charsmap.len(), strings_len] {
        out.extend_from_slice(&u32::try_from(number).ok()?.to_le_bytes());
    }
    out.extend_from_slice(&min_score.to_le_bytes());
    out.extend_from_slice(charsmap);
    let mut end = 0u32;
    for token in &tokens {
        end = end.checked_add(u32::try_from(token.text.len()).ok()?)?;
        out.extend_from_slice(&end.to_le_bytes());
    }
    for token in &tokens {
        out.extend_from_slice(token.text.as_bytes());
    }
    for token in &tokens {
        out.extend_from_slice(&token.score.to_le_bytes());
    }
    let scale = |vector: &[f32]| vector.iter().fold(0f32, |m, v| m.max(v.abs())) / 127.0;
    for token in &tokens {
        out.extend_from_slice(&scale(token.vector).to_le_bytes());
    }
    for token in &tokens {
        let scale = scale(token.vector);
        out.extend(token.vector.iter().map(|v| {
            if scale > 0.0 {
                libm::roundf(v / scale) as i8 as u8
            } else {
                0
            }
        }));
    }
    Some(out)
}
