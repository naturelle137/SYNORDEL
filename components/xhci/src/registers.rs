//! Registers and data structures of xHCI 1.2.

use alloc::boxed::Box;

use synordel_rt::Mapping;

/// The registers of a controller: a device, or its imitation in tests.
/// Offsets are multiples of 4 below `size`.
pub trait RegisterFile {
    fn size(&self) -> usize;
    fn read(&self, offset: usize) -> u32;
    fn write(&self, offset: usize, value: u32);
}

impl RegisterFile for Mapping {
    fn size(&self) -> usize {
        self.len()
    }

    fn read(&self, offset: usize) -> u32 {
        self.register::<u32>(offset).read()
    }

    fn write(&self, offset: usize, value: u32) {
        self.register::<u32>(offset).write(value);
    }
}

/// Operational registers, relative to their base.
pub mod operational {
    pub const COMMAND: usize = 0x00;
    pub const STATUS: usize = 0x04;
    pub const PAGE_SIZE: usize = 0x08;
    pub const COMMAND_RING: usize = 0x18;
    pub const CONTEXTS: usize = 0x30;
    pub const CONFIGURE: usize = 0x38;
    pub const PORTS: usize = 0x400;
    pub const PORT_STEP: usize = 0x10;
}

pub mod command {
    pub const RUN: u32 = 1 << 0;
    pub const RESET: u32 = 1 << 1;
    pub const INTERRUPTS: u32 = 1 << 2;
}

pub mod status {
    pub const HALTED: u32 = 1 << 0;
    /// Something on the host side has failed; only a reset helps.
    pub const SYSTEM_ERROR: u32 = 1 << 2;
    pub const NOT_READY: u32 = 1 << 11;
    pub const CONTROLLER_ERROR: u32 = 1 << 12;
}

/// Port status and control. Writing 1 to `ENABLED` switches the port off, and
/// writing 1 to a change bit clears it.
pub mod port {
    pub const CONNECTED: u32 = 1 << 0;
    pub const ENABLED: u32 = 1 << 1;
    pub const RESET: u32 = 1 << 4;
    pub const POWER: u32 = 1 << 9;
    pub const RESET_CHANGE: u32 = 1 << 21;
    /// All change bits
    pub const CHANGES: u32 = 0x7F << 17;
    /// Bits that stay as they are when they are written back.
    pub const KEEP: u32 = POWER | 3 << 14 | 7 << 25;
    pub const WARM_RESET: u32 = 1 << 31;

    pub fn speed(status: u32) -> u32 {
        status >> 10 & 0xF
    }
}

/// Registers of the first interrupter, relative to the runtime registers.
pub mod interrupter {
    pub const MANAGEMENT: usize = 0x20;
    pub const MODERATION: usize = 0x24;
    pub const TABLE_SIZE: usize = 0x28;
    pub const TABLE: usize = 0x30;
    pub const DEQUEUE: usize = 0x38;

    pub const PENDING: u32 = 1 << 0;
    pub const ENABLE: u32 = 1 << 1;
    /// In `DEQUEUE`: the handler was busy.
    pub const BUSY: u64 = 1 << 3;
}

/// Types of transfer request blocks.
pub mod kind {
    pub const NORMAL: u32 = 1;
    pub const SETUP: u32 = 2;
    pub const DATA: u32 = 3;
    pub const STATUS: u32 = 4;
    pub const LINK: u32 = 6;
    pub const ENABLE_SLOT: u32 = 9;
    pub const DISABLE_SLOT: u32 = 10;
    pub const ADDRESS_DEVICE: u32 = 11;
    pub const CONFIGURE_ENDPOINT: u32 = 12;
    pub const EVALUATE_CONTEXT: u32 = 13;
    pub const RESET_ENDPOINT: u32 = 14;
    pub const SET_DEQUEUE: u32 = 16;
    pub const TRANSFER_EVENT: u32 = 32;
    pub const COMMAND_EVENT: u32 = 33;
    pub const PORT_EVENT: u32 = 34;
}

/// Flags of transfer request blocks.
pub mod flag {
    pub const CYCLE: u32 = 1 << 0;
    /// In a link: the producer inverts its cycle there.
    pub const TOGGLE: u32 = 1 << 1;
    pub const SHORT_PACKET: u32 = 1 << 2;
    pub const COMPLETION: u32 = 1 << 5;
    pub const IMMEDIATE: u32 = 1 << 6;
    pub const DIRECTION_IN: u32 = 1 << 16;
}

/// Completion codes.
pub mod code {
    pub const SUCCESS: u8 = 1;
    pub const STALL: u8 = 6;
    pub const SHORT_PACKET: u8 = 13;
}

/// Transfer request block: the unit of all rings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub parameter: u64,
    pub status: u32,
    pub control: u32,
}

impl Block {
    pub const SIZE: usize = 16;

