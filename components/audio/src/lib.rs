//! The mixer: all sound of the system goes through it. It provides
//! `synordel.media.Audio` and `AudioControl` of `contracts/audio.sidl`, fills
//! the ring of the sound driver, and keeps the volumes in the settings.
//!
//! | Module | Content |
//! |---|---|
//! | `sounds` | the system sounds, made from code |
//! | `mixer` | volume, limiter, positions of streams. Host tests |
//! | `engine` | the voices and the ring. Host tests |
//! | `service` | the contracts, the device, the settings |
#![no_std]

extern crate alloc;

mod engine;
pub mod mixer;
mod service;
pub mod sounds;

pub use service::run;
