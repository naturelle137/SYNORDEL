//! The command line of Synordel. Commands work on typed values: objects,
//! numbers, times and tables of them. Everything the desktop and agents can do
//! is an action here, too, under the same limits.
//!
//! [`language`] reads a line, [`commands`] describes what the console does
//! itself, [`run`] carries a line out with the services of [`world`],
//! [`complete`] says what can come next, and [`view`] shows it.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod commands;
pub mod complete;
pub mod data;
pub mod language;
pub mod run;
mod texts;
pub mod view;
pub mod world;

use alloc::rc::Rc;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use view::Console;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "console".into();
        kit.options.size = (960, 640);
        kit.options.min_size = (560, 360);
        let connections = kit.connections().clone();
        Console::new(Rc::new(world::Services::new(kit)), connections)
    })
    .await
}
