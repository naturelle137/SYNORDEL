//! PCI Express bus service (`contracts/pci.sidl`). It owns configuration
//! space, finds the functions of the machine and lends each one to a single
//! driver, which sees only its own registers, interrupts and memory.
//!
//! | Module | Content |
//! |---|---|
//! | `machine` | access to the hardware; tests bring their own |
//! | `scan` | functions behind all bridges |
//! | `function` | capabilities, BARs, interrupts, reset of one function |
//! | `service` | the two contracts, owners and their end |
//!
//! There is no IOMMU support yet: a driver that may use DMA can reach all
//! memory. What this service enforces is that a function has one owner and
//! that its device is quiet before its memory goes back to the system.
#![no_std]

extern crate alloc;

mod function;
mod machine;
mod registers;
mod scan;
mod service;

pub use machine::{Ecam, Machine};
pub use service::run;
