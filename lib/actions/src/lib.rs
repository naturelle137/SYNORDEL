//! Typed actions, for both sides: components that offer some and everything
//! that calls them.
//!
//! A provider describes its actions and carries them out:
//!
//! ```ignore
//! struct Export;
//!
//! impl Provider for Export {
//!     fn describe(&self, locale: Locale) -> Vec<ActionDescriptor> {
//!         let t = Texts::new(locale);
//!         vec![
//!             Describe::new("note.export", t.export_label(), Effect::Reversible)
//!                 .description(t.export_description())
//!                 .sentence(t.export_sentence())       // "{object} als Text ausgeben"
//!                 .parameter(object("object", t.note(), &["text/note"]))
//!                 .phrases(&["de: exportiere {object}", "en: export {object}"])
//!                 .build(),
//!         ]
//!     }
//!     async fn invoke(&self, call: Call) -> Result<Done, Failure> { … }
//!     async fn undo(&self, token: u64, locale: Locale) -> Result<String, Failure> { … }
//! }
//!
//! // Registers now and again whenever the action service restarts.
//! let _offer = synordel_action_kit::offer(&startup, "actions", Export);
//! ```
//!
//! With `phrases` the actions can be asked for in the user's words at once;
//! their format is in `lib/intent/README.md`.
#![no_std]

extern crate alloc;

mod alike;
mod arguments;
mod check;
mod describe;
mod failure;
mod locale;
mod provider;
mod sentence;
pub mod tasks;

synordel_i18n::catalogue!(pub Texts, "i18n");

pub use alike::{Alike, MAX_LINES, further, remark};
pub use arguments::Arguments;
pub use check::{check, kind_matches};
pub use describe::{Describe, choice, object, parameter, text};
pub use failure::Failure;
pub use locale::{DEFAULT_LOCALE, follow_locale};
pub use provider::{Call, Done, Offer, Provider, offer};
pub use sentence::{Names, fill, join, plain_value, quote};
