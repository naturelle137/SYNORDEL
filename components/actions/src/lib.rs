//! `synordel.system.Actions`: every function of the system, callable the same
//! way from the desktop, the console and by agents, always checked, recorded
//! and, where possible, undone. See `README.md`.
//!
//! | Module | Content |
//! |---|---|
//! | `catalogue` | descriptors and phrases of the system's own actions |
//! | `objects`, `system`, `import`, `export`, `tasks` | carry them out |
//! | `side`, `restore` | the side file of an export, and what an import takes from it |
//! | `registry` | actions of other components |
//! | `mandate`, `policy` | who may do what |
//! | `consent` | the user's word on irreversible actions |
//! | `audit`, `undo` | what happened and how to take it back |
//! | `service` | the contracts |
#![no_std]

extern crate alloc;

mod alike;
mod audit;
mod call;
pub mod catalogue;
mod consent;
mod export;
mod import;
mod mandate;
mod media;
mod network;
mod objects;
mod policy;
mod registry;
mod restore;
mod service;
mod side;
mod system;
mod tasks;
mod undo;

use core::time::Duration;

use synordel_rt::{Startup, exec, time};

synordel_i18n::catalogue!(pub Texts, "i18n");

/// The component manager gives two seconds for the end.
const LAST_WORDS: Duration = Duration::from_millis(1500);

/// The component. Grants: `storage`, `settings`, `components`, `exchange`,
/// `playback`, `exchange-write`.
pub async fn run(startup: Startup) {
    let hub = service::Hub::new(&startup);
    let audit = hub.clone();
    let _audit = exec::spawn(async move { audit.keep_audit().await }).cancel_on_drop();
    let settings = hub.clone();
    let _settings = exec::spawn(async move { settings.follow_settings().await }).cancel_on_drop();
    startup
        .serve_clients(|client| service::serve(hub.clone(), client))
        .await;
    let _ = time::timeout(LAST_WORDS, hub.finish()).await;
}
