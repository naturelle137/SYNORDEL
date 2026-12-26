//! Links to objects inside of a text, `[Name](synordel:<id>)`, as whoever
//! shows a text reads them. The format is in `docs/contracts.md`.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::common::ObjectId;

/// Between the name and the id.
pub const MIDDLE: &str = "](synordel:";
/// Digits of an id.
const DIGITS: usize = 32;

/// The id written as its hex digits.
pub fn parse_object_id(text: &str) -> Option<ObjectId> {
    let digits = text.as_bytes().as_chunks::<2>();
    if digits.0.len() != 16 || !digits.1.is_empty() {
        return None;
    }
    let mut bytes = [0; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.0) {
        let digit = |c: u8| char::from(c).to_digit(16);
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(ObjectId { bytes })
}

/// One link of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Bytes of the text, from `[` to `)`.
    pub range: Range<usize>,
    pub name: String,
    pub id: ObjectId,
}

/// The name between the brackets, if it is well formed.
fn name(inner: &str) -> Option<String> {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push(chars.next()?),
            '[' | ']' | '\n' => return None,
            c => out.push(c),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether the byte at `at` follows an odd number of backslashes.
fn is_escaped(text: &str, at: usize) -> bool {
    text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

/// All links of a text, in order.
pub fn find(text: &str) -> Vec<Link> {
    let mut links = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(MIDDLE) {
        let middle = from + found;
        let digits = middle + MIDDLE.len();
        let end = digits + DIGITS;
        let id = text.get(digits..end).and_then(parse_object_id);
        let closed = text.as_bytes().get(end) == Some(&b')');
        let floor = links.last().map_or(0, |link: &Link| link.range.end);
        // The bracket that opens the name, on the same line.
        let nearest = text[floor..middle]
            .rmatch_indices(['[', '\n'])
            .map(|(at, found)| (floor + at, found))
            .find(|(at, found)| *found == "\n" || !is_escaped(text, *at));
        if let (Some(id), true, Some((open, "["))) = (id, closed, nearest)
            && let Some(name) = name(&text[open + 1..middle])
        {
            links.push(Link {
                range: open..end + 1,
                name,
                id,
            });
            from = end + 1;
        } else {
            from = digits;
        }
    }
    links
}

/// The text with every link replaced by its name, for titles, previews and
/// everything else that shows a text to people.
pub fn plain(text: &str) -> Cow<'_, str> {
    let links = find(text);
    if links.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for link in links {
        out.push_str(&text[at..link.range.start]);
        out.push_str(&link.name);
        at = link.range.end;
    }
    out.push_str(&text[at..]);
    Cow::Owned(out)
}
