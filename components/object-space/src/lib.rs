//! Object space: browse, find and organise all objects.
//!
//! | Module | Content |
//! |---|---|
//! | [`library`] | what the store has, kept up to date |
//! | [`place`] | what a view shows: a collection, a kind, Recovery, and its order |
//! | [`exchange`] | the folder of the host, outside of the store |
//! | [`act`] | actions, changes of places, undo |
//! | [`space`] | the application: state and messages |
//! | `view` | sidebar, field, list, days, graph, results, details |
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod act;
pub mod exchange;
pub mod library;
pub mod place;
pub mod space;
mod tasks;
mod texts;
mod view;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use space::ObjectSpace;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "object-space".into();
        kit.options.size = (1120, 720);
        kit.options.min_size = (640, 420);
        ObjectSpace::new(kit)
    })
    .await
}
