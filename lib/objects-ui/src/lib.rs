//! What applications that show objects have in common.
//!
//! | Module | Content |
//! |---|---|
//! | [`content`] | reading contents, pictures through the decoder |
//! | [`versions`] | numbers, branches and the timeline of an object |
//! | [`markup`] | structure in plain text, styled in place |
//! | [`difference`] | what changed between two texts, merging, one-line summaries |
//! | [`draft`] | what of a text is not a version yet |
//! | [`search`] | places of a match and an excerpt around them |
//! | [`places`] | where objects lie in the field of a collection |
//! | [`drag`] | dragging objects onto collections |
#![cfg_attr(not(any(test, feature = "testing")), no_std)]

extern crate alloc;

pub mod content;
pub mod difference;
pub mod draft;
pub mod drag;
pub mod links;
pub mod markup;
pub mod places;
pub mod search;
#[cfg(feature = "testing")]
pub mod testing;
mod texts;
pub mod versions;
