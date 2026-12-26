//! Changes of a text that are more than typing.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use synordel_appkit::ui::{Document, TextSelection};
use synordel_objects_ui::difference;
use synordel_objects_ui::markup::{self, Kind, Next};

/// Makes `text` the content with one step of undo; the caret stays where it
/// was in what has not changed.
pub fn replace_whole(document: &mut Document, text: &str) {
    let old = document.text();
    let Some(change) = difference::change(&old, text) else {
        return;
    };
    // A unit changes as a whole, so that undo never leaves half of one.
    let new = Document::like(document, text);
    let (mut head, mut tail) = (change.range.start, old.len() - change.range.end);
    loop {
        let before = (head, tail);
        while head > 0 && (document.is_inside_atom(head) || new.is_inside_atom(head)) {
            head = old.floor_char_boundary(head - 1);
        }
        while tail > 0
            && (document.is_inside_atom(old.len() - tail) || new.is_inside_atom(text.len() - tail))
        {
            tail -= 1;
            while !old.is_char_boundary(old.len() - tail) {
                tail -= 1;
            }
        }
        if before == (head, tail) {
            break;
        }
    }
    let change = difference::Change {
        range: head..old.len() - tail,
        text: text[head..text.len() - tail].into(),
    };
    let caret = document.selection().caret;
    let caret = if caret <= change.range.start {
        caret
    } else if caret >= change.range.end {
        caret - change.range.len() + change.text.len()
    } else {
        change.range.start + change.text.len()
    };
    document.replace(change.range, &change.text);
    document.select(TextSelection::at(caret));
}

/// Byte at the end of a line counted from 1; the end of the text if there are
/// not so many.
pub fn end_of_line(text: &str, line: i64) -> usize {
    let skipped = usize::try_from(line.saturating_sub(1)).unwrap_or(0);
    let mut start = 0;
    for _ in 0..skipped {
        match text[start..].find('\n') {
            Some(at) => start += at + 1,
            None => return text.len(),
        }
    }
    start + text[start..].find('\n').unwrap_or(text.len() - start)
}

/// Whole lines that the selection touches.
fn lines(document: &Document, text: &str) -> Range<usize> {
    let range = document.selection().range();
    let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[range.end..].find('\n');
    start..end.map_or(text.len(), |at| range.end + at)
}

fn change_lines(document: &mut Document, change: impl Fn(usize, &str) -> String) {
    let text = document.text();
    let range = lines(document, &text);
    let before = document.selection();
    let old = &text[range.clone()];
    let several = old.contains('\n');
    let new: Vec<String> = old
        .split('\n')
        .enumerate()
        .map(|(index, line)| match several && line.trim().is_empty() {
            true => line.into(),
            false => change(index, line),
        })
        .collect();
    let new = new.join("\n");
    document.replace(range.clone(), &new);
    let end = range.start + new.len();
    document.select(if several {
        TextSelection {
            anchor: range.start,
            caret: end,
        }
    } else {
        // The same distance to the end of the line.
        let left = range.end - before.caret.min(range.end);
        TextSelection::at(end.saturating_sub(left).max(range.start))
    });
}

/// Makes the selected lines headings, items and so on, or plain again.
pub fn toggle(document: &mut Document, kind: Kind) {
    change_lines(document, |index, line| {
        let kind = match kind {
            Kind::Numbered(first) => Kind::Numbered(first + index as u32),
            kind => kind,
        };
        markup::toggled(line, kind)
    });
}

pub fn tick(document: &mut Document) {
    change_lines(document, |_, line| markup::ticked(line));
}

/// Ticks the task at `at`, wherever the caret is. Both signs are equally long,
/// so the caret and a selection stay where they are.
pub fn tick_at(document: &mut Document, at: usize) {
    let before = document.selection();
    document.select(TextSelection::at(at));
    tick(document);
    document.select(before);
}

/// Goes on with a list after the user has pressed Enter: call it after a
/// change that made the text `grown` bytes longer. Returns whether it changed
/// anything.
pub fn continue_list(document: &mut Document, grown: usize) -> bool {
    let caret = document.selection().caret;
    if grown == 0 || !document.selection().is_empty() || caret < grown {
        return false;
    }
    let typed = document.slice(caret - grown..caret);
    // A line break and the indent of the line before.
    if !typed.starts_with('\n') || !typed[1..].bytes().all(|b| b == b' ' || b == b'\t') {
        return false;
    }
    let end = caret - grown;
    let before = document.slice(0..end);
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    match markup::after_enter(&before[start..]) {
        Next::Nothing => false,
        Next::Continue(marker) => {
            document.replace(caret..caret, &marker);
            true
        }
        Next::End => {
            document.replace(start..caret, "");
            true
        }
    }
}

/// Replaces the selected match. False if the selection is none.
pub fn replace_match(document: &mut Document, query: &str, by: &str) -> bool {
    let range = document.selection().range();
    // A link is not text to be replaced.
    if !document.find_all(query).contains(&range) || document.is_atom(&range) {
        return false;
    }
    document.replace(range, by);
    true
}

