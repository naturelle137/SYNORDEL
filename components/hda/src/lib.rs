//! Intel High Definition Audio driver, one instance for each controller. It
//! provides `synordel.device.AudioOutput` of `contracts/audio.sidl`: one ring
//! of samples that the device plays over and over. What is in the ring is the
//! mixer's business.
//!
//! | Module | Content |
//! |---|---|
//! | `registers` | registers as the specification has them |
//! | `codec` | finds the ways from converters to outputs. No hardware, host tests |
//! | `position` | how far the device has played. Host tests |
//! | `controller` | reset, command rings, the output stream |
//! | `service` | the contract |
//!
//! Volume is not set in the device: amplifiers stay at 0 dB, the mixer scales.
#![no_std]

extern crate alloc;

pub mod codec;
mod controller;
pub mod position;
mod registers;
mod service;

use synordel_contracts::pci::PciFunction;
use synordel_rt::exec::{Either, select};
use synordel_rt::{Startup, error, info};

use controller::Controller;

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// Frames per second of the ring.
pub const RATE: u32 = 48_000;
/// Frames between two interrupts, 10 ms.
pub const PERIOD: u32 = 480;
/// Periods of the ring, 1.28 s. Long, so that a busy computer finds it filled.
pub const PERIODS: u32 = 128;
/// Bytes of one frame: two samples of 16 bit.
pub const FRAME: u32 = 4;
/// Bytes of the ring.
pub const RING: u32 = PERIODS * PERIOD * FRAME;

/// Runs the driver until it has to finish.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("the grant `device` is missing"))?;
    let controller = Controller::start(function)
        .await
        .inspect_err(|failure| error!("sound cannot be used: {}", failure.0))?;
    info!("{} outputs, {RATE} Hz", controller.outputs());
    let service = service::Service::new(controller.clone());
    let serve = startup.serve_clients(|client| service::serve(&service, client));
    match select(serve, service.play()).await {
        Either::First(()) => {
            controller.stop().await;
            Ok(())
        }
        Either::Second(failure) => {
            error!("sound is lost: {}", failure.0);
            Err(failure)
        }
    }
}
