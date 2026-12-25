//! Everything between an interface written with `synordel-ui` and the system:
//! the window, fonts, clipboard, connections to services that survive their
//! restart, and the parts all applications share.
//!
//! ```ignore
//! synordel_appkit::run(startup, |kit| {
//!     kit.options.icon = "note".into();
//!     Notes::new(kit.link::<ObjectStore>("storage"), kit.connections().clone())
//! })
//! .await
//! ```
//!
//! See `lib/appkit/README.md`.
#![cfg_attr(not(any(test, feature = "testing")), no_std)]

extern crate alloc;

mod about;
mod actions;
mod app;
mod components;
mod fonts;
mod link;
mod log;
mod objects;
mod problems;
mod surface;
#[cfg(feature = "testing")]
pub mod testing;
mod texts;
pub mod values;

pub use about::{VERSION, about};
pub use actions::{
    ActionList, ActionPrompt, PromptInput, actions_for, effect_badge, effect_name, follow_actions,
    invoke, object_menu, outcome_toast, preview, undo,
};
pub use app::{
    Failure, Kit, LayerHandle, LayerOptions, WindowHandle, WindowOptions, run, run_chooser,
    run_layer, run_popup,
};
pub use components::{Recovery, end_component, plain_grants, state_badge, state_name};
pub use fonts::{FONTS, FontFiles};
pub use link::{Connections, Link, Presence};
pub use log::{LogLevel, LogLine};
pub use objects::{
    MAIN, branch_name, glyph, kind_name, object_name, object_row, query_all, relation_name,
};
pub use problems::Explain;
pub use surface::locale;

pub use synordel_contracts as contracts;
pub use synordel_ui as ui;
