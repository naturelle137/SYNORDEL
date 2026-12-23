//! Lowest layer of every component: system calls as safe functions, owned
//! handle types, one executor per thread and synchronisation between tasks.
//!
//! On Synordel the [`raw`] module issues `syscall` instructions. On a Unix
//! host the same functions work on a small in-process kernel ([`raw::host`]),
//! so everything above this layer, including services and their clients, runs
//! unchanged in ordinary host tests. Domains, I/O ports and device memory do
//! not exist there and report `Unsupported`.
#![no_std]

extern crate alloc;
#[cfg(unix)]
extern crate std;

pub mod exec;
pub mod handle;
pub mod local;
pub mod lock;
pub mod memory;
pub mod object;
pub mod raw;
pub mod sync;
pub mod system;
pub mod thread;
pub mod time;

pub use handle::{Handle, SignalFuture};
pub use memory::{Access, Mapping, Memory, Pod, Register};
pub use object::{
    Authority, Channel, Domain, Event, Interrupt, IoPorts, Lease, Message, Port, Thread, Timer,
};
pub use synordel_abi as abi;
pub use synordel_abi::{Error, RawHandle, Result, Rights, signals};
