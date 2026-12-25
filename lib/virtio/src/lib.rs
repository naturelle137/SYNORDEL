//! Virtio 1.x devices on PCI Express, over `contracts/pci.sidl`.
//!
//! A driver opens its function with [`open`], which finds the structures the
//! device names in its capabilities, negotiates features and sets up split
//! queues with one interrupt. It then puts chains of buffers into a
//! [`Queue`], tells the device with [`Transport::notify`] and collects them
//! once the interrupt has arrived.
//!
//! | Module | Content |
//! |---|---|
//! | `capabilities` | where the structures are, from configuration space |
//! | `transport` | common, notification and device configuration |
//! | `queue` | one split virtqueue |
//!
//! Buffers are DMA memory of the function (`PciFunction.allocate_dma`). What
//! the device writes back is never trusted to be in range.
#![no_std]

extern crate alloc;

mod capabilities;
mod queue;
mod transport;

use alloc::vec::Vec;

use synordel_contracts::pci::pci_function;
use synordel_rt::{Access, Interrupt, Mapping};

pub use capabilities::{Capabilities, Location, parse};
pub use queue::{Buffer, Queue, Used};
pub use transport::{Registers, Transport};

/// Vendor of all virtio devices.
pub const VENDOR: u16 = 0x1af4;
/// `VIRTIO_F_VERSION_1`: the device behaves as in virtio 1.0 and later.
pub const VERSION_1: u64 = 1 << 32;

/// Why a device cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0)
    }
}

/// A device that is ready to work.
pub struct Device {
    pub transport: Transport<Mapping>,
    /// Features the device and the driver agreed on.
    pub features: u64,
    /// In the order of the queue numbers.
    pub queues: Vec<Queue>,
    /// Raised when the device has used buffers of any queue.
    pub interrupt: Interrupt,
}

/// Takes a function over: resets the device, agrees on the features it offers
/// out of `wanted` and on [`VERSION_1`], and makes a queue with up to `size`
/// entries for each element of `sizes`.
pub async fn open(
    function: &pci_function::Client,
    wanted: u64,
    sizes: &[u16],
) -> Result<Device, Error> {
    let found = read_capabilities(function).await?;
    let mut bars: [Option<alloc::rc::Rc<Mapping>>; 6] = Default::default();
    for location in found.locations() {
        let bar = usize::from(location.bar);
        if bars.get(bar).is_none_or(Option::is_some) {
            continue;
        }
        let mapped = function
            .map_bar(location.bar)
            .await
            .map_err(|_| Error("no access to the registers"))?;
        let mapping = mapped
            .memory
            .map(Access::ReadWrite)
            .map_err(|_| Error("the registers cannot be mapped"))?;
        bars[bar] = Some(alloc::rc::Rc::new(mapping));
    }
    let transport = Transport::new(&found, |bar| {
        let mapping = bars.get(usize::from(bar))?.clone()?;
        let length = mapping.len();
        Some((mapping, length))
    })?;
    let features = transport.begin(wanted).await?;

    function
        .enable_bus_mastering()
        .await
        .map_err(|_| Error("the device cannot reach memory"))?;
    let interrupt = function
        .interrupts(1)
        .await
        .ok()
        .and_then(|mut interrupts| interrupts.pop())
        .ok_or(Error("the device has no interrupts"))?;

    let mut queues = Vec::new();
    for (number, &size) in sizes.iter().enumerate() {
        let number = number as u16;
        let size = transport.queue_size(number, size)?;
        let bytes = Queue::bytes(size) as u64;
        let dma = function
            .allocate_dma(bytes)
            .await
            .map_err(|_| Error("no memory for a queue"))?;
        let mapping = dma
            .memory
            .map(Access::ReadWrite)
            .map_err(|_| Error("the memory of a queue cannot be mapped"))?;
        let queue = Queue::new(number, size, mapping, dma.bus_address);
        transport.enable_queue(&queue, 0)?;
        queues.push(queue);
    }
    transport.ready()?;
    Ok(Device {
        transport,
        features,
        queues,
        interrupt,
    })
}

async fn read_capabilities(function: &pci_function::Client) -> Result<Capabilities, Error> {
    // The capability list lies in the first 256 bytes.
    let mut space = [0u8; 256];
    for offset in (0..space.len()).step_by(4) {
        let word = function
            .read_config(offset as u16, 4)
            .await
            .map_err(|_| Error("the configuration space cannot be read"))?;
        space[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
    }
    parse(&space)
}
