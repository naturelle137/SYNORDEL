//! One request at a time on the queue of a `virtio-9p` function.

use alloc::vec::Vec;

use synordel_contracts::pci::pci_function;
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{Access, Mapping, warn};
use synordel_virtio::{Buffer, Device, Error, open};

use crate::p9::{MSIZE, Wire};

const QUEUE: u16 = 8;
/// The host reads from a disk, perhaps over a network.
const PATIENCE: Duration = Duration::from_secs(30);

pub struct VirtioWire {
    device: Device,
    /// The request, then the reply.
    buffers: Mapping,
    address: u64,
    /// A request was never answered: its buffers belong to the device.
    broken: bool,
    /// Keeps the connection to the bus service, which ends the loan.
    _function: pci_function::Client,
}

impl VirtioWire {
    pub async fn open(function: pci_function::Client) -> Result<VirtioWire, Error> {
        let device = open(&function, 0, &[QUEUE]).await?;
        let dma = function
            .allocate_dma(2 * MSIZE as u64)
            .await
            .map_err(|_| Error("no memory for requests"))?;
        let buffers = dma
            .memory
            .map(Access::ReadWrite)
            .map_err(|_| Error("the memory for requests cannot be mapped"))?;
        Ok(VirtioWire {
            device,
            buffers,
            address: dma.bus_address,
            broken: false,
            _function: function,
        })
    }
}

impl Wire for VirtioWire {
    async fn call(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        if self.broken || request.len() > MSIZE {
            return None;
        }
        self.buffers.write_bytes(0, request).ok()?;
        let queue = self.device.queues.first_mut()?;
        let chain = queue.submit(&[
            Buffer {
                address: self.address,
                length: request.len() as u32,
                device_writes: false,
            },
            Buffer {
                address: self.address + MSIZE as u64,
                length: MSIZE as u32,
                device_writes: true,
            },
        ])?;
        // Until it has answered, the buffers are not ours; this stays set if
        // the request is given up.
        self.broken = true;
        self.device.transport.notify(queue.number());
        let written = loop {
            if let Some(used) = queue.collect() {
                if used.chain == chain {
                    break used.written as usize;
                }
                continue;
            }
            let interrupt = &self.device.interrupt;
            match timeout(PATIENCE, interrupt.wait()).await {
                Ok(Ok(())) => interrupt.ack().ok()?,
                // Perhaps only the interrupt is missing.
                Err(_) => match queue.collect() {
                    Some(used) if used.chain == chain => break used.written as usize,
                    _ => {
                        warn!("the host does not answer");
                        return None;
                    }
                },
                Ok(Err(_)) => return None,
            }
        };
        self.broken = false;
        if written > MSIZE {
            return None;
        }
        let mut reply = alloc::vec![0; written];
        self.buffers.read_bytes(MSIZE, &mut reply).ok()?;
        Some(reply)
    }
}