/// Replaces all matches in one step of undo and returns their number.
pub fn replace_all(document: &mut Document, query: &str, by: &str) -> usize {
    let mut found = document.find_all(query);
    found.retain(|range| !document.is_atom(range));
    let (Some(first), Some(last)) = (found.first(), found.last()) else {
        return 0;
    };
    let whole = first.start..last.end;
    let text = document.text();
    let mut new = String::new();
    let mut at = whole.start;
    for range in &found {
        new.push_str(&text[at..range.start]);
        new.push_str(by);
        at = range.end;
    }
    document.replace(whole, &new);
    found.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_appkit::contracts::common::ObjectId;
    use synordel_objects_ui::links;

    fn document(text: &str, caret: usize) -> Document {
        let mut document = Document::new(text);
        document.select(TextSelection::at(caret));
        document
    }

    fn enter(document: &mut Document, indent: &str) {
        let caret = document.selection().caret;
        document.replace(caret..caret, &alloc::format!("\n{indent}"));
        continue_list(document, 1 + indent.len());
    }

    #[test]
    fn lists_continue() {
        let mut d = document("- Milch", 7);
        enter(&mut d, "");
        assert_eq!(d.text(), "- Milch\n- ");
        enter(&mut d, "");
        assert_eq!((d.text().as_str(), d.selection().caret), ("- Milch\n", 8));
        let mut d = document("a\n  - [x] b", 11);
        enter(&mut d, "  ");
        assert_eq!(d.text(), "a\n  - [x] b\n  - [ ] ");
        // In the middle of an item the rest goes with the new one.
        let mut d = document("1. eins zwei", 7);
        enter(&mut d, "");
        assert_eq!(d.text(), "1. eins\n2.  zwei");
        let mut d = document("Text", 4);
        enter(&mut d, "");
        assert_eq!(d.text(), "Text\n");
        assert!(!continue_list(&mut document("- a", 3), 1));
        assert!(!continue_list(&mut document("", 0), 1));
    }

    #[test]
    fn lines_become_something_else() {
        let mut d = document("eins\nzwei", 6);
        toggle(&mut d, Kind::Heading(2));
        assert_eq!(
            (d.text().as_str(), d.selection().caret),
            ("eins\n## zwei", 9)
        );
        toggle(&mut d, Kind::Heading(2));
        assert_eq!((d.text().as_str(), d.selection().caret), ("eins\nzwei", 6));
        d.select_all();
        toggle(&mut d, Kind::Task(false));
        assert_eq!(d.text(), "- [ ] eins\n- [ ] zwei");
        tick(&mut d);
        assert_eq!(d.text(), "- [x] eins\n- [x] zwei");
        assert!(d.undo() && d.undo());
        assert_eq!(d.text(), "eins\nzwei");
        let mut list = document("oben\n- [ ] Milch", 2);
        tick_at(&mut list, 5);
        assert_eq!(
            (list.text().as_str(), list.selection().caret),
            ("oben\n- [x] Milch", 2)
        );
        d.select_all();
        toggle(&mut d, Kind::Numbered(1));
        assert_eq!(d.text(), "1. eins\n2. zwei");
        let mut empty = document("", 0);
        toggle(&mut empty, Kind::Item);
        assert_eq!((empty.text().as_str(), empty.selection().caret), ("- ", 2));
    }

    #[test]
    fn ends_of_lines() {
        let text = "ab\n\nä\n";
        for (line, end) in [(-3, 2), (1, 2), (2, 3), (3, 6), (4, 7), (99, 7)] {
            assert_eq!(end_of_line(text, line), end, "{line}");
        }
    }

    #[test]
    fn matches_are_replaced_together() {
        let mut d = document("Rom, rom und Romeo", 0);
        assert!(!replace_match(&mut d, "rom", "Oslo"));
        assert_eq!(replace_all(&mut d, "rom", "Oslo"), 3);
        assert_eq!(d.text(), "Oslo, Oslo und Osloeo");
        d.undo();
        assert_eq!(d.text(), "Rom, rom und Romeo");
        assert_eq!(replace_all(&mut d, "x", "y"), 0);
    }

    fn linked(text: &str) -> Document {
        let mut document = Document::new(text);
        document.set_atoms(alloc::rc::Rc::new(synordel_objects_ui::links::atoms));
        document
    }

    #[test]
    fn a_link_is_one_unit_for_changes() {
        let id = ObjectId { bytes: [1; 16] };
        let (old, new) = (links::write("Plan", &id), links::write("Planung", &id));
        let text = alloc::format!("Siehe {old} für Plan.");
        let mut d = linked(&text);
        replace_whole(&mut d, &alloc::format!("Siehe {new} für Plan."));
        assert!(d.text().contains(&new));
        // Renaming quietly, then undo: no half of a link.
        d.rewrite_atoms(|_| Some(links::write("Neu", &id)));
        d.undo();
        assert_eq!(links::find(&d.text()).len(), 1);
        assert!(d.text().starts_with("Siehe [") && d.text().ends_with(") für Plan."));
        // Replacing leaves links alone.
        let mut d = linked(&text);
        assert_eq!(replace_all(&mut d, "plan", "Ziel"), 1);
        assert_eq!(d.text(), alloc::format!("Siehe {old} für Ziel."));
    }

    #[test]
    fn a_new_text_keeps_the_caret() {
        let mut d = document("eins zwei drei", 14);
        replace_whole(&mut d, "eins drei");
        assert_eq!((d.text().as_str(), d.selection().caret), ("eins drei", 9));
        let mut d = document("eins zwei drei", 2);
        replace_whole(&mut d, "eins und zwei drei");
        assert_eq!(d.selection().caret, 2);
        d.undo();
        assert_eq!(d.text(), "eins zwei drei");
    }
}
