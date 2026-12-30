//! Driver of a virtio block device (virtio 1.2, 5.2), one instance for each
//! disk. It provides `contracts/block.sidl`; what is on the disk is none of
//! its business.
#![no_std]

extern crate alloc;

use alloc::rc::Rc;
use alloc::string::String;

use synordel_block::{Clients, Controller, MAX_BUFFER, Pool, serve};
use synordel_contracts::block::Block;
use synordel_contracts::block::block::{BlockError, Info};
use synordel_contracts::pci::{PciFunction, pci_function};
use synordel_rt::sync::Mutex;
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{Access, Mapping, Startup, error, info, warn};
use synordel_virtio::{Buffer, Device, open};

/// The device cannot write.
const F_READ_ONLY: u64 = 1 << 5;
/// The device has a volatile cache and a command to empty it.
const F_FLUSH: u64 = 1 << 9;
const IN: u32 = 0;
const OUT: u32 = 1;
const FLUSH: u32 = 4;
const OK: u8 = 0;
const SECTOR: u64 = 512;
const QUEUE: u16 = 8;
/// Type, a reserved word and the sector.
const HEADER: u32 = 16;
const STATUS_AT: usize = HEADER as usize;
/// The host writes to a disk that may be busy.
const PATIENCE: Duration = Duration::from_secs(30);

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

struct Queue {
    device: Device,
    /// Header and status of the request under way.
    control: Mapping,
    address: u64,
    /// A request was never answered: its buffers belong to the device.
    broken: bool,
}

struct Disk {
    queue: Mutex<Queue>,
    pool: Pool,
    info: Info,
    read_only: bool,
    flushes: bool,
}

impl Disk {
    async fn start(function: pci_function::Client) -> Result<Disk, Failure> {
        let device = open(&function, F_READ_ONLY | F_FLUSH, &[QUEUE])
            .await
            .map_err(|why| Failure(why.0))?;
        let mut capacity = [0; 8];
        for (offset, byte) in capacity.iter_mut().enumerate() {
            *byte = device.transport.config8(offset);
        }
        let dma = function
            .allocate_dma(4096)
            .await
            .map_err(|_| Failure("no memory for requests"))?;
        let control = dma
            .memory
            .map(Access::ReadWrite)
            .map_err(|_| Failure("the memory for requests cannot be mapped"))?;
        Ok(Disk {
            info: Info {
                model: String::from("virtio-blk"),
                serial: String::new(),
                block_size: SECTOR as u32,
                blocks: u64::from_le_bytes(capacity),
                max_transfer: MAX_BUFFER as u32,
            },
            read_only: device.features & F_READ_ONLY != 0,
            flushes: device.features & F_FLUSH != 0,
            queue: Mutex::new(Queue {
                device,
                control,
                address: dma.bus_address,
                broken: false,
            }),
            pool: Pool::new(function),
        })
    }

    async fn request(
        &self,
        kind: u32,
        sector: u64,
        data: Option<(u64, u32)>,
    ) -> Result<(), BlockError> {
        let mut queue = self.queue.lock().await;
        let queue = &mut *queue;
        if queue.broken {
            return Err(BlockError::NotReady);
        }
        queue.control.register::<u32>(0).write(kind);
        queue.control.register::<u32>(4).write(0);
        queue.control.register::<u64>(8).write(sector);
        queue.control.register::<u8>(STATUS_AT).write(0xff);
        let header = Buffer {
            address: queue.address,
            length: HEADER,
            device_writes: false,
        };
        let status = Buffer {
            address: queue.address + STATUS_AT as u64,
            length: 1,
            device_writes: true,
        };
        let ring = queue.device.queues.first_mut().ok_or(BlockError::Device)?;
        let chain = match data {
            Some((address, length)) => ring.submit(&[
                header,
                Buffer {
                    address,
                    length,
                    device_writes: kind == IN,
                },
                status,
            ]),
            None => ring.submit(&[header, status]),
        };
        let chain = chain.ok_or(BlockError::Device)?;
        // Stays set if the request is given up.
        queue.broken = true;
        queue.device.transport.notify(ring.number());
        loop {
            if let Some(used) = ring.collect() {
                if used.chain == chain {
                    break;
                }
                continue;
            }
            let interrupt = &queue.device.interrupt;
            match timeout(PATIENCE, interrupt.wait()).await {
                Ok(Ok(())) => interrupt.ack().map_err(|_| BlockError::Device)?,
                // Perhaps only the interrupt is missing.
                Err(_) => match ring.collect() {
                    Some(used) if used.chain == chain => break,
                    _ => {
                        warn!("the disk does not answer");
                        return Err(BlockError::Device);
                    }
                },
                Ok(Err(_)) => return Err(BlockError::Device),
            }
        }
        queue.broken = false;
        match queue.control.register::<u8>(STATUS_AT).read() {
            OK => Ok(()),
            _ => Err(BlockError::Device),
        }
    }
}

impl Controller for Disk {
    fn info(&self) -> Info {
        self.info.clone()
    }

    fn pool(&self) -> &Pool {
        &self.pool
    }

    async fn transfer(
        &self,
        write: bool,
        lba: u64,
        _: u32,
        data: (u64, u32),
    ) -> Result<(), BlockError> {
        if write && self.read_only {
            return Err(BlockError::Device);
        }
        let kind = if write { OUT } else { IN };
        self.request(kind, lba, Some(data)).await
    }

    async fn flush(&self) -> Result<(), BlockError> {
        // Without the feature a write is durable when it is answered.
        match self.flushes {
            true => self.request(FLUSH, 0, None).await,
            false => Ok(()),
        }
    }
}

/// Grants: `device`.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("no device"))?;
    let disk = Disk::start(function).await.inspect_err(|failure| {
        error!("the disk cannot be used: {}", failure.0);
    })?;
    info!(
        "virtio disk: {} blocks of {} bytes",
        disk.info.blocks, disk.info.block_size
    );
    let disk = Rc::new(disk);
    let clients = Rc::<Clients>::default();
    startup
        .serve_clients(|client| {
            let connection = client.into_end::<Block>().into();
            serve(&disk, &clients, connection)
        })
        .await;
    Ok(())
}
