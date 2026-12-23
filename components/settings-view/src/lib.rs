//! Application "Configuration": every setting with immediate effect, the
//! versions of the configuration, and what this system is made of.
//!
//! | Module | Content |
//! |---|---|
//! | [`app`] | state and messages |
//! | `pages` | the pages |
//! | [`past`] | what an old version of the configuration would change |
//! | [`licences`] | software and fonts of others |
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod app;
pub mod licences;
mod pages;
pub mod past;
mod texts;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use app::Configuration;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "configuration".into();
        kit.options.size = (900, 640);
        kit.options.min_size = (560, 400);
        Configuration::new(kit)
    })
    .await
}
