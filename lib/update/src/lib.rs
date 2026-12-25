//! Updates of the system: a signed package becomes a new generation on the
//! system disk, next to the running one. Everything here runs on the host, too;
//! `components/update` adds the disk, the exchange folder and the messages.
//!
//! | Module | Content |
//! |---|---|
//! | `package` | the update file: format, signature, checks |
//! | `version` | `major.minor.patch` |
//! | `fat` | the parts of FAT32 the system partition needs, ordered writes |
//! | `system` | install and confirm a generation |
//!
//! A loss of power at any moment leaves a system disk from which the loader
//! starts the old or the new version: see [`System::install`].
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod fat;
pub mod package;
pub mod system;
pub mod version;

pub use package::{Package, Refusal};
pub use system::{Error, Outcome, System};
pub use version::Version;

/// Sector of the system disk.
pub const SECTOR: usize = 512;

/// The system disk. Writes may reach the disk in any order until `flush`
/// returns; a single sector is written whole or not at all.
#[allow(async_fn_in_trait)]
pub trait Disk {
    fn sectors(&self) -> u64;
    /// `data.len()` is a multiple of [`SECTOR`].
    async fn read(&self, lba: u64, data: &mut [u8]) -> Result<(), Broken>;
    async fn write(&self, lba: u64, data: &[u8]) -> Result<(), Broken>;
    async fn flush(&self) -> Result<(), Broken>;
}

/// The disk did not do what it was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;
