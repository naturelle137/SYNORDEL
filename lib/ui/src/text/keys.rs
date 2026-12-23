//! Keys that work the same in text fields and in the editor.

use super::document::{Document, Selection};
use crate::context::EditCommand;
use crate::input::{Key, KeyEvent};
use core::time::Duration;

/// Movements that need no layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

/// What a key did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reaction {
    /// Not a key for editing.
    None,
    Moved,
    Edited,
    Copy,
    Cut,
    Paste,
}

/// Moves the caret; with Shift the selection grows.
pub(crate) fn move_to(document: &mut Document, at: usize, extend: bool) {
    let anchor = if extend {
        document.selection().anchor
    } else {
        at
    };
    document.select(Selection { anchor, caret: at });
}

/// Applies `event`. Keys that depend on the layout (up, down, Home, End, page
/// keys, Enter) are left to the widget.
pub(crate) fn react(document: &mut Document, event: &KeyEvent, now: Duration) -> Reaction {
    let m = event.modifiers;
    let key = event.key();
    let selection = document.selection();
    let step = match (key, m.control) {
        (Key::Left, false) => Some(Step::Left),
        (Key::Left, true) => Some(Step::WordLeft),
        (Key::Right, false) => Some(Step::Right),
        (Key::Right, true) => Some(Step::WordRight),
        (Key::Home, true) => Some(Step::Start),
        (Key::End, true) => Some(Step::End),
        _ => None,
    };
    if let Some(step) = step
        && !m.alt
    {
        // Without Shift a selection collapses to the side of the arrow.
        let collapses = !m.shift && !selection.is_empty();
        let range = selection.range();
        let at = match step {
            Step::Left if collapses => range.start,
            Step::Right if collapses => range.end,
            _ => document.step(selection.caret, step),
        };
        move_to(document, at, m.shift);
        return Reaction::Moved;
    }
    let edited = |edited: super::Edited| {
        if edited.removed + edited.inserted > 0 {
            Reaction::Edited
        } else {
            Reaction::Moved
        }
    };
    match key {
        Key::Insert if m.control => return Reaction::Copy,
        Key::Insert if m.shift => return Reaction::Paste,
        Key::Delete if m.shift => return Reaction::Cut,
        Key::Backspace if m.alt => return Reaction::None,
        Key::Backspace | Key::Delete => {
            let step = match (key, m.control) {
                (Key::Backspace, false) => Step::Left,
                (Key::Backspace, true) => Step::WordLeft,
                (_, false) => Step::Right,
                (_, true) => Step::WordRight,
            };
            return edited(document.delete(step, now));
        }
        _ => {}
    }
    if m.control && !m.alt && !m.super_key {
        return match (event.character(), m.shift) {
            (Some('a'), false) => {
                document.select_all();
                Reaction::Moved
            }
            (Some('c'), false) => Reaction::Copy,
            (Some('x'), false) => Reaction::Cut,
            (Some('v'), _) => Reaction::Paste,
            (Some('z'), false) if document.undo() => Reaction::Edited,
            (Some('z'), true) | (Some('y'), false) if document.redo() => Reaction::Edited,
            // Nothing to undo is no reason for others to react.
            (Some('z'), _) | (Some('y'), false) => Reaction::Moved,
            _ => Reaction::None,
        };
    }
    match event.typed() {
        Some(text) => edited(document.insert(text, Some(now))),
        None => Reaction::None,
    }
}

/// Applies a command from a menu.
pub(crate) fn command(document: &mut Document, command: EditCommand) -> Reaction {
    match command {
        EditCommand::Undo if document.undo() => Reaction::Edited,
        EditCommand::Redo if document.redo() => Reaction::Edited,
        EditCommand::Undo | EditCommand::Redo => Reaction::None,
        EditCommand::Cut => Reaction::Cut,
        EditCommand::Copy => Reaction::Copy,
        EditCommand::Paste => Reaction::Paste,
        EditCommand::SelectAll => {
            document.select_all();
            Reaction::Moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    const NOW: Duration = Duration::ZERO;

    fn press(
        document: &mut Document,
        usage: u16,
        text: &str,
        control: bool,
        shift: bool,
    ) -> Reaction {
        let event = KeyEvent {
            usage,
            down: true,
            repeat: false,
            text: text.into(),
            modifiers: Modifiers {
                control,
                shift,
                ..Modifiers::NONE
            },
        };
        react(document, &event, NOW)
    }

    const LEFT: u16 = 0x50;
    const RIGHT: u16 = 0x4F;

    #[test]
    fn keys_of_a_pc() {
        let mut d = Document::new("eins zwei");
        press(&mut d, RIGHT, "", true, false);
        assert_eq!(d.selection(), Selection::at(5));
        press(&mut d, RIGHT, "", true, true);
        assert_eq!(d.selected_text(), "zwei");
        press(&mut d, LEFT, "", false, false);
        assert_eq!(d.selection(), Selection::at(5));
        assert_eq!(press(&mut d, 0x2A, "", true, false), Reaction::Edited);
        assert_eq!(d.text(), "zwei");
        assert_eq!(press(&mut d, 4, "ä", false, false), Reaction::Edited);
        assert_eq!(d.text(), "äzwei");
        assert_eq!(press(&mut d, 0x1C, "z", true, false), Reaction::Edited);
        assert_eq!(d.text(), "zwei");
        assert_eq!(press(&mut d, 0x1D, "y", true, false), Reaction::Edited);
        assert_eq!(d.text(), "äzwei");
        press(&mut d, 4, "a", true, false);
        assert_eq!(d.selected_text(), "äzwei");
        assert_eq!(press(&mut d, 0x4C, "", false, false), Reaction::Edited);
        assert!(d.is_empty());
        assert_eq!(press(&mut d, 0x2A, "", false, false), Reaction::Moved);
        assert_eq!(press(&mut d, 0x3B, "", false, false), Reaction::None);
    }
}
