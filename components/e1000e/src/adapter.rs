//! The adapter: reset, the two rings, frames.

use core::cell::{Cell, RefCell};
use core::sync::atomic::{Ordering, fence};

use synordel_contracts::network::nic::{Info, NicError};
use synordel_contracts::pci::pci_function::{self, AllocateDmaResult};
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Access, Interrupt, Mapping};

use crate::Failure;
use crate::registers::*;

/// Entries of each ring. The length of a ring is a multiple of 128 bytes.
const ENTRIES: usize = 64;
/// Size of a receive buffer as `RCTL` has it by default.
const BUFFER: usize = 2048;
const RING: usize = ENTRIES * descriptor::SIZE;
const RX_RING: usize = 0;
const TX_RING: usize = 4096;
const RX_BUFFERS: usize = 8192;
const TX_BUFFERS: usize = RX_BUFFERS + ENTRIES * BUFFER;
const MEMORY: usize = TX_BUFFERS + ENTRIES * BUFFER;

/// Payload of a frame at most.
pub const MTU: usize = 1500;
/// Ethernet header.
const HEADER: usize = 14;
const RESET_LIMIT: Duration = Duration::from_millis(500);

pub struct Adapter {
    registers: Registers,
    memory: Mapping,
    bus: u64,
    address: [u8; 6],
    enabled: Cell<bool>,
    rings: RefCell<Rings>,
}

#[derive(Default)]
struct Rings {
    /// Next receive descriptor to look at.
    receive: usize,
    /// Next send descriptor to fill.
    send: usize,
    /// The frame under way did not fit into one buffer and is dropped.
    skipping: bool,
}

impl Adapter {
    /// Takes the device over in whatever state it is; it is off afterwards.
    pub async fn start(function: &pci_function::Client) -> Result<(Adapter, Interrupt), Failure> {
        let bar = function
            .map_bar(0)
            .await
            .map_err(|_| Failure("no access to the registers"))?;
        let registers = bar
            .memory
            .map(Access::ReadWrite)
            .ok()
            .and_then(Registers::new)
            .ok_or(Failure("the device does not answer"))?;
        reset(&registers).await?;
        let AllocateDmaResult {
            memory,
            bus_address,
        } = function
            .allocate_dma(MEMORY as u64)
            .await
            .map_err(|_| Failure("no memory for the device"))?;
        let memory = memory
            .map(Access::ReadWrite)
            .map_err(|_| Failure("no memory for the device"))?;
        function
            .enable_bus_mastering()
            .await
            .map_err(|_| Failure("the device may not access memory"))?;
        let mut interrupts = function
            .interrupts(1)
            .await
            .map_err(|_| Failure("the device has no interrupts"))?;
        let interrupt = interrupts
            .pop()
            .ok_or(Failure("the device has no interrupts"))?;

        let (low, high) = (registers.read(RAL), registers.read(RAH));
        let low = low.to_le_bytes();
        let high = high.to_le_bytes();
        let address = [low[0], low[1], low[2], low[3], high[0], high[1]];
        if address == [0; 6] || address[0] & 1 != 0 {
            return Err(Failure("the device has no address"));
        }
        for word in 0..128 {
            registers.write(MTA + 4 * word, 0);
        }
        registers.write(
            CTRL,
            registers.read(CTRL) | ctrl::SET_LINK_UP | ctrl::AUTO_SPEED,
        );
        let adapter = Adapter {
            registers,
            memory,
            bus: bus_address,
            address,
            enabled: Cell::new(false),
            rings: RefCell::default(),
        };
        adapter.listen();
        Ok((adapter, interrupt))
    }

    /// Causes of interrupts that are wanted, all to the one vector.
    fn listen(&self) {
        let registers = &self.registers;
        registers.write(CTRL_EXT, registers.read(CTRL_EXT) | CTRL_EXT_PBA_CLEAR);
        registers.write(IVAR, vectors(0));
        registers.write(EIAC, 0);
        registers.write(IMS, cause::WANTED);
    }

    pub fn info(&self) -> Info {
        Info {
            mac: self.address,
            mtu: MTU as u32,
            link: self.link(),
        }
    }

    pub fn link(&self) -> bool {
        let status = self.registers.read(STATUS);
        status != u32::MAX && status & STATUS_LINK_UP != 0
    }

    /// Reads the causes of an interrupt and clears them.
    pub fn take_causes(&self) -> u32 {
        let causes = self.registers.read(ICR);
        self.registers.write(ICR, causes);
        causes
    }

