//! Tests of the running system from inside. One program for the components
//! of `system/test.toml`; the id decides what it does:
//!
//! | Id | Role |
//! |---|---|
//! | `testsuite` | runs the tests, reports on the serial port, switches off |
//! | `test-app` | does what its argument `mode` says |
//! | `test-load` | writes to the object store, checks it after a loss of power |
//! | `test-greedy` | takes all of the store it can |
//! | `test-poor`, `test-failing`, `test-circle-*` | see there |
//! | `test-edu`, `test-network` | drivers for devices of QEMU |
//! | `test-reach` | what a network grant reaches |
//! | `test-tone`, `test-tone-low`, `test-tone-high` | play tones, see `tone` |
//! | `test-player`, `test-player-flac`, `test-player-long` | music under load and restarts, see `player` |
#![no_std]

extern crate alloc;

mod app;
mod drivers;
mod goals;
mod greedy;
mod load;
mod own;
mod player;
mod probes;
mod reach;
mod storage;
pub mod store;
mod suite;
mod tone;

use alloc::format;
use alloc::string::String;
use core::fmt::Debug;

use synordel_rt::{Startup, error};

/// `Err` with the reason of a failure.
type Outcome<T = ()> = Result<T, String>;

macro_rules! check {
    ($condition:expr) => {
        check!($condition, "{}", stringify!($condition))
    };
    ($condition:expr, $($message:tt)+) => {
        if !$condition {
            return Err(alloc::format!($($message)+));
        }
    };
}
pub(crate) use check;

fn text(error: impl Debug) -> String {
    format!("{error:?}")
}

/// Exit code of the component.
pub async fn run(startup: Startup) -> i32 {
    match startup.component() {
        "testsuite" => return suite::run(startup).await,
        "test-app" => return app::run(startup).await,
        "test-load" => return load::component(startup).await,
        "test-greedy" => greedy::run(&startup).await,
        "test-poor" => probes::poor(startup).await,
        "test-failing" => return 3,
        "test-circle-1" => probes::circle(startup, 2).await,
        "test-circle-2" => probes::circle(startup, 1).await,
        "test-edu" => drivers::edu(startup).await,
        "test-network" => drivers::network(startup).await,
        "test-reach" => reach::run(startup).await,
        "test-tone" | "test-tone-low" | "test-tone-high" => {
            startup.ready();
            if let Err(reason) = tone::run(&startup).await {
                error!("tone: {reason}");
                return 1;
            }
        }
        "test-player" | "test-player-flac" | "test-player-long" => {
            startup.ready();
            if let Err(reason) = player::run(&startup).await {
                error!("player: {reason}");
                return 1;
            }
        }
        other => {
            error!("unknown role {other}");
            return 1;
        }
    }
    0
}
