//! One function per system call, see `abi::syscall` for their meaning.
//!
//! Handles are plain numbers here; ownership is added by [`crate::handle`].
//! A wrong handle leads to an error, never to undefined behaviour, so most
//! functions are safe. The unsafe ones change mappings or start code in the
//! calling domain.

#[cfg(unix)]
pub mod host;
#[cfg(not(unix))]
mod native;

#[cfg(unix)]
pub use host::calls::*;
#[cfg(not(unix))]
pub use native::*;
