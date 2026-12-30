//! Lists and the selection of rows.

pub use super::rows::Row;
use super::rows::{RowKey, Rows};
use crate::element::{Element, Role};
use crate::input::Key;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// Selected rows, kept by the application. Small even if a hundred thousand
/// rows are selected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Ascending, not touching each other.
    ranges: Vec<Range<usize>>,
    anchor: Option<usize>,
    caret: Option<usize>,
}

impl Selection {
    pub const fn none() -> Self {
        Self {
            ranges: Vec::new(),
            anchor: None,
            caret: None,
        }
    }

    pub fn single(index: usize) -> Self {
        Self {
            ranges: alloc::vec![index..index + 1],
            anchor: Some(index),
            caret: Some(index),
        }
    }

    pub fn all(count: usize) -> Self {
        if count == 0 {
            return Self::none();
        }
        Self {
            ranges: alloc::vec![0..count],
            anchor: Some(0),
            caret: Some(count - 1),
        }
    }

    pub fn contains(&self, index: usize) -> bool {
        let at = self.ranges.partition_point(|r| r.end <= index);
        self.ranges.get(at).is_some_and(|r| r.start <= index)
    }

    /// Number of selected rows.
    pub fn len(&self) -> usize {
        self.ranges.iter().map(Range::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Selected rows in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.ranges.iter().cloned().flatten()
    }

    /// Row the keyboard acts on.
    pub fn caret(&self) -> Option<usize> {
        self.caret
    }

    /// Moves the keyboard position without selecting.
    pub fn set_caret(&mut self, index: usize) {
        self.caret = Some(index);
    }

    fn set(&mut self, range: Range<usize>, selected: bool) {
        let mut ranges = Vec::with_capacity(self.ranges.len() + 1);
        let mut joined = range.clone();
        for r in self.ranges.drain(..) {
            if r.end < range.start || r.start > range.end {
                ranges.push(r);
            } else if selected {
                joined = joined.start.min(r.start)..joined.end.max(r.end);
            } else {
                let parts = [
                    r.start..range.start.min(r.end),
                    range.end.max(r.start)..r.end,
                ];
                ranges.extend(parts.into_iter().filter(|p| !p.is_empty()));
            }
        }
        if selected {
            ranges.push(joined);
        }
        ranges.sort_unstable_by_key(|r| r.start);
        self.ranges = ranges;
    }

    /// Adds or removes one row (Ctrl+click).
    pub fn toggle(&mut self, index: usize) {
        self.set(index..index + 1, !self.contains(index));
        (self.anchor, self.caret) = (Some(index), Some(index));
    }

    /// Selects from the anchor to `index` and nothing else (Shift+click).
    pub fn extend_to(&mut self, index: usize) {
        let anchor = self.anchor.unwrap_or(index);
        self.ranges = alloc::vec![anchor.min(index)..anchor.max(index) + 1];
        (self.anchor, self.caret) = (Some(anchor), Some(index));
    }

    /// Drops rows behind the end of a list that became shorter.
    pub fn limit(&mut self, count: usize) {
        self.set(count..usize::MAX, false);
        let keep = |at: Option<usize>| {
            at.map(|i| i.min(count.saturating_sub(1)))
                .filter(|_| count > 0)
        };
        (self.anchor, self.caret) = (keep(self.anchor), keep(self.caret));
    }
}

pub struct List<M> {
    rows: Rows<M>,
}

/// List of `count` rows of 32 px, or `.row_height(…)`. `build` describes one
/// row and is called only for visible ones, so a list may have any length:
///
/// ```ignore
/// let notes = self.notes.clone(); // Rc<Vec<Note>>
/// list(notes.len(), move |row| row![icon("note"), text(&notes[row.index].name)].gap(8).padding_xy(12, 0))
///     .selection(&self.selection)
///     .on_select(Message::Select)
/// ```
pub fn list<M, E: Into<Element<M>>>(count: usize, build: impl Fn(Row) -> E + 'static) -> List<M> {
    List {
        rows: Rows::new(Role::List, count, move |row| build(row).into()),
    }
}

impl<M: Clone + 'static> List<M> {
    /// What the list contains, for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.rows.label = label.into();
        self
    }

    pub fn row_height(mut self, height: i32) -> Self {
        self.rows.row_height = height;
        self
    }

    /// Lines between the rows.
    pub fn lines(mut self) -> Self {
        self.rows.lines = true;
        self
    }

    pub fn selection(mut self, selection: &Selection) -> Self {
        self.rows.selection = selection.clone();
        self
    }

    /// Several rows can be selected.
    pub fn multiple(mut self) -> Self {
        self.rows.multiple = true;
        self
    }

    pub fn on_select(mut self, message: impl Fn(Selection) -> M + 'static) -> Self {
        self.rows.on_select = Some(Rc::new(message));
        self
    }

    /// Double click or Enter.
    pub fn on_activate(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.rows.on_activate = Some(Rc::new(message));
        self
    }

    /// Space, to tick the row the keyboard is at.
    pub fn on_space(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.rows.on_key = Some(Box::new(move |index, key| {
            (key == Key::Space).then(|| RowKey::Send(message(index)))
        }));
        self
    }

    /// Name of a row, to jump to it by typing.
    pub fn names(mut self, name: impl Fn(usize) -> String + 'static) -> Self {
        self.rows.names = Some(Rc::new(name));
        self
    }
}

super::leaf_from!(List<M>, rows);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_matches_a_set() {
        let mut seed = 5u64;
        let mut below = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..200 {
            let mut selection = Selection::none();
            let mut model = [false; 30];
            for _ in 0..40 {
                let index = below(30);
                match below(4) {
                    0 => {
                        let anchor = selection.anchor.unwrap_or(index);
                        selection.extend_to(index);
                        model = core::array::from_fn(|i| {
                            i >= anchor.min(index) && i <= anchor.max(index)
                        });
                    }
                    _ => {
                        selection.toggle(index);
                        model[index] = !model[index];
                    }
                }
                assert_eq!(core::array::from_fn(|i| selection.contains(i)), model);
                assert_eq!(selection.len(), model.iter().filter(|s| **s).count());
                assert!(selection.ranges.windows(2).all(|w| w[0].end < w[1].start));
            }
        }
    }

    #[test]
    fn follows_a_shorter_list() {
        let mut selection = Selection::all(100_000);
        assert_eq!(selection.len(), 100_000);
        selection.limit(3);
        assert_eq!(selection.iter().collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(selection.caret(), Some(2));
        selection.limit(0);
        assert_eq!(selection, Selection::none());
    }
}
