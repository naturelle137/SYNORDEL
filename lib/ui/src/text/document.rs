//! Text in memory: made for documents of megabytes.
//!
//! The text is kept in pieces, normally one per paragraph, so that typing
//! touches only one of them. Very long paragraphs are split at a space; the
//! editor then starts a new line there, but the text stays the same.

use super::atom::{Atom, Atoms, Shown};
use super::words;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, Ref, RefCell};
use core::ops::Range;
use core::time::Duration;

/// Longest piece and the size it is split to.
const LONGEST: usize = 8192;
const SPLIT: usize = 4096;
/// Steps that can be undone, and the text they may hold together.
const UNDO_STEPS: usize = 1000;
const UNDO_BYTES: usize = 32 << 20;
/// Typing without a pause this long is undone as a whole.
const PAUSE: Duration = Duration::from_millis(1500);

pub(crate) struct Piece {
    pub text: String,
    /// A line break follows; otherwise the paragraph goes on.
    pub ends: bool,
    /// Height in the editor with the key it was measured for, see there.
    pub height: Cell<(u64, i32)>,
}

impl Piece {
    fn new(text: String, ends: bool) -> Self {
        Self {
            text,
            ends,
            height: Cell::new((0, 0)),
        }
    }

    fn len(&self) -> usize {
        self.text.len() + self.ends as usize
    }
}

/// Byte in a piece. A position between two parts of a split paragraph is the
/// start of the second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Position {
    pub piece: usize,
    pub byte: usize,
}

/// Range from the fixed end to the caret, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub caret: usize,
}

impl Selection {
    pub const fn at(caret: usize) -> Self {
        Self {
            anchor: caret,
            caret,
        }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.caret
    }
}

/// One replacement, reversible.
struct Change {
    at: usize,
    removed: String,
    inserted: String,
}

struct Undo {
    changes: Vec<Change>,
    before: Selection,
    /// Further typing may join this step.
    open: bool,
    last: Duration,
}

/// What an edit did to the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edited {
    pub at: usize,
    pub removed: usize,
    pub inserted: usize,
}

/// Editable text with selection and undo.
pub struct Document {
    pieces: Vec<Piece>,
    length: usize,
    selection: Selection,
    single_line: bool,
    undo: Vec<Undo>,
    redo: Vec<Undo>,
    undo_bytes: usize,
    revision: u64,
    /// Scroll position of the editor: the first piece it shows. Kept here
    /// because edits above it move it.
    pub(crate) top: usize,
    atoms: Option<Atoms>,
    /// Caret on the surface as the editor saw it last.
    caret_at: Cell<synordel_gfx::Rect>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new("")
    }
}

/// Line breaks of other systems become `\n`.
fn unify(text: &str) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.into()
    }
}

/// Splits text into pieces. The last one has no line break. No unit is cut.
fn pieces(text: &str, atoms: Option<&Atoms>) -> Vec<Piece> {
    let mut list = Vec::with_capacity(text.len() / 40 + 1);
    let mut paragraphs = text.split('\n').peekable();
    while let Some(mut paragraph) = paragraphs.next() {
        while paragraph.len() > LONGEST {
            let mut at = split_at(paragraph);
            if let Some(atoms) = atoms {
                // Units are short: one that is cut begins not far before.
                let mut limit = LONGEST;
                while !paragraph.is_char_boundary(limit) {
                    limit -= 1;
                }
                let inside = atoms(&paragraph[..limit]).into_iter();
                let cut = |atom: &Atom| atom.range.start < at && at < atom.range.end;
                if let Some(atom) = inside.into_iter().find(cut) {
                    at = match atom.range.start {
                        0 => atom.range.end,
                        start => start,
                    };
                }
            }
            list.push(Piece::new(paragraph[..at].into(), false));
            paragraph = &paragraph[at..];
        }
        list.push(Piece::new(paragraph.into(), paragraphs.peek().is_some()));
    }
    list
}

/// Good place to split a long text: after the last space before `SPLIT`.
fn split_at(text: &str) -> usize {
    let mut limit = SPLIT;
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    match text[..limit].rfind(' ') {
        Some(space) if space > SPLIT / 2 => space + 1,
        _ => words::previous_grapheme(text, limit).max(1),
    }
}

impl Document {
    pub fn new(text: &str) -> Self {
        let text = unify(text);
        Self {
            length: text.len(),
            pieces: pieces(&text, None),
            selection: Selection::default(),
            single_line: false,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            revision: 0,
            top: 0,
            atoms: None,
            caret_at: Cell::default(),
        }
    }

