//! Application for pictures. It gets one object; the bytes are interpreted by
//! the component `decoder-png`, which returns nothing but pixels.
//!
//! [`canvas`] is the area with the picture, [`viewer`] the application.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod canvas;
mod texts;
pub mod viewer;

use synordel_appkit::Failure;
use synordel_rt::Startup;

pub use viewer::Viewer;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "image".into();
        kit.options.size = (960, 680);
        kit.options.min_size = (400, 300);
        Viewer::new(kit)
    })
    .await
}