    pub fn new(kind: u32, parameter: u64, status: u32, flags: u32) -> Block {
        Block {
            parameter,
            status,
            control: kind << 10 | flags,
        }
    }

    pub fn kind(&self) -> u32 {
        self.control >> 10 & 0x3F
    }

    /// Of an event.
    pub fn code(&self) -> u8 {
        (self.status >> 24) as u8
    }

    pub fn slot(&self) -> u8 {
        (self.control >> 24) as u8
    }

    /// Endpoint of a transfer event, as an index of the device context.
    pub fn endpoint(&self) -> u8 {
        (self.control >> 16 & 0x1F) as u8
    }

    /// Bytes that were not transferred.
    pub fn residue(&self) -> u32 {
        self.status & 0xFF_FFFF
    }
}

/// All registers of the controller; the offsets were checked.
pub struct Registers {
    file: Box<dyn RegisterFile>,
    operational: usize,
    runtime: usize,
    doorbells: usize,
    pub slots: u8,
    pub ports: u8,
    /// Size of one context: 32 or 64 bytes.
    pub context: usize,
    pub scratchpads: usize,
    /// First extended capability, 0 = none.
    extended: usize,
}

impl Registers {
    /// `None` if the capability registers make no sense.
    pub fn new(file: Box<dyn RegisterFile>) -> Option<Registers> {
        if file.size() < 0x1000 {
            return None;
        }
        let read = |offset: usize| file.read(offset);
        let length = (read(0) & 0xFF) as usize;
        let parameters = read(0x04);
        let more = read(0x08);
        let capabilities = read(0x10);
        let doorbells = (read(0x14) & !3) as usize;
        let runtime = (read(0x18) & !0x1F) as usize;
        let slots = parameters as u8;
        let ports = (parameters >> 24) as u8;
        let end = |start: usize, size: usize| start.checked_add(size);
        let ports_end = operational::PORTS + usize::from(ports) * operational::PORT_STEP;
        let fits = [
            end(length, ports_end),
            end(runtime, 0x40),
            end(doorbells, (usize::from(slots) + 1) * 4),
        ]
        .into_iter()
        .all(|end| end.is_some_and(|end| end <= file.size()));
        if length < 0x20 || !length.is_multiple_of(4) || slots == 0 || ports == 0 || !fits {
            return None;
        }
        Some(Registers {
            operational: length,
            runtime,
            doorbells,
            slots,
            ports,
            context: if capabilities & 1 << 2 != 0 { 64 } else { 32 },
            scratchpads: ((more >> 21 & 0x1F) << 5 | more >> 27) as usize,
            extended: (capabilities >> 16) as usize * 4,
            file,
        })
    }

    pub fn read(&self, register: usize) -> u32 {
        self.file.read(self.operational + register)
    }

    pub fn write(&self, register: usize, value: u32) {
        self.file.write(self.operational + register, value);
    }

    /// 64-bit registers are written as two halves, which every controller
    /// understands.
    pub fn write_wide(&self, register: usize, value: u64) {
        self.write(register, value as u32);
        self.write(register + 4, (value >> 32) as u32);
    }

    pub fn write_runtime(&self, register: usize, value: u32) {
        self.file.write(self.runtime + register, value);
    }

    pub fn write_runtime_wide(&self, register: usize, value: u64) {
        self.write_runtime(register, value as u32);
        self.write_runtime(register + 4, (value >> 32) as u32);
    }

    /// Tells the controller that there is work for an endpoint of a slot;
    /// slot 0 is the command ring.
    pub fn ring(&self, slot: u8, endpoint: u8) {
        let register = self.doorbells + usize::from(slot) * 4;
        self.file.write(register, endpoint.into());
    }

    /// Ports count from 1.
    fn port_register(&self, port: u8) -> usize {
        operational::PORTS + usize::from(port - 1) * operational::PORT_STEP
    }

    pub fn port(&self, port: u8) -> u32 {
        self.read(self.port_register(port))
    }

    /// Changes a port without touching anything else.
    pub fn change_port(&self, port: u8, set: u32) {
        let register = self.port_register(port);
        let value = self.read(register) & port::KEEP | set;
        self.write(register, value);
    }

    /// Offsets of the extended capabilities with their first word. The list
    /// comes from the device and ends after as many as fit.
    pub fn capabilities(&self) -> impl Iterator<Item = (usize, u32)> {
        let mut next = Some(self.extended).filter(|offset| *offset != 0);
        let mut left = 64;
        core::iter::from_fn(move || {
            let offset = next?;
            if left == 0 || offset + 16 > self.file.size() {
                return None;
            }
            left -= 1;
            let word = self.capability(offset);
            let step = (word >> 8 & 0xFF) as usize * 4;
            next = (step != 0).then_some(offset + step);
            Some((offset, word))
        })
    }

    pub fn capability(&self, offset: usize) -> u32 {
        self.file.read(offset)
    }

    pub fn write_capability(&self, offset: usize, value: u32) {
        self.file.write(offset, value);
    }
}