    /// Another text with the units of this document.
    pub fn like(document: &Document, text: &str) -> Document {
        let mut new = Document::new(text);
        if let Some(atoms) = &document.atoms {
            new.set_atoms(atoms.clone());
        }
        new
    }

    /// Makes the parts `atoms` finds units. Before the first edit.
    pub fn set_atoms(&mut self, atoms: Atoms) {
        self.pieces = pieces(&self.text(), Some(&atoms));
        self.atoms = Some(atoms);
        self.revision += 1;
    }

    /// The units of a paragraph.
    pub(crate) fn atoms_in(&self, paragraph: &str) -> Vec<Atom> {
        self.atoms
            .as_ref()
            .map(|atoms| atoms(paragraph))
            .unwrap_or_default()
    }

    /// The unit that `at` lies inside of, as a range of the text.
    fn atom_around(&self, at: usize) -> Option<Range<usize>> {
        let p = self.position(at);
        let start = at - p.byte;
        let atom = self
            .atoms_in(&self.pieces[p.piece].text)
            .into_iter()
            .find(|atom| atom.range.start < p.byte && p.byte < atom.range.end)?;
        Some(start + atom.range.start..start + atom.range.end)
    }

    /// Whether `range` is exactly one unit.
    pub fn is_atom(&self, range: &Range<usize>) -> bool {
        let p = self.position(range.start);
        let atoms = self.atoms_in(&self.pieces[p.piece].text);
        let own = p.byte..p.byte + range.len();
        atoms.iter().any(|atom| atom.range == own)
    }

    /// Whether `at` lies inside of a unit.
    pub fn is_inside_atom(&self, at: usize) -> bool {
        self.atom_around(at).is_some()
    }

    /// The unit that begins or ends at `at` or contains it.
    pub fn atom_at(&self, at: usize) -> Option<Range<usize>> {
        let p = self.position(at);
        let start = at - p.byte;
        let atom = self
            .atoms_in(&self.pieces[p.piece].text)
            .into_iter()
            .find(|atom| atom.range.start <= p.byte && p.byte <= atom.range.end)?;
        Some(start + atom.range.start..start + atom.range.end)
    }

    /// Caret on the surface as the editor saw it last, in device pixels.
    pub fn caret_on_screen(&self) -> synordel_gfx::Rect {
        self.caret_at.get()
    }

    pub(crate) fn set_caret_on_screen(&self, at: synordel_gfx::Rect) {
        self.caret_at.set(at);
    }

    /// Replaces each unit whose source `rename` changes, without a step of
    /// undo: the steps before and after stay as valid as they were. Returns
    /// whether anything changed.
    pub fn rewrite_atoms(&mut self, rename: impl Fn(&str) -> Option<String>) -> bool {
        let mut found: Vec<(Range<usize>, String)> = Vec::new();
        let mut base = 0;
        for piece in &self.pieces {
            for atom in self.atoms_in(&piece.text) {
                let old = &piece.text[atom.range.clone()];
                if let Some(new) = rename(old).filter(|new| new != old) {
                    found.push((base + atom.range.start..base + atom.range.end, new));
                }
            }
            base += piece.len();
        }
        let changed = !found.is_empty();
        // From the end, so that the places before stay.
        for (range, new) in found.into_iter().rev() {
            let old = self.slice(range.clone());
            let delta = new.len() as isize - old.len() as isize;
            let shift = |at: usize| {
                if at >= range.end {
                    at.saturating_add_signed(delta)
                } else {
                    at.min(range.start + new.len())
                }
            };
            self.selection = Selection {
                anchor: shift(self.selection.anchor),
                caret: shift(self.selection.caret),
            };
            relocate(
                &mut self.undo,
                &mut self.undo_bytes,
                range.clone(),
                &old,
                &new,
                false,
            );
            relocate(
                &mut self.redo,
                &mut self.undo_bytes,
                range.clone(),
                &old,
                &new,
                true,
            );
            self.splice(range, &new);
        }
        changed
    }

    /// Document of one line: line breaks become spaces.
    pub(crate) fn single_line(text: &str) -> Self {
        let mut document = Self::new("");
        document.single_line = true;
        document.replace_all(text);
        document
    }

    // Reading --------------------------------------------------------------

    pub(crate) fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    /// Length in bytes.
    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Changes with every edit.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn text(&self) -> String {
        self.slice(0..self.length)
    }

    /// First line, for example as name of a note.
    pub fn first_line(&self) -> &str {
        &self.pieces[0].text
    }

