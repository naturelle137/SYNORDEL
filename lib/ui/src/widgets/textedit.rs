//! What text field and editor have in common.

use crate::context::EditCommand;
use crate::text::{Document, Reaction, words::Unit};
use crate::{EventCx, PaintCx};
use core::ops::Range;
use core::time::Duration;

/// Half of a blink of the caret.
const BLINK: Duration = Duration::from_millis(530);
/// An untouched caret stops blinking, so that the system can sleep.
const BLINKS: u32 = 20;

/// Caret and dragging with the pointer.
#[derive(Default)]
pub struct Cursoring {
    /// Moment of the last key or click; the caret is solid right after it.
    touched: Duration,
    /// Unit of the click and the range it selected.
    pub dragging: Option<(Unit, Range<usize>)>,
}

impl Cursoring {
    pub fn touch(&mut self, now: Duration) {
        self.touched = now;
    }

    /// Whether the caret is in its visible phase; paints again at the next.
    pub fn is_caret_visible(&self, cx: &mut PaintCx<'_>) -> bool {
        let phase = (cx.now().saturating_sub(self.touched).as_millis() / BLINK.as_millis()) as u32;
        if phase >= BLINKS {
            return true;
        }
        cx.wake_at(self.touched + BLINK * (phase + 1));
        phase.is_multiple_of(2)
    }

    /// Click at an offset: caret, word, paragraph, or with Shift a range.
    pub fn press(&mut self, document: &mut Document, at: usize, clicks: u32, extend: bool) {
        let unit = Unit::for_clicks(clicks);
        let range = document.around(unit, at);
        if extend {
            let anchor = document.selection().anchor;
            document.select(crate::text::Selection { anchor, caret: at });
            self.dragging = Some((Unit::Character, anchor..anchor));
        } else {
            document.select(crate::text::Selection {
                anchor: range.start,
                caret: range.end,
            });
            self.dragging = Some((unit, range));
        }
    }

    /// The pointer moved with the button held.
    pub fn drag(&mut self, document: &mut Document, at: usize) {
        if let Some((unit, first)) = &self.dragging {
            let now = document.around(*unit, at);
            let (anchor, caret) = if now.start < first.start {
                (first.end, now.start)
            } else {
                (first.start, now.end.max(first.end))
            };
            document.select(crate::text::Selection { anchor, caret });
        }
    }
}

/// Carries out the part of a reaction that concerns the clipboard. Returns
/// whether the text changed.
pub fn finish<M: 'static>(
    document: &mut Document,
    reaction: Reaction,
    cx: &mut EventCx<'_, M>,
) -> bool {
    match reaction {
        Reaction::Edited => true,
        Reaction::Copy | Reaction::Cut => {
            let text = document.selected_text();
            if text.is_empty() {
                return false;
            }
            cx.copy(text);
            if reaction == Reaction::Cut {
                document.insert("", None);
            }
            reaction == Reaction::Cut
        }
        Reaction::Paste => {
            cx.paste();
            false
        }
        Reaction::None | Reaction::Moved => false,
    }
}

/// Whether a command of the context menu has an effect.
pub fn can(document: &Document, command: EditCommand) -> bool {
    match command {
        EditCommand::Undo => document.can_undo(),
        EditCommand::Redo => document.can_redo(),
        EditCommand::Cut | EditCommand::Copy => !document.selection().is_empty(),
        EditCommand::Paste => true,
        EditCommand::SelectAll => !document.is_empty(),
    }
}
