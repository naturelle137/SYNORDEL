//! Component runtime of Synordel.
//!
//! ```ignore
//! #![cfg_attr(not(unix), no_std, no_main)]
//! use synordel_rt::{Startup, info};
//! use synordel_contracts::storage::ObjectStore;
//!
//! #[synordel_rt::main]
//! async fn main(startup: Startup) {
//!     let store = startup.service::<ObjectStore>("storage");
//!     startup.ready();
//!     info!("{:?}", store.call(|store| async move { store.stats().await }).await);
//! }
//! ```
//!
//! A component owns nothing but the grants in its [`Startup`]. It runs on one
//! thread with an executor ([`exec`]); compute work moves to [`thread`]s.
//! On the host everything except the entry point and the loader works on the
//! emulated kernel, see [`testing`].
#![no_std]

extern crate alloc;
#[cfg(unix)]
extern crate std;

pub mod bundle;
pub mod entry;
pub mod heap;
pub mod init;
pub mod loader;
pub mod log;
pub mod random;
mod service;
mod startup;
#[cfg(unix)]
pub mod testing;

pub use service::Service;
pub use startup::{ConnectError, Environment, GrantError, Incoming, Startup};
pub use synordel_contracts as contracts;
pub use synordel_idl as idl;
pub use synordel_idl_macros::main;
pub use synordel_sys::{
    Access, Authority, Channel, Domain, Error, Event, Handle, Interrupt, IoPorts, Lease, Mapping,
    Memory, Message, Pod, Port, RawHandle, Register, Result, Rights, Thread, Timer, abi, exec,
    lock, raw, signals, sync, system, thread, time,
};

pub use exec::{join, join_all, select, spawn};

#[cfg(not(unix))]
#[global_allocator]
static HEAP: heap::Heap<heap::KernelPages> = heap::Heap::new(heap::KernelPages);
