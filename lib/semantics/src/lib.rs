//! Search by meaning.
//!
//! A [`Model`] is a table of one vector per token of a unigram vocabulary,
//! made from a pinned original by `cargo xtask model`. A text is cut into
//! pieces (lines and sentences), each piece gets the normalised mean of its
//! token vectors, and an [`Index`] ranks objects by their closest piece, which
//! is also the sentence shown with the hit.
//!
//! The model file is data: a damaged one is refused or gives meaningless
//! vectors, it never panics.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod index;
mod model;
mod pieces;
mod tokenizer;

pub use index::{Hit, Index, MAX_PIECES, Vector, similarity};
pub use model::{Error, Model, Token, build};
pub use pieces::{MAX_PIECE, MAX_TEXT, pieces};
