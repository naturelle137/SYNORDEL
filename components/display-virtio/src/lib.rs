//! Display driver for virtio-gpu (`virtio-vga`), behind
//! `contracts/display.sidl`: the desktop has the size the host asks for.
//!
//! | Module | Content |
//! |---|---|
//! | `protocol` | the commands of the device |
//! | `screen` | resources, scan-out and pointer, over any [`Gpu`] |
//! | `device` | the virtio queues as a [`Gpu`] |
//! | `service` | the contract |
//!
//! The device also carries the framebuffer of the firmware. It shows that one
//! again as soon as it is reset, which the bus service does when this driver
//! ends.
#![no_std]

extern crate alloc;

mod device;
mod protocol;
mod screen;
mod service;

use synordel_contracts::pci::PciFunction;
use synordel_rt::{Startup, error};

pub use screen::{Gpu, LARGEST, SMALLEST, Screen};
pub use service::serve;

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// Grants: `device`.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("no device"))?;
    let failed = |why: synordel_virtio::Error| {
        error!("the display cannot be used: {why}");
        Failure(why.0)
    };
    let (gpu, changes) = device::VirtioGpu::open(function).await.map_err(failed)?;
    let screen = Screen::new(gpu).await.map_err(failed)?;
    serve(startup, screen, changes).await;
    Ok(())
}