    /// Text of a byte range. Ends inside of a character move to its start.
    pub fn slice(&self, range: Range<usize>) -> String {
        let (from, to) = (self.position(range.start), self.position(range.end));
        let mut text = String::with_capacity(range.len());
        let last = to.piece.max(from.piece);
        for (i, piece) in (from.piece..=last).zip(&self.pieces[from.piece..=last]) {
            let start = if i == from.piece { from.byte } else { 0 };
            if i == to.piece {
                text.push_str(&piece.text[start..to.byte.max(start)]);
            } else {
                text.push_str(&piece.text[start..]);
                if piece.ends {
                    text.push('\n');
                }
            }
        }
        text
    }

    /// Position of a byte offset, always on a character border.
    pub(crate) fn position(&self, offset: usize) -> Position {
        let mut rest = offset.min(self.length);
        for (i, piece) in self.pieces.iter().enumerate() {
            if rest < piece.len() || i + 1 == self.pieces.len() {
                let mut byte = rest.min(piece.text.len());
                while !piece.text.is_char_boundary(byte) {
                    byte -= 1;
                }
                return Position { piece: i, byte };
            }
            rest -= piece.len();
        }
        Position::default()
    }

    pub(crate) fn offset(&self, position: Position) -> usize {
        let before: usize = self.pieces[..position.piece].iter().map(Piece::len).sum();
        before + position.byte
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn selected_text(&self) -> String {
        self.slice(self.selection.range())
    }

    /// Number of words and visible characters without line breaks.
    pub fn count(&self) -> (usize, usize) {
        let mut words = 0;
        let mut characters = 0;
        let mut inside = false;
        for piece in &self.pieces {
            let shown = Shown::new(&piece.text, self.atoms_in(&piece.text), |_| String::new());
            for c in shown.text(&piece.text).chars() {
                characters += 1;
                let word = c.is_alphanumeric();
                words += (word && !inside) as usize;
                inside = word || inside && !c.is_whitespace();
            }
            inside &= !piece.ends;
        }
        (words, characters)
    }

    // Selection ------------------------------------------------------------

    pub fn select(&mut self, selection: Selection) {
        let on_border = |at: usize| {
            let position = self.position(at);
            self.offset(position)
        };
        let mut selection = Selection {
            anchor: on_border(selection.anchor),
            caret: on_border(selection.caret),
        };
        // A unit is taken as a whole.
        let forward = selection.anchor <= selection.caret;
        let empty = selection.is_empty();
        let outward = |at: usize, up: bool| match self.atom_around(at) {
            Some(atom) if empty => {
                if at - atom.start <= atom.end - at {
                    atom.start
                } else {
                    atom.end
                }
            }
            Some(atom) if up => atom.end,
            Some(atom) => atom.start,
            None => at,
        };
        selection = Selection {
            anchor: outward(selection.anchor, !forward),
            caret: outward(selection.caret, forward),
        };
        if selection != self.selection {
            self.selection = selection;
            self.close_undo();
        }
    }

    pub fn select_all(&mut self) {
        self.select(Selection {
            anchor: 0,
            caret: self.length,
        });
    }

    /// Offset after one step from `at`; a unit is one step.
    pub(crate) fn step(&self, at: usize, step: super::Step) -> usize {
        use super::Step;
        let to = self.step_in_text(at, step);
        match self.atom_around(to) {
            Some(atom) if matches!(step, Step::Left | Step::WordLeft) => atom.start,
            Some(atom) => atom.end,
            None => to,
        }
    }

    fn step_in_text(&self, at: usize, step: super::Step) -> usize {
        use super::Step;
        let mut p = self.position(at);
        let piece = &self.pieces[p.piece];
        let base = at - p.byte;
        match step {
            Step::Left | Step::WordLeft if p.byte == 0 => {
                if p.piece == 0 {
                    return 0;
                }
                p.piece -= 1;
                let before = &self.pieces[p.piece];
                if before.ends {
                    return base - 1;
                }
                let (text, base) = (&before.text, base - before.text.len());
                base + match step {
                    Step::Left => words::previous_grapheme(text, text.len()),
                    _ => words::previous_word(text, text.len()),
                }
            }
            Step::Left => base + words::previous_grapheme(&piece.text, p.byte),
            Step::WordLeft => base + words::previous_word(&piece.text, p.byte),
            Step::Right | Step::WordRight if p.byte == piece.text.len() => {
                // Only the last piece and ends of paragraphs get here.
                (at + 1).min(self.length)
            }
            Step::Right => base + words::next_grapheme(&piece.text, p.byte),
            Step::WordRight => base + words::next_word(&piece.text, p.byte),
            Step::Start => 0,
            Step::End => self.length,
        }
    }

    /// Word or paragraph around an offset.
    pub(crate) fn around(&self, unit: words::Unit, at: usize) -> Range<usize> {
        if unit == words::Unit::Word
            && let Some(atom) = self.atom_around(at)
        {
            return atom;
        }
        let p = self.position(at);
        let start = at - p.byte;
        let own = unit.around(&self.pieces[p.piece].text, p.byte);
        let mut range = start + own.start..start + own.end;
        if unit == words::Unit::Paragraph {
            for piece in self.pieces[..p.piece].iter().rev().take_while(|p| !p.ends) {
                range.start -= piece.text.len();
            }
            for i in p.piece..self.pieces.len() - 1 {
                if self.pieces[i].ends {
                    break;
                }
                range.end += self.pieces[i + 1].text.len();
            }
        }
        range
    }

    // Editing --------------------------------------------------------------

    /// Replaces `range` and puts the caret behind the new text. One step of
    /// undo.
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> Edited {
        self.edit(range, text, None)
    }

    /// Replaces the selection by typed or pasted text. Typing without a
    /// pause becomes one step of undo.
    pub(crate) fn insert(&mut self, text: &str, typed_at: Option<Duration>) -> Edited {
        self.edit(self.selection.range(), text, typed_at)
    }

    /// Deletes the selection, or else the text up to `step`.
    pub(crate) fn delete(&mut self, step: super::Step, now: Duration) -> Edited {
        let range = if self.selection.is_empty() {
            let at = self.selection.caret;
            let to = self.step(at, step);
            at.min(to)..at.max(to)
        } else {
            self.selection.range()
        };
        self.edit(range, "", Some(now))
    }

    /// Exchanges the whole text. Cannot be undone.
    pub fn replace_all(&mut self, text: &str) {
        let text = self.prepare(text);
        self.length = text.len();
        self.pieces = pieces(&text, self.atoms.as_ref());
        (self.undo, self.redo, self.undo_bytes) = (Vec::new(), Vec::new(), 0);
        self.revision += 1;
        self.top = 0;
        self.selection = if self.single_line {
            Selection::at(self.length)
        } else {
            Selection::default()
        };
    }

    fn prepare(&self, text: &str) -> String {
        let text = unify(text);
        if self.single_line && text.contains('\n') {
            return text.trim_end_matches('\n').replace('\n', " ");
        }
        text
    }

    fn edit(&mut self, range: Range<usize>, text: &str, typed_at: Option<Duration>) -> Edited {
        let inserted = self.prepare(text);
        // Both ends on character borders, whatever was asked for.
        let (from, to) = (self.position(range.start), self.position(range.end));
        let range = self.offset(from)..self.offset(to).max(self.offset(from));
        let removed = self.slice(range.clone());
        let edited = Edited {
            at: range.start,
            removed: removed.len(),
            inserted: inserted.len(),
        };
        if removed.is_empty() && inserted.is_empty() {
            return edited;
        }
        self.splice(range.clone(), &inserted);
        let change = Change {
            at: range.start,
            removed,
            inserted,
        };
        self.record(change, typed_at);
        self.selection = Selection::at(edited.at + edited.inserted);
        edited
    }

    /// Changes the pieces without undo and selection.
    fn splice(&mut self, range: Range<usize>, text: &str) {
        let (from, to) = (self.position(range.start), self.position(range.end));
        self.revision += 1;
        self.length = self.length - range.len() + text.len();
        let piece = &mut self.pieces[from.piece];
        let fits = piece.text.len() + text.len() <= LONGEST;
        if from.piece == to.piece && fits && !text.contains('\n') {
            piece.text.replace_range(from.byte..to.byte, text);
            piece.height.set((0, 0));
            return;
        }
        let end = &self.pieces[to.piece];
        let mut whole = String::with_capacity(from.byte + text.len() + end.text.len());
        whole.push_str(&self.pieces[from.piece].text[..from.byte]);
        whole.push_str(text);
        whole.push_str(&end.text[to.byte..]);
        let mut new = pieces(&whole, self.atoms.as_ref());
        if let Some(last) = new.last_mut() {
            last.ends = end.ends;
        }
        let (old_count, new_count) = (to.piece - from.piece + 1, new.len());
        self.pieces.splice(from.piece..=to.piece, new);
        // Keep showing the same text when something above it changed.
        if self.top > to.piece {
            self.top = self.top + new_count - old_count;
        } else if self.top > from.piece {
            self.top = from.piece;
        }
    }

    // Undo -----------------------------------------------------------------

    fn record(&mut self, change: Change, typed_at: Option<Duration>) {
        for step in self.redo.drain(..) {
            self.undo_bytes -= step.bytes();
        }
        self.undo_bytes += change.removed.len() + change.inserted.len();
        if let (Some(now), Some(step)) = (typed_at, self.undo.last_mut())
            && step.open
            && now.saturating_sub(step.last) < PAUSE
            && let Some(last) = step.changes.last_mut()
            && last.join(&change)
        {
            step.last = now;
            return;
        }
        self.undo.push(Undo {
            changes: vec![change],
            before: self.selection,
            open: typed_at.is_some(),
            last: typed_at.unwrap_or_default(),
        });
        while self.undo.len() > UNDO_STEPS || self.undo_bytes > UNDO_BYTES && self.undo.len() > 1 {
            let oldest = self.undo.remove(0);
            self.undo_bytes -= oldest.bytes();
        }
    }

    /// Further typing starts a new step.
    fn close_undo(&mut self) {
        if let Some(step) = self.undo.last_mut() {
            step.open = false;
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Takes the last step back. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(mut step) = self.undo.pop() else {
            return false;
        };
        for change in step.changes.iter().rev() {
            self.splice(
                change.at..change.at + change.inserted.len(),
                &change.removed,
            );
        }
        self.selection = step.before;
        step.open = false;
        self.redo.push(step);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        for change in &step.changes {
            self.splice(
                change.at..change.at + change.removed.len(),
                &change.inserted,
            );
            self.selection = Selection::at(change.at + change.inserted.len());
        }
        self.undo.push(step);
        true
    }

    // Search ---------------------------------------------------------------

    /// All places with `query`, in order, without overlaps. Upper and lower
    /// case are the same. `query` is part of one line.
    pub fn find_all(&self, query: &str) -> Vec<Range<usize>> {
        let query: Vec<char> = fold(query).map(|(_, c)| c).collect();
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        let mut base = 0;
        let mut i = 0;
        while i < self.pieces.len() {
            // Parts of a split paragraph are searched together.
            let mut end = i;
            while !self.pieces[end].ends && end + 1 < self.pieces.len() {
                end += 1;
            }
            let joined;
            let text = if end == i {
                &self.pieces[i].text
            } else {
                joined = self.pieces[i..=end]
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<String>();
                &joined
            };
            let shown = Shown::new(text, self.atoms_in(text), |_| String::new());
            find_in(shown.text(text), &query, |range| {
                let range = shown.whole(range);
                let range = base + range.start..base + range.end;
                if found.last() != Some(&range) {
                    found.push(range);
                }
            });
            base += text.len() + 1;
            i = end + 1;
        }
        found
    }

    /// Selects a match and goes on at the other end of the text. Returns its
    /// number and the total.
    pub fn find(&mut self, query: &str, direction: Find) -> Option<(usize, usize)> {
        let matches = self.find_all(query);
        let count = matches.len();
        let start = self.selection.range().start;
        let index = match direction {
            Find::Here => matches.partition_point(|m| m.start < start) % count.max(1),
            Find::Next => matches.partition_point(|m| m.start <= start) % count.max(1),
            Find::Previous => {
                let before = matches.partition_point(|m| m.start < start);
                (before + count).checked_sub(1)? % count.max(1)
            }
        };
        let range = matches.get(index)?;
        self.select(Selection {
            anchor: range.start,
            caret: range.end,
        });
        Some((index, count))
    }
}

/// Which match [`Document::find`] selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Find {
    /// The first one at or behind the selection: while the query is typed.
    Here,
    Next,
    Previous,
}

/// Characters in lower case with the offset of their origin.
fn fold(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    text.char_indices()
        .flat_map(|(at, c)| c.to_lowercase().map(move |c| (at, c)))
}

/// Reports matches of `query`, which is folded, in one line.
pub(crate) fn find_in(text: &str, query: &[char], mut report: impl FnMut(Range<usize>)) {
    let Some(&first) = query.first() else { return };
    let mut from = 0;
    // Skip quickly to where the first letter stands in either case.
    let is_first = |c: char| c.to_lowercase().next() == Some(first);
    while let Some(at) = text[from..].find(is_first) {
        let start = from + at;
        let mut rest = fold(&text[start..]);
        if query
            .iter()
            .all(|q| rest.next().is_some_and(|(_, c)| c == *q))
        {
            let end = rest.next().map_or(text.len(), |(at, _)| start + at);
            // A letter that folds to two characters matches only as a whole.
            if end > start {
                report(start..end);
                from = end;
                continue;
            }
        }
        from = start + text[start..].chars().next().map_or(1, char::len_utf8);
    }
}

pub(crate) fn folded(query: &str) -> Vec<char> {
    fold(query).map(|(_, c)| c).collect()
}

/// Moves the steps of one stack over a replacement of `old` at `range` by
/// `new` that is not a step itself. The newest step is the last one. `redo`:
/// these steps lie ahead of the text, not behind it.
fn relocate(
    steps: &mut [Undo],
    bytes: &mut usize,
    range: Range<usize>,
    old: &str,
    new: &str,
    redo: bool,
) {
    let delta = new.len() as isize - old.len() as isize;
    // Where the old text is in the state the next step connects to.
    let mut at = range.start;
    for step in steps.iter_mut().rev() {
        // Undone, the newest change of a step comes first.
        let order: Vec<usize> = match redo {
            true => (0..step.changes.len()).collect(),
            false => (0..step.changes.len()).rev().collect(),
        };
        for index in order {
            let change = &mut step.changes[index];
            // What the current state has there, and what the other one has.
            let (near, far) = match redo {
                true => (&mut change.removed, &change.inserted),
                false => (&mut change.inserted, &change.removed),
            };
            if at >= change.at + near.len() {
                at = at + far.len() - near.len();
            } else if at + old.len() <= change.at {
                change.at = change.at.saturating_add_signed(delta);
            } else {
                // The step has put it there or taken it away: the other state
                // does not have it.
                let inside = at.saturating_sub(change.at);
                if near.get(inside..inside + old.len()) == Some(old) {
                    near.replace_range(inside..inside + old.len(), new);
                    *bytes = bytes.saturating_add_signed(delta);
                }
                return;
            }
        }
    }
}

impl Change {
    /// Adds a change that continues this one: typing on, or deleting on.
    fn join(&mut self, next: &Change) -> bool {
        let end = self.at + self.inserted.len();
        if next.removed.is_empty() && next.at == end {
            // Every word is a step of its own.
            let new_word = self.inserted.ends_with(char::is_whitespace)
                && !next.inserted.starts_with(char::is_whitespace);
            if self.inserted.is_empty() || new_word || next.inserted.contains('\n') {
                return false;
            }
            self.inserted.push_str(&next.inserted);
            return true;
        }
        if !next.inserted.is_empty() || !self.inserted.is_empty() {
            return false;
        }
        if next.at + next.removed.len() == self.at {
            self.removed.insert_str(0, &next.removed);
            self.at = next.at;
            return true;
        }
        if next.at == self.at {
            self.removed.push_str(&next.removed);
            return true;
        }
        false
    }
}

impl Undo {
    fn bytes(&self) -> usize {
        let size = |c: &Change| c.removed.len() + c.inserted.len();
        self.changes.iter().map(size).sum()
    }
}

/// Document shared by the application and the editor that shows it. Cloning
/// shares; the application keeps one and hands a clone to [`crate::editor`].
#[derive(Clone, Default)]
pub struct TextBuffer(pub(crate) Rc<RefCell<Document>>);

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        Self(Rc::new(RefCell::new(Document::new(text))))
    }

    /// Access for reading. Do not keep it across messages.
    pub fn read(&self) -> Ref<'_, Document> {
        self.0.borrow()
    }

    /// Changes the document, for example to insert something or to search.
    pub fn edit<R>(&self, change: impl FnOnce(&mut Document) -> R) -> R {
        change(&mut self.0.borrow_mut())
    }

    pub fn text(&self) -> String {
        self.read().text()
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Step;
    use super::*;

    const NOW: Duration = Duration::from_secs(10);

    fn check(document: &Document, model: &str) {
        assert_eq!(document.text(), model);
        assert_eq!(document.len(), model.len());
        let last = document.pieces.len() - 1;
        assert!(!document.pieces[last].ends);
        for piece in &document.pieces {
            assert!(piece.text.len() <= LONGEST && !piece.text.contains('\n'));
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n.max(1)
        }
    }

    /// Random edits against a plain string, then everything undone and
    /// redone.
    #[test]
    fn behaves_like_a_string() {
        let long = "wort ".repeat(3000);
        let samples = [
            "a",
            "ä",
            "\n",
            "x\ny\n",
            "",
            "🇩🇪",
            "\r\n",
            "zwei Wörter",
            &long,
        ];
        for seed in 1..60 {
            let mut rng = Rng(seed);
            let mut document = Document::new("Start\n\nEnde");
            let mut model = String::from("Start\n\nEnde");
            let mut states = vec![model.clone()];
            for _ in 0..60 {
                let mut ends = [rng.below(model.len() + 1), rng.below(model.len() + 1)];
                if rng.below(3) > 0 {
                    ends[1] = ends[0] + rng.below(4);
                }
                ends.sort_unstable();
                let ends = ends.map(|mut at| {
                    at = at.min(model.len());
                    while !model.is_char_boundary(at) {
                        at -= 1;
                    }
                    at
                });
                let text = samples[rng.below(samples.len())];
                document.replace(ends[0]..ends[1], text);
                model.replace_range(ends[0]..ends[1], &text.replace("\r\n", "\n"));
                check(&document, &model);
                if states.last() != Some(&model) {
                    states.push(model.clone());
                }
            }
            for state in states.iter().rev().skip(1) {
                while document.text() != *state {
                    assert!(document.undo());
                }
            }
            while document.redo() {}
            check(&document, &model);
        }
    }

    #[test]
    fn positions_round_trip() {
        let text = "a\n".repeat(10) + &"lang ".repeat(5000) + "\n\nende";
        let document = Document::new(&text);
        assert!(document.pieces.len() > 14);
        for at in 0..=text.len() {
            assert_eq!(document.offset(document.position(at)), at);
        }
        assert_eq!(document.position(usize::MAX), document.position(text.len()));
    }

    #[test]
    fn steps_cross_paragraphs_and_splits() {
        let text = "eins zwei\n".to_string() + &"lang ".repeat(2000) + "\nende";
        let document = Document::new(&text);
        for (forward, back) in [(Step::Right, Step::Left), (Step::WordRight, Step::WordLeft)] {
            let mut at = 0;
            let mut stops = vec![0];
            while at < text.len() {
                let next = document.step(at, forward);
                assert!(next > at);
                at = next;
                stops.push(at);
            }
            while at > 0 {
                at = document.step(at, back);
                if forward == Step::Right {
                    assert_eq!(stops.binary_search(&at), Ok(stops.len() - 2));
                    stops.pop();
                }
            }
        }
        let paragraph = document.around(words::Unit::Paragraph, 5000);
        assert_eq!(paragraph, 10..10 + 10_000);
    }

    #[test]
    fn typing_is_undone_by_words() {
        let mut document = Document::new("");
        for (i, c) in "ab cd".chars().enumerate() {
            let now = NOW + Duration::from_millis(100 * i as u64);
            document.insert(c.encode_utf8(&mut [0; 4]), Some(now));
        }
        assert!(document.undo());
        assert_eq!(document.text(), "ab ");
        assert!(document.undo());
        assert_eq!(document.text(), "");
        assert!(!document.undo());
        document.redo();
        document.redo();
        assert_eq!(document.text(), "ab cd");
        assert_eq!(document.selection(), Selection::at(5));
        // Deleting backwards joins as well, a pause separates.
        document.delete(Step::Left, NOW);
        document.delete(Step::Left, NOW);
        document.delete(Step::Left, NOW + Duration::from_secs(5));
        assert_eq!(document.text(), "ab");
        document.undo();
        assert_eq!(document.text(), "ab ");
        document.undo();
        assert_eq!(document.text(), "ab cd");
    }

    #[test]
    fn search_ignores_case_and_wraps() {
        let mut document = Document::new("Straße STRASSE straße\nÄrger ärger İx");
        let texts = |d: &Document, q| -> Vec<String> {
            d.find_all(q).into_iter().map(|r| d.slice(r)).collect()
        };
        assert_eq!(texts(&document, "straße"), ["Straße", "straße"]);
        assert_eq!(texts(&document, "ÄRGER"), ["Ärger", "ärger"]);
        assert_eq!(texts(&document, "i\u{307}x"), ["İx"]);
        assert!(texts(&document, "").is_empty());
        assert_eq!(document.find("ä", Find::Here), Some((0, 2)));
        assert_eq!(document.find("ärger", Find::Here), Some((0, 2)));
        assert_eq!(document.find("ärger", Find::Next), Some((1, 2)));
        assert_eq!(document.find("ärger", Find::Next), Some((0, 2)));
        assert_eq!(document.find("ärger", Find::Previous), Some((1, 2)));
        assert_eq!(document.find("nichts", Find::Previous), None);
        // Across the split of a long paragraph.
        let long = "x".repeat(3 * LONGEST) + "nadel" + &"y".repeat(LONGEST);
        assert_eq!(Document::new(&long).find_all("Nadel").len(), 1);
        let nested = Document::new("aaaa");
        assert_eq!(nested.find_all("aa"), [0..2, 2..4]);
    }

    #[test]
    fn counts_words() {
        assert_eq!(Document::new("Zwei Wörter, it's\nneu").count(), (4, 20));
        assert_eq!(Document::new("").count(), (0, 0));
    }

    #[test]
    fn single_line_has_no_breaks() {
        let mut document = Document::single_line("a\nb\n");
        assert_eq!(document.text(), "a b");
        document.insert("\r\nc", None);
        assert_eq!(document.text(), "a b c");
    }

    /// `<name>` is a unit that is shown as `name`.
    fn angles(text: &str) -> Vec<Atom> {
        let mut atoms = Vec::new();
        for (start, _) in text.match_indices('<') {
            if let Some(length) = text[start..].find('>') {
                atoms.push(Atom {
                    range: start..start + length + 1,
                    label: text[start + 1..start + length].into(),
                });
            }
        }
        atoms
    }

    fn linked(text: &str) -> Document {
        let mut document = Document::new(text);
        document.set_atoms(Rc::new(angles));
        document
    }

    #[test]
    fn a_unit_is_one_step() {
        let mut document = linked("a <Plan> b\n<x>");
        assert_eq!(document.step(2, Step::Right), 8);
        assert_eq!(document.step(8, Step::Left), 2);
        assert_eq!(document.step(0, Step::WordRight), 2);
        assert_eq!(document.step(2, Step::WordRight), 8);
        document.select(Selection::at(4));
        assert_eq!(document.selection(), Selection::at(2));
        document.select(Selection {
            anchor: 4,
            caret: 9,
        });
        assert_eq!(document.selected_text(), "<Plan> ");
        document.select(Selection {
            anchor: 9,
            caret: 4,
        });
        assert_eq!(
            document.selection(),
            Selection {
                anchor: 9,
                caret: 2
            }
        );
        assert_eq!(document.around(words::Unit::Word, 5), 2..8);
        document.select(Selection::at(8));
        document.delete(Step::Left, NOW);
        assert_eq!(document.text(), "a  b\n<x>");
        document.undo();
        document.select(Selection::at(2));
        document.delete(Step::Right, NOW);
        assert_eq!(document.text(), "a  b\n<x>");
        // Search looks at what is shown.
        let document = linked("der <Plan> plant");
        assert_eq!(document.find_all("plan"), [4..10, 11..15]);
        assert!(document.find_all("<").is_empty());
        assert_eq!(document.count(), (3, 14));
    }

    #[test]
    fn a_long_paragraph_is_not_split_inside_of_a_unit() {
        let text = "x".repeat(SPLIT - 3) + " <ein langer Name> " + &"y ".repeat(LONGEST);
        let document = linked(&text);
        assert!(document.pieces.len() > 1);
        assert_eq!(document.text(), text);
        let split: usize = document.pieces[0].text.len();
        assert!(
            angles(&text)
                .iter()
                .all(|a| !(a.range.start < split && split < a.range.end))
        );
    }

    /// A unit that is renamed leaves every step of undo and redo as it was.
    #[test]
    fn renaming_keeps_undo_and_redo() {
        for seed in 1..200 {
            let mut rng = Rng(seed);
            let mut document = linked("eins <a> zwei <a> drei");
            let mut states = vec![document.text()];
            for _ in 0..8 {
                let at = rng.below(document.len() + 1);
                document.select(Selection::at(at));
                let from = document.selection().caret;
                document.select(Selection::at(from + rng.below(6)));
                let to = document.selection().caret;
                let text = ["", "n", "<b>", " <a> ", "\n"][rng.below(5)];
                let edited = document.replace(from.min(to)..from.max(to), text);
                // One state for each step of undo.
                if edited.removed + edited.inserted > 0 {
                    states.push(document.text());
                }
            }
            let back = rng.below(states.len());
            for _ in 0..back {
                document.undo();
            }
            let now = states.len() - 1 - back;
            assert_eq!(document.text(), states[now], "{seed}");
            let new = |text: &str| text.replace("<a>", "<Alpha>");
            document.rewrite_atoms(|atom| (atom == "<a>").then(|| "<Alpha>".into()));
            assert_eq!(document.text(), new(&states[now]), "{seed}");
            // Back and forth through all of history.
            let check = |d: &Document, state: &str| {
                let plain = |t: &str| t.replace("<Alpha>", "<a>");
                assert_eq!(plain(&d.text()), state, "{seed}");
            };
            let mut at = now;
            while document.undo() {
                at -= 1;
                check(&document, &states[at]);
            }
            while document.redo() {
                at += 1;
                check(&document, &states[at]);
            }
            assert_eq!(at, states.len() - 1, "{seed}");
        }
    }

    #[test]
    fn view_stays_when_text_above_changes() {
        let mut document = Document::new(&"zeile\n".repeat(100));
        document.top = 50;
        document.replace(0..0, "neu\nneu\n");
        assert_eq!(document.top, 52);
        document.replace(0..12, "");
        assert_eq!(document.top, 50);
        document.replace(6 * 40..6 * 60, "");
        assert_eq!(document.top, 40);
    }
}
