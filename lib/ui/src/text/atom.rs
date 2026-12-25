//! Parts of a text that are one unit: a stretch of source that is shown as a
//! label, such as a link. The caret passes them as a whole, a selection takes
//! them as a whole, and search looks at the label.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// One unit in a paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Atom {
    /// Bytes of the paragraph.
    pub range: Range<usize>,
    /// Shown in their place.
    pub label: String,
}

/// Finds the units of a paragraph, in order and without overlaps.
pub type Atoms = Rc<dyn Fn(&str) -> Vec<Atom>>;

/// A paragraph as it is shown, with the way between the places in it and in
/// the source.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shown {
    /// `None` while the source is shown as it is.
    text: Option<String>,
    /// Of each unit: where in the source and where on screen.
    units: Vec<(Range<usize>, Range<usize>)>,
}

impl Shown {
    pub fn new(
        source: &str,
        atoms: Vec<Atom>,
        mut suffix: impl FnMut(&Range<usize>) -> String,
    ) -> Self {
        if atoms.is_empty() {
            return Self::default();
        }
        let mut text = String::with_capacity(source.len());
        let mut units = Vec::with_capacity(atoms.len());
        let mut at = 0;
        for atom in atoms {
            text.push_str(&source[at..atom.range.start]);
            let start = text.len();
            text.push_str(&atom.label);
            text.push_str(&suffix(&atom.range));
            units.push((atom.range.clone(), start..text.len()));
            at = atom.range.end;
        }
        text.push_str(&source[at..]);
        Self {
            text: Some(text),
            units,
        }
    }

    pub fn text<'a>(&'a self, source: &'a str) -> &'a str {
        self.text.as_deref().unwrap_or(source)
    }

    /// Source and screen range of each unit.
    pub fn units(&self) -> &[(Range<usize>, Range<usize>)] {
        &self.units
    }

    /// Place on screen of a place in the source; one inside of a unit is at
    /// its start.
    pub fn show(&self, at: usize) -> usize {
        let mut shift = (0, 0);
        for (source, shown) in &self.units {
            if at <= source.start {
                break;
            }
            if at < source.end {
                return shown.start;
            }
            shift = (source.end, shown.end);
        }
        shift.1 + (at - shift.0)
    }

    /// Place in the source of a place on screen; one inside of a unit goes to
    /// its nearer end.
    pub fn source(&self, at: usize) -> usize {
        let mut shift = (0, 0);
        for (source, shown) in &self.units {
            if at <= shown.start {
                break;
            }
            if at < shown.end {
                return if at - shown.start <= shown.end - at {
                    source.start
                } else {
                    source.end
                };
            }
            shift = (shown.end, source.end);
        }
        shift.1 + (at - shift.0)
    }

    /// A range on screen as one in the source: what touches a unit takes all
    /// of it.
    pub fn whole(&self, range: Range<usize>) -> Range<usize> {
        let mut start = None;
        let mut end = None;
        for (source, shown) in &self.units {
            if shown.start <= range.start && range.start < shown.end {
                start = Some(source.start);
            }
            if shown.start < range.end && range.end <= shown.end {
                end = Some(source.end);
            }
        }
        start.unwrap_or_else(|| self.source(range.start))
            ..end.unwrap_or_else(|| self.source(range.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn places_go_both_ways() {
        let source = "a <xx> b <y>";
        let atom = |range, label: &str| Atom {
            range,
            label: label.into(),
        };
        let shown = Shown::new(source, vec![atom(2..6, "Name"), atom(9..12, "Z")], |_| {
            String::new()
        });
        assert_eq!(shown.text(source), "a Name b Z");
        assert_eq!(
            [0, 2, 4, 6, 9, 12].map(|at| shown.show(at)),
            [0, 2, 2, 6, 9, 10]
        );
        assert_eq!(
            [0, 2, 3, 5, 6, 9, 10].map(|at| shown.source(at)),
            [0, 2, 2, 6, 6, 9, 12]
        );
        assert_eq!(shown.whole(3..5), 2..6);
        assert_eq!(shown.whole(1..8), 1..8);
        assert_eq!(Shown::default().source(5), 5);
    }
}
