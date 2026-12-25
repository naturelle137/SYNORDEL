//! Application for notes. It gets one object and nothing else, so its name is
//! the title and its text the content.
//!
//! | Module | Content |
//! |---|---|
//! | [`keep`] | how text gets into the store: journal, versions, conflicts |
//! | `linking` | links: the choice after `@`, and what mentions the note |
//! | [`note`] | the application: what happens when |
//! | `view` | what it looks like |
//! | [`edit`] | finding, replacing, structure |
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod edit;
pub mod keep;
mod linking;
pub mod note;
mod texts;
mod view;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use note::Note;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "note".into();
        kit.options.size = (820, 620);
        kit.options.min_size = (420, 320);
        Note::new(kit)
    })
    .await
}
