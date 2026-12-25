//! The two queues of the function and its interrupt.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::pci::pci_function;
use synordel_rt::sync::Notify;
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{Access, Interrupt, Mapping, exec, warn};
use synordel_virtio::{Buffer, Error, Queue, Transport, open};

use crate::protocol;
use crate::screen::{CURSOR, Gpu, LARGEST};

const CONTROL: u16 = 64;
const POINTER: u16 = 16;
/// A command and its response; so many of them are under way at once.
const SLOT: usize = 1024;
const RESPONSE: usize = 512;
const SLOTS: usize = CONTROL as usize / 2;
const _: () = assert!(protocol::DISPLAY_INFO <= SLOT - RESPONSE);
const PATIENCE: Duration = Duration::from_secs(5);
/// Room for the picture, the largest first.
const PICTURES: [(u32, u32); 2] = [LARGEST, (2560, 1600)];

struct Rings {
    transport: Transport<Mapping>,
    control: Queue,
    pointer: Queue,
}

struct Shared {
    rings: RefCell<Rings>,
    /// The device is done with something.
    used: Notify,
    /// The host has another wish.
    changed: Rc<Notify>,
}

struct Dma {
    memory: Mapping,
    address: u64,
}

pub struct VirtioGpu {
    shared: Rc<Shared>,
    slots: Dma,
    picture: Dma,
    cursor: Dma,
    /// A command was never answered: the memory belongs to the device.
    broken: bool,
    /// Keeps the connection to the bus service, which ends the loan.
    _function: pci_function::Client,
}

async fn allocate(function: &pci_function::Client, size: usize) -> Result<Dma, Error> {
    let dma = function
        .allocate_dma(size as u64)
        .await
        .map_err(|_| Error("no memory for the device"))?;
    let memory = dma
        .memory
        .map(Access::ReadWrite)
        .map_err(|_| Error("the memory for the device cannot be mapped"))?;
    Ok(Dma {
        memory,
        address: dma.bus_address,
    })
}

impl VirtioGpu {
    /// Also returns what is raised when the host wants another size.
    pub async fn open(function: pci_function::Client) -> Result<(VirtioGpu, Rc<Notify>), Error> {
        let device = open(&function, 0, &[CONTROL, POINTER]).await?;
        device.transport.announce_config(0)?;
        let slots = allocate(&function, (SLOTS + 1) * SLOT).await?;
        let cursor = allocate(&function, (CURSOR * CURSOR) as usize * 4).await?;
        let mut picture = Err(Error("no memory for a picture"));
        for (width, height) in PICTURES {
            picture = allocate(&function, width as usize * height as usize * 4).await;
            if picture.is_ok() {
                break;
            }
        }
        let mut queues = device.queues.into_iter();
        let (Some(control), Some(pointer)) = (queues.next(), queues.next()) else {
            return Err(Error("the device has too few queues"));
        };
        if control.size() < CONTROL || pointer.size() < 2 {
            return Err(Error("a queue of the device is too short"));
        }
        let changed = Rc::new(Notify::new());
        let shared = Rc::new(Shared {
            rings: RefCell::new(Rings {
                transport: device.transport,
                control,
                pointer,
            }),
            used: Notify::new(),
            changed: changed.clone(),
        });
        exec::spawn(listen(shared.clone(), device.interrupt));
        let gpu = VirtioGpu {
            shared,
            slots,
            picture: picture?,
            cursor,
            broken: false,
            _function: function,
        };
        Ok((gpu, changed))
    }