    /// Switches receiving and sending on or off. Both rings start over.
    pub fn set_enabled(&self, enabled: bool) {
        if self.enabled.replace(enabled) == enabled {
            return;
        }
        let registers = &self.registers;
        registers.write(RCTL, 0);
        registers.write(TCTL, 0);
        if !enabled {
            return;
        }
        *self.rings.borrow_mut() = Rings::default();
        for index in 0..ENTRIES {
            self.offer(index);
            // Every send descriptor is free.
            let at = TX_RING + index * descriptor::SIZE;
            self.memory.register::<u64>(at + 8).write(0);
            self.memory
                .register::<u8>(at + descriptor::STATUS)
                .write(descriptor::DONE);
        }
        let split = |address: u64| (address as u32, (address >> 32) as u32);
        let (low, high) = split(self.bus + RX_RING as u64);
        registers.write(RDBAL, low);
        registers.write(RDBAH, high);
        registers.write(RDLEN, RING as u32);
        registers.write(RDH, 0);
        let (low, high) = split(self.bus + TX_RING as u64);
        registers.write(TDBAL, low);
        registers.write(TDBAH, high);
        registers.write(TDLEN, RING as u32);
        registers.write(TDH, 0);
        registers.write(TDT, 0);
        registers.write(TIPG, TIPG_COPPER);
        registers.write(TCTL, tctl::ENABLE | tctl::PAD_SHORT | tctl::COLLISIONS);
        registers.write(RCTL, rctl::ENABLE | rctl::BROADCAST | rctl::STRIP_CHECKSUM);
        // All but one descriptor belong to the device.
        fence(Ordering::SeqCst);
        registers.write(RDT, ENTRIES as u32 - 1);
    }

    /// Makes a receive descriptor ready for the device.
    fn offer(&self, index: usize) {
        let at = RX_RING + index * descriptor::SIZE;
        let buffer = self.bus + (RX_BUFFERS + index * BUFFER) as u64;
        self.memory.register::<u64>(at).write(buffer);
        self.memory.register::<u64>(at + 8).write(0);
    }

    /// The next frame that has arrived, copied into `buffer`; `None` if there
    /// is none. What the device says about lengths is not trusted.
    pub fn receive<'a>(&self, buffer: &'a mut [u8; BUFFER]) -> Option<&'a [u8]> {
        if !self.enabled.get() {
            return None;
        }
        // A device that never stops writing must not keep the driver here.
        for _ in 0..ENTRIES {
            let mut rings = self.rings.borrow_mut();
            let index = rings.receive;
            let at = RX_RING + index * descriptor::SIZE;
            let status = self.memory.register::<u8>(at + descriptor::STATUS).read();
            if status & descriptor::DONE == 0 {
                return None;
            }
            // The device writes the status last.
            fence(Ordering::Acquire);
            let length = usize::from(self.memory.register::<u16>(at + descriptor::LENGTH).read());
            let errors = self.memory.register::<u8>(at + descriptor::ERRORS).read();
            let complete = status & descriptor::END_OF_PACKET != 0;
            let wanted = complete
                && !rings.skipping
                && errors == 0
                && (HEADER..=BUFFER).contains(&length)
                && self
                    .memory
                    .read_bytes(RX_BUFFERS + index * BUFFER, &mut buffer[..length])
                    .is_ok();
            rings.skipping = !complete;
            self.offer(index);
            fence(Ordering::SeqCst);
            self.registers.write(RDT, index as u32);
            rings.receive = (index + 1) % ENTRIES;
            drop(rings);
            if wanted {
                return Some(&buffer[..length]);
            }
        }
        None
    }

    /// Queues one frame. A full ring drops it.
    pub fn send(&self, frame: &[u8]) -> Result<(), NicError> {
        if !(HEADER..=HEADER + MTU).contains(&frame.len()) {
            return Err(NicError::BadFrame);
        }
        if !self.enabled.get() {
            return Err(NicError::Down);
        }
        let mut rings = self.rings.borrow_mut();
        let index = rings.send;
        let at = TX_RING + index * descriptor::SIZE;
        let status = self.memory.register::<u8>(at + descriptor::STATUS).read();
        if status & descriptor::DONE == 0 {
            return Ok(());
        }
        let buffer = TX_BUFFERS + index * BUFFER;
        self.memory
            .write_bytes(buffer, frame)
            .map_err(|_| NicError::Device)?;
        self.memory
            .register::<u64>(at)
            .write(self.bus + buffer as u64);
        self.memory.register::<u64>(at + 8).write(0);
        self.memory
            .register::<u16>(at + descriptor::LENGTH)
            .write(frame.len() as u16);
        self.memory
            .register::<u8>(at + descriptor::COMMAND)
            .write(descriptor::SEND_END | descriptor::SEND_CHECKSUM | descriptor::SEND_REPORT);
        rings.send = (index + 1) % ENTRIES;
        fence(Ordering::SeqCst);
        self.registers.write(TDT, rings.send as u32);
        Ok(())
    }

    /// Receive buffers are of this size.
    pub const fn buffer() -> [u8; BUFFER] {
        [0; BUFFER]
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.registers.write(RCTL, 0);
        self.registers.write(TCTL, 0);
        self.registers.write(IMC, u32::MAX);
    }
}

/// Puts the device back to where the hardware starts, without interrupts.
async fn reset(registers: &Registers) -> Result<(), Failure> {
    registers.write(IMC, u32::MAX);
    registers.write(RCTL, 0);
    registers.write(TCTL, 0);
    registers.write(CTRL, registers.read(CTRL) | ctrl::RESET);
    // The device does not announce that it is ready again.
    let start = Instant::now();
    loop {
        sleep(Duration::from_millis(1)).await;
        if registers.read(CTRL) & ctrl::RESET == 0 {
            break;
        }
        if start.elapsed() > RESET_LIMIT {
            return Err(Failure("the device does not finish its reset"));
        }
    }
    registers.write(IMC, u32::MAX);
    Ok(())
}
