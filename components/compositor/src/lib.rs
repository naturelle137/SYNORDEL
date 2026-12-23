//! The compositor: windows, input and the cursor. Components draw into their
//! own memory and see nothing but their surface; this component puts the
//! pictures together, decides who gets a key or a click, and is the only
//! client of the display.
//!
//! | Module | Content |
//! |---|---|
//! | `desktop` | the desktop as a state machine without channels and clocks |
//! | `service` | the contracts in front of it, the display behind it |
//!
//! Behaviour: `README.md`, looks: `docs/design.md`.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod desktop;
mod service;

use synordel_rt::{Access, Memory, Startup, error};
use synordel_ui::Fonts;

/// Title bars need two fonts: grants with the names of the bundle entries.
const REGULAR: &str = "font/inter-regular";
const MEDIUM: &str = "font/inter-medium";

/// Provides `Compositor`, `ShellControl` and `synordel.input.Sink`.
pub async fn run(startup: Startup) {
    let Some(fonts) = fonts(&startup) else {
        error!("the fonts of the title bars are missing");
        return;
    };
    if let Err(error) = service::run(startup, fonts).await {
        error!("no display: {error}");
    }
}

fn fonts(startup: &Startup) -> Option<Fonts> {
    let file = |name: &str| {
        let memory = startup.take::<Memory>(name).ok()?;
        let size = memory.size().ok()?;
        // Memory ends with a page, the file somewhere before.
        let given = startup.number(&alloc::format!("{name}.size"));
        let length = given.unwrap_or(size).min(size);
        let mapping = memory.map_range(0, length, Access::Read).ok()?;
        Some(mapping.leak() as &'static [u8])
    };
    let (regular, medium) = (file(REGULAR)?, file(MEDIUM)?);
    // Nothing here is written in the others.
    Fonts::load(|name| {
        Some(if name == "inter-medium" {
            medium
        } else {
            regular
        })
    })
}
