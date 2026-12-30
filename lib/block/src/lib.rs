//! What the disk drivers share: they differ in how they reach their device,
//! not in what they offer (`contracts/block.sidl`).
//!
//! | Module | Content |
//! |---|---|
//! | `buffers` | transfer memory shared with clients |
//! | `service` | the contract |
#![no_std]
// A driver's futures stay on its own thread.
#![allow(async_fn_in_trait)]

extern crate alloc;

mod buffers;
mod service;

use synordel_contracts::block::block::{BlockError, Info};

pub use buffers::{MAX_BUFFER, Pool};
pub use service::{Clients, serve};

/// A disk as its driver sees it.
pub trait Controller: 'static {
    fn info(&self) -> Info;
    fn pool(&self) -> &Pool;
    /// `data` is address and length for the device, inside of a buffer of
    /// [`Controller::pool`] and inside of the disk.
    async fn transfer(
        &self,
        write: bool,
        lba: u64,
        blocks: u32,
        data: (u64, u32),
    ) -> Result<(), BlockError>;
    async fn flush(&self) -> Result<(), BlockError>;
}
