//! Links to objects inside of a text, `[Name](synordel:<id>)`; the format is in
//! `docs/contracts.md`. A link in a text is a name and a number, never a
//! right: see `contracts/links.sidl`.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::ui::Atom;
use synordel_appkit::values::{object_id, parse_object_id};

/// Between the name and the id.
const MIDDLE: &str = "](synordel:";
/// Digits of an id.
const DIGITS: usize = 32;
/// Characters of a name kept in a link.
const LONGEST_NAME: usize = 200;

/// One link of a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Bytes of the text, from `[` to `)`.
    pub range: Range<usize>,
    pub name: String,
    pub id: ObjectId,
}

/// The text of a link.
pub fn write(name: &str, id: &ObjectId) -> String {
    let mut out = String::from("[");
    let mut count = 0;
    for c in name.chars() {
        if count == LONGEST_NAME {
            out.push('…');
            break;
        }
        count += 1;
        match c {
            '\\' | '[' | ']' => out.extend(['\\', c]),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    if count == 0 {
        out.push('…');
    }
    out.push_str(MIDDLE);
    out.push_str(&object_id(id));
    out.push(')');
    out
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

/// The ids a text mentions, each once.
pub fn ids(text: &str) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = find(text).into_iter().map(|link| link.id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Links as units of an editor: shown as their names.
pub fn atoms(text: &str) -> Vec<Atom> {
    let atom = |link: Link| Atom {
        range: link.range,
        label: link.name,
    };
    find(text).into_iter().map(atom).collect()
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

/// The sentence of `text` with the first link to `id`, without markers of
/// lines, at most `longest` characters.
pub fn sentence(text: &str, id: &ObjectId, longest: usize) -> Option<String> {
    let link = find(text).into_iter().find(|link| link.id == *id)?;
    let line_start = text[..link.range.start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = text[link.range.end..].find('\n');
    let line_end = line_end.map_or(text.len(), |at| link.range.end + at);
    let line = &text[line_start..line_end];
    let body = crate::markup::line(line).text.min(link.range.start - line_start);
    // The line as people see it, and where the link is in it.
    let before = plain(&line[body..link.range.start - line_start]);
    let after = plain(&line[link.range.end - line_start..]);
    let ends = |c: char| matches!(c, '.' | '!' | '?');
    let start = before
        .char_indices()
        .rev()
        .find(|(at, c)| ends(*c) && before[at + 1..].starts_with(' '))
        .map_or(0, |(at, _)| at + 2);
    let end = after
        .char_indices()
        .find(|(at, c)| ends(*c) && after[at + 1..].chars().next().is_none_or(|c| c == ' '))
        .map_or(after.len(), |(at, _)| at + 1);
    let head: Vec<char> = before[start..].chars().filter(|c| *c != '*').collect();
    let tail = link.name.chars().chain(after[..end].chars());
    // What does not fit is cut in front of the link first.
    let keep = longest / 2;
    let mut out = String::new();
    if head.len() > keep {
        out.push_str("… ");
    }
    out.extend(&head[head.len().saturating_sub(keep)..]);
    let mut room = longest.saturating_sub(out.chars().count());
    for c in tail.filter(|c| *c != '*') {
        if room == 0 {
            out.push('…');
            break;
        }
        out.push(c);
        room -= 1;
    }
    Some(out.trim().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(byte: u8) -> ObjectId {
        ObjectId { bytes: [byte; 16] }
    }

    #[test]
    fn names_survive_being_written() {
        for name in ["Einkauf", "[a] (b)", r"c:\x\", "ü ]( synordel:", "x [y"] {
            let text = alloc::format!("vor {} nach", write(name, &id(7)));
            let found = find(&text);
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!((found[0].name.as_str(), found[0].id), (name, id(7)));
            assert_eq!(plain(&text), alloc::format!("vor {name} nach"));
        }
        assert_eq!(find(&write("a\nb", &id(1)))[0].name, "a b");
        assert_eq!(find(&write("", &id(1)))[0].name, "…");
        assert!(write(&"ä".repeat(900), &id(1)).len() < 500);
    }

    #[test]
    fn only_whole_links_count() {
        let good = write("a", &id(1));
        for text in [
            "[a](synordel:12)",
            "[a](synordel:zz010101010101010101010101010101)",
            "a](synordel:01010101010101010101010101010101)",
            "[a\nb](synordel:01010101010101010101010101010101)",
            "\\[a](synordel:01010101010101010101010101010101)",
            "[](synordel:01010101010101010101010101010101)",
            "[a](synordel:01010101010101010101010101010101",
            "[a](https://synordel.org)",
        ] {
            assert!(find(text).is_empty(), "{text}");
        }
        // The nearest bracket opens the link.
        let text = alloc::format!("[x] {good}{good}");
        let found = find(&text);
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].range.clone()], good);
        assert_eq!(ids(&text), [id(1)]);
    }

    #[test]
    fn the_sentence_with_a_link() {
        let link = write("Planung", &id(2));
        let text = alloc::format!("Titel\n- [ ] Erst das. Dann {link} lesen. Danach nichts.\n");
        assert_eq!(
            sentence(&text, &id(2), 100).as_deref(),
            Some("Dann Planung lesen.")
        );
        assert_eq!(sentence(&text, &id(3), 100), None);
        let long = alloc::format!("{}{link}{}", "wort ".repeat(50), " ende".repeat(50));
        let cut = sentence(&long, &id(2), 60).unwrap();
        assert!(cut.starts_with("… ") && cut.contains("Planung") && cut.ends_with('…'));
        assert!(cut.chars().count() <= 64, "{cut}");
        assert_eq!(
            sentence(&link, &id(2), 100).as_deref(),
            Some("Planung")
        );
    }
}
