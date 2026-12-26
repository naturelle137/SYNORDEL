//! Title and artist, as the file says them.

use alloc::string::String;
use alloc::vec::Vec;

/// Characters that are kept of one text.
const LIMIT: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
}

/// One line without control characters.
pub(crate) fn clean(text: &str) -> String {
    let line: String = text
        .split('\0')
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(LIMIT)
        .collect();
    line.trim().into()
}

/// UTF-8, else Latin-1, as old files have it.
pub(crate) fn text(bytes: &[u8]) -> String {
    let bytes = &bytes[..bytes.len().min(4 * LIMIT)];
    match core::str::from_utf8(bytes) {
        Ok(text) => clean(text),
        Err(_) => clean(&latin1(bytes)),
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

fn utf16(bytes: &[u8], little: bool) -> String {
    let (bytes, little) = match bytes {
        [0xff, 0xfe, rest @ ..] => (rest, true),
        [0xfe, 0xff, rest @ ..] => (rest, false),
        _ => (bytes, little),
    };
    let units = bytes.as_chunks::<2>().0.iter().map(|&pair| match little {
        true => u16::from_le_bytes(pair),
        false => u16::from_be_bytes(pair),
    });
    let text: String = char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .take(2 * LIMIT)
        .collect();
    clean(&text)
}

/// Size of the ID3v2 block at the start, 0 without one.
pub(crate) fn id3v2_size(file: &[u8]) -> usize {
    let Some(&[b'I', b'D', b'3', version, _, flags, a, b, c, d]) = file.first_chunk::<10>()
    else {
        return 0;
    };
    if version == 0xff {
        return 0;
    }
    let footer = if flags & 0x10 != 0 { 10 } else { 0 };
    10 + syncsafe([a, b, c, d]) + footer
}

fn syncsafe(bytes: [u8; 4]) -> usize {
    bytes
        .iter()
        .fold(0, |all, &b| all << 7 | usize::from(b & 0x7f))
}

/// ID3v2 at the start, ID3v1 at the end for what that does not say.
pub(crate) fn id3(file: &[u8]) -> Tags {
    let mut tags = id3v2(file);
    if let Some(old) = file.len().checked_sub(128).map(|at| &file[at..])
        && old.starts_with(b"TAG")
    {
        if tags.title.is_empty() {
            tags.title = text(&old[3..33]);
        }
        if tags.artist.is_empty() {
            tags.artist = text(&old[33..63]);
        }
    }
    tags
}

fn id3v2(file: &[u8]) -> Tags {
    let mut tags = Tags::default();
    let size = id3v2_size(file);
    if size == 0 {
        return tags;
    }
    let version = file[3];
    let mut rest = &file[10..size.min(file.len())];
    // An extended header comes before the frames.
    if version >= 3
        && file[5] & 0x40 != 0
        && let Some(&[a, b, c, d]) = rest.first_chunk::<4>()
    {
        let skip = match version {
            3 => (u32::from_be_bytes([a, b, c, d]) as usize).saturating_add(4),
            _ => syncsafe([a, b, c, d]),
        };
        rest = rest.get(skip..).unwrap_or_default();
    }
    let (id_length, header) = if version == 2 { (3, 6) } else { (4, 10) };
    while rest.len() >= header && rest[0] != 0 {
        let id = &rest[..id_length];
        let length = match version {
            2 => usize::from(rest[3]) << 16 | usize::from(rest[4]) << 8 | usize::from(rest[5]),
            3 => u32::from_be_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize,
            _ => syncsafe([rest[4], rest[5], rest[6], rest[7]]),
        };
        let Some(body) = rest[header..].get(..length) else {
            break;
        };
        let into = match id {
            b"TIT2" | b"TT2" => Some(&mut tags.title),
            b"TPE1" | b"TP1" => Some(&mut tags.artist),
            _ => None,
        };
        if let (Some(into), Some((&encoding, value))) = (into, body.split_first()) {
            let value = &value[..value.len().min(4 * LIMIT)];
            *into = match encoding {
                1 => utf16(value, true),
                2 => utf16(value, false),
                3 => text(value),
                _ => clean(&latin1(value)),
            };
        }
        rest = &rest[header + length..];
    }
    tags
}

/// Comments of FLAC: `count` entries `NAME=value` after the vendor.
pub(crate) fn vorbis(block: &[u8]) -> Tags {
    let mut tags = Tags::default();
    let length = |rest: &[u8]| {
        let bytes = rest.get(..4).and_then(|l| l.try_into().ok());
        bytes.map(|l| u32::from_le_bytes(l) as usize)
    };
    // The vendor, then the number of entries, which is only a hint.
    let Some(vendor) = length(block) else {
        return tags;
    };
    let mut rest = block.get(vendor.saturating_add(8)..).unwrap_or_default();
    let mut entries: Vec<&[u8]> = Vec::new();
    while let Some(size) = length(rest) {
        let Some(entry) = rest[4..].get(..size) else {
            break;
        };
        entries.push(entry);
        rest = &rest[4 + size..];
    }
    for entry in entries {
        let Some(at) = entry.iter().position(|&b| b == b'=') else {
            continue;
        };
        let (name, value) = (&entry[..at], &entry[at + 1..]);
        if name.eq_ignore_ascii_case(b"title") {
            tags.title = text(value);
        } else if name.eq_ignore_ascii_case(b"artist") {
            tags.artist = text(value);
        }
    }
    tags
}
