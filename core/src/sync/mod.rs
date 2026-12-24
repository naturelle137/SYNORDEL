//! Locks. The order in which they may be nested is documented in
//! `core/README.md`.

mod mutex;
mod once;
mod spin;

pub use mutex::Mutex;
pub use once::Once;
pub use spin::{SpinGuard, SpinLock};
