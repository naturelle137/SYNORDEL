//! Firmware-independent part of the loader.
#![cfg_attr(not(test), no_std)]

pub mod config;
pub mod elf;
pub mod manifest;
pub mod memory;
pub mod paging;
pub mod splash;
pub mod time;
pub mod video;
