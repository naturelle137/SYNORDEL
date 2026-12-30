//! Application for music. It gets one object, shows what `decoder-audio` says
//! about it, and hands it to `playback` to be heard.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod texts;
pub mod viewer;
pub mod wave;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use viewer::Viewer;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "sound".into();
        kit.options.size = (640, 320);
        kit.options.min_size = (360, 240);
        Viewer::new(kit)
    })
    .await
}
