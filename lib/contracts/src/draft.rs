//! What of a note is not a version yet: the property [`DRAFT`], written by the
//! editor after a moment and read by whoever shows the text before there is a
//! version. It lives here because the editor, the desktop and the action
//! service all read it.

use alloc::string::String;
use alloc::vec;
use core::ops::Range;

use crate::common::{ContentHash, Property, Value};
use crate::storage::{ObjectInfo, VersionId};

/// One replacement that turns a text into another: the part between what both
/// have in common at the beginning and at the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Bytes of the old text.
    pub range: Range<usize>,
    pub text: String,
}

/// `None` if both are the same.
pub fn change(old: &str, new: &str) -> Option<Change> {
    if old == new {
        return None;
    }
    let same = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b);
    let mut start = same.count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let (rest_old, rest_new) = (&old[start..], &new[start..]);
    let same = rest_old
        .bytes()
        .rev()
        .zip(rest_new.bytes().rev())
        .take_while(|(a, b)| a == b);
    let mut end = same.count();
    while !rest_old.is_char_boundary(rest_old.len() - end)
        || !rest_new.is_char_boundary(rest_new.len() - end)
    {
        end -= 1;
    }
    Some(Change {
        range: start..old.len() - end,
        text: rest_new[..rest_new.len() - end].into(),
    })
}

/// Applies a change. `None` if it does not fit the text.
pub fn apply(old: &str, change: &Change) -> Option<String> {
    let before = old.get(..change.range.start)?;
    let after = old.get(change.range.end..)?;
    if change.range.start > change.range.end {
        return None;
    }
    Some([before, &change.text, after].concat())
}

/// Property that holds what is not a version yet.
pub const DRAFT: &str = "draft";

/// The difference between a version and the text of the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub base: VersionId,
    pub change: Change,
}

impl Draft {
    pub fn property(&self) -> Property {
        let Change { range, text } = &self.change;
        Property {
            name: DRAFT.into(),
            value: Value::List(vec![
                Value::Bytes(self.base.hash.bytes.to_vec()),
                Value::Int(range.start as i64),
                Value::Int(range.end as i64),
                Value::Text(text.clone()),
            ]),
        }
    }

    pub fn of(info: &ObjectInfo) -> Option<Draft> {
        let property = info.properties.iter().find(|p| p.name == DRAFT)?;
        let Value::List(parts) = &property.value else {
            return None;
        };
        let [
            Value::Bytes(base),
            Value::Int(start),
            Value::Int(end),
            Value::Text(text),
        ] = parts.as_slice()
        else {
            return None;
        };
        Some(Draft {
            base: VersionId {
                hash: ContentHash {
                    bytes: base.as_slice().try_into().ok()?,
                },
            },
            change: Change {
                range: usize::try_from(*start).ok()?..usize::try_from(*end).ok()?,
                text: text.clone(),
            },
        })
    }

    /// The beginning of the draft's text, from the beginning of its base
    /// version; `whole` if that is all of the version. Returns whether the
    /// result is all of the text. `None` if the change does not fit.
    pub fn on_beginning(&self, base: &str, whole: bool) -> Option<(String, bool)> {
        let Change { range, text } = &self.change;
        if range.start > range.end {
            return None;
        }
        // Behind what was read: nothing of it changes.
        if range.start > base.len() {
            return (!whole).then(|| (base.into(), false));
        }
        let before = base.get(..range.start)?;
        let (after, whole) = match base.get(range.end..) {
            Some(after) => (after, whole),
            // What follows was not read.
            None if !whole && range.end > base.len() => ("", false),
            None => return None,
        };
        Some(([before, text, after].concat(), whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn the_changed_part() {
        let check = |old: &str, new: &str| {
            let Some(change) = change(old, new) else {
                return assert_eq!(old, new);
            };
            assert_eq!(apply(old, &change).unwrap(), new);
        };
        let samples = [
            "", "a", "aa", "aaa", "ä", "ö", "äö", "xäöy", "a\nb", "€", "\u{20ad}", "a€",
        ];
        for old in samples {
            for new in samples {
                check(old, new);
            }
        }
        assert_eq!(
            change("eins drei", "eins zwei drei").unwrap(),
            Change {
                range: 5..5,
                text: "zwei ".into()
            }
        );
        let far = Change {
            range: 3..9,
            text: "x".into(),
        };
        assert_eq!(apply("kurz", &far), None);
        assert_eq!(
            apply(
                "ä",
                &Change {
                    range: 1..1,
                    text: "x".into()
                }
            ),
            None
        );
    }

    fn draft(range: core::ops::Range<usize>, text: &str) -> Draft {
        Draft {
            base: VersionId {
                hash: ContentHash { bytes: [7; 32] },
            },
            change: Change {
                range,
                text: text.into(),
            },
        }
    }

    #[test]
    fn a_draft_survives_as_a_property() {
        let written = draft(3..9, "Größe");
        let info = |value| ObjectInfo {
            properties: vec![Property {
                name: DRAFT.into(),
                value,
            }],
            ..ObjectInfo::default()
        };
        assert_eq!(Draft::of(&info(written.property().value)), Some(written));
        let numbers = |start, end, base: Vec<u8>| {
            Value::List(vec![
                Value::Bytes(base),
                Value::Int(start),
                Value::Int(end),
                Value::Text("x".into()),
            ])
        };
        for value in [
            Value::Int(4),
            Value::List(vec![]),
            numbers(0, 0, vec![1; 5]),
            numbers(-1, 0, vec![1; 32]),
        ] {
            assert_eq!(Draft::of(&info(value)), None);
        }
    }

    #[test]
    fn the_beginning_of_a_draft() {
        let on = |draft: Draft, base: &str, whole| draft.on_beginning(base, whole);
        let full = |text: &str| Some((String::from(text), true));
        let part = |text: &str| Some((String::from(text), false));
        assert_eq!(on(draft(5..5, "!"), "Hallo", true), full("Hallo!"));
        assert_eq!(on(draft(0..1, "h"), "Hallo", false), part("hallo"));
        // Behind what was read, or reaching out of it.
        assert_eq!(on(draft(9..9, "x"), "Hallo", false), part("Hallo"));
        assert_eq!(on(draft(2..90, "x"), "Hallo", false), part("Hax"));
        // Does not fit: not the draft of this text.
        assert_eq!(on(draft(9..9, "x"), "Hallo", true), None);
        assert_eq!(on(draft(2..90, "x"), "Hallo", true), None);
        assert_eq!(on(draft(2..2, "x"), "aß", true), None);
        #[allow(clippy::reversed_empty_ranges)]
        let reversed = draft(3..2, "x");
        assert_eq!(on(reversed, "Hallo", true), None);
    }
}
