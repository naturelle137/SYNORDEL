//! Editing of text without any picture: documents, selection, undo, search.

mod document;
mod keys;
pub mod words;

pub use document::{Document, Edited, Find, Selection, TextBuffer};
pub(crate) use document::{Position, find_in, folded};
pub(crate) use keys::{Reaction, Step, command, move_to, react};
