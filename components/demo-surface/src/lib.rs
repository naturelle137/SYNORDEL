//! Clients of the compositor for `tests/system/surfaces.steps`. They use the
//! contracts directly, without the toolkit, and write to the log what reaches
//! them. The id in `system/test-surfaces.toml` decides the role:
//!
//! | Id | Role |
//! |---|---|
//! | `demo-shell` | background, bars, overlay, report |
//! | `demo-windows` | a window for text and one for the pointer |
//! | `demo-bad` | a window that breaks every rule |
//! | `demo-speed` | measures the time from a key to the picture |
#![no_std]

extern crate alloc;

mod bad;
mod board;
mod shell;
mod speed;
mod windows;

use alloc::format;
use alloc::string::String;
use core::fmt::Debug;

use synordel_rt::{Access, Memory, Startup, error};

type Outcome<T = ()> = Result<T, String>;

fn text(error: impl Debug) -> String {
    format!("{error:?}")
}

/// The font of everything here.
fn font(startup: &Startup) -> Outcome<&'static [u8]> {
    const NAME: &str = "font/inter-regular";
    let memory = startup.take::<Memory>(NAME).map_err(text)?;
    let size = startup
        .number(&format!("{NAME}.size"))
        .ok_or("the size of the font is missing")?;
    let mapping = memory.map_range(0, size, Access::Read).map_err(text)?;
    Ok(mapping.leak())
}

pub async fn run(startup: Startup) {
    startup.ready();
    let result = match startup.component() {
        "demo-shell" => shell::run(&startup).await,
        "demo-windows" => windows::run(&startup).await,
        "demo-bad" => bad::run(&startup).await,
        "demo-speed" => speed::run(&startup).await,
        other => Err(format!("unknown role {other}")),
    };
    if let Err(reason) = result {
        error!("demo: {reason}");
    }
}