    /// Submits one chain for each element and waits for all of them.
    async fn submit(
        &mut self,
        pointer: bool,
        chains: &[[Buffer; 2]],
        count: usize,
    ) -> Result<(), Error> {
        let number = {
            let mut rings = self.shared.rings.borrow_mut();
            let rings = &mut *rings;
            let queue = match pointer {
                true => &mut rings.pointer,
                false => &mut rings.control,
            };
            for chain in chains {
                // The pointer takes a command without a response.
                let length = if pointer { 1 } else { 2 };
                queue
                    .submit(&chain[..length])
                    .ok_or(Error("the queue is full"))?;
            }
            let number = queue.number();
            rings.transport.notify(number);
            number
        };
        // Until they are answered, the memory is not ours; this stays set if
        // the wait is given up.
        self.broken = true;
        let mut left = count;
        while left > 0 {
            let collected = {
                let mut rings = self.shared.rings.borrow_mut();
                let rings = &mut *rings;
                let queue = match number {
                    0 => &mut rings.control,
                    _ => &mut rings.pointer,
                };
                queue.collect()
            };
            if collected.is_some() {
                left -= 1;
                continue;
            }
            if timeout(PATIENCE, self.shared.used.notified())
                .await
                .is_err()
            {
                return Err(Error("the device does not answer"));
            }
        }
        self.broken = false;
        Ok(())
    }
}

/// Turns the interrupts into wake-ups.
async fn listen(shared: Rc<Shared>, interrupt: Interrupt) {
    loop {
        if interrupt.wait().await.is_err() || interrupt.ack().is_err() {
            warn!("the interrupt of the display is gone");
            return;
        }
        shared.used.notify_one();
        let changed = {
            let rings = shared.rings.borrow();
            let events = rings.transport.config32(protocol::EVENTS_READ);
            if events & protocol::EVENT_DISPLAY != 0 {
                rings
                    .transport
                    .set_config32(protocol::EVENTS_CLEAR, protocol::EVENT_DISPLAY);
            }
            events & protocol::EVENT_DISPLAY != 0
        };
        if changed {
            shared.changed.notify_one();
        }
    }
}

impl Gpu for VirtioGpu {
    async fn control(&mut self, commands: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Error> {
        let mut responses = Vec::with_capacity(commands.len());
        for batch in commands.chunks(SLOTS) {
            if self.broken {
                return Err(Error("the device does not answer"));
            }
            let mut chains = Vec::with_capacity(batch.len());
            for (index, command) in batch.iter().enumerate() {
                let at = index * SLOT;
                if command.len() > RESPONSE {
                    return Err(Error("a command is too long"));
                }
                self.slots
                    .memory
                    .write_bytes(at, command)
                    .and_then(|()| self.slots.memory.write_bytes(at + RESPONSE, &[0; 4]))
                    .map_err(|_| Error("the memory for commands cannot be written"))?;
                let address = self.slots.address + at as u64;
                chains.push([
                    Buffer {
                        address,
                        length: command.len() as u32,
                        device_writes: false,
                    },
                    Buffer {
                        address: address + RESPONSE as u64,
                        length: (SLOT - RESPONSE) as u32,
                        device_writes: true,
                    },
                ]);
            }
            self.submit(false, &chains, batch.len()).await?;
            for index in 0..batch.len() {
                let mut response = alloc::vec![0; SLOT - RESPONSE];
                self.slots
                    .memory
                    .read_bytes(index * SLOT + RESPONSE, &mut response)
                    .map_err(|_| Error("the memory for commands cannot be read"))?;
                responses.push(response);
            }
        }
        Ok(responses)
    }

    async fn pointer(&mut self, command: Vec<u8>) -> Result<(), Error> {
        if self.broken || command.len() > RESPONSE {
            return Err(Error("the device does not answer"));
        }
        let at = SLOTS * SLOT;
        self.slots
            .memory
            .write_bytes(at, &command)
            .map_err(|_| Error("the memory for commands cannot be written"))?;
        let buffer = Buffer {
            address: self.slots.address + at as u64,
            length: command.len() as u32,
            device_writes: false,
        };
        self.submit(true, &[[buffer, buffer]], 1).await
    }

    fn picture(&mut self) -> (&mut Mapping, u64) {
        (&mut self.picture.memory, self.picture.address)
    }

    fn cursor(&mut self) -> (&mut Mapping, u64) {
        (&mut self.cursor.memory, self.cursor.address)
    }
}
