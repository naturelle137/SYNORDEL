//! Intel 82574 GbE Controller Family Datasheet: registers and descriptors.
//! Numbers are offsets and bit positions from there.

use synordel_rt::Mapping;

pub const CTRL: usize = 0x0000;
pub const STATUS: usize = 0x0008;
pub const CTRL_EXT: usize = 0x0018;
pub const ICR: usize = 0x00c0;
pub const IMS: usize = 0x00d0;
pub const IMC: usize = 0x00d8;
pub const EIAC: usize = 0x00dc;
pub const IVAR: usize = 0x00e4;
pub const RCTL: usize = 0x0100;
pub const TCTL: usize = 0x0400;
pub const TIPG: usize = 0x0410;
pub const RDBAL: usize = 0x2800;
pub const RDBAH: usize = 0x2804;
pub const RDLEN: usize = 0x2808;
pub const RDH: usize = 0x2810;
pub const RDT: usize = 0x2818;
pub const TDBAL: usize = 0x3800;
pub const TDBAH: usize = 0x3804;
pub const TDLEN: usize = 0x3808;
pub const TDH: usize = 0x3810;
pub const TDT: usize = 0x3818;
/// Multicast table, 128 words.
pub const MTA: usize = 0x5200;
pub const RAL: usize = 0x5400;
pub const RAH: usize = 0x5404;
/// Registers end here.
pub const SIZE: usize = 0x6000;

pub mod ctrl {
    pub const AUTO_SPEED: u32 = 1 << 5;
    pub const SET_LINK_UP: u32 = 1 << 6;
    pub const RESET: u32 = 1 << 26;
}

pub const STATUS_LINK_UP: u32 = 1 << 1;
/// Clears the pending bits of the message table when causes are cleared.
pub const CTRL_EXT_PBA_CLEAR: u32 = 1 << 31;

pub mod cause {
    pub const TX_WRITTEN_BACK: u32 = 1 << 0;
    pub const LINK_CHANGE: u32 = 1 << 2;
    pub const RX_MINIMUM: u32 = 1 << 4;
    pub const RX_OVERRUN: u32 = 1 << 6;
    pub const RX_TIMER: u32 = 1 << 7;
    pub const RX_QUEUE: u32 = 1 << 20;
    pub const TX_QUEUE: u32 = 1 << 22;
    pub const OTHER: u32 = 1 << 24;
    pub const WANTED: u32 = TX_WRITTEN_BACK
        | LINK_CHANGE
        | RX_MINIMUM
        | RX_OVERRUN
        | RX_TIMER
        | RX_QUEUE
        | TX_QUEUE
        | OTHER;
}

/// MSI-X: receive queue 0, send queue 0 and other causes, all to `vector`.
pub const fn vectors(vector: u32) -> u32 {
    let entry = 0x8 | vector;
    entry | entry << 8 | entry << 16 | 1 << 31
}

pub mod rctl {
    pub const ENABLE: u32 = 1 << 1;
    pub const BROADCAST: u32 = 1 << 15;
    /// The checksum of a frame is not written to memory.
    pub const STRIP_CHECKSUM: u32 = 1 << 26;
}

pub mod tctl {
    pub const ENABLE: u32 = 1 << 1;
    pub const PAD_SHORT: u32 = 1 << 3;
    /// Collision threshold 15, distance 64 bytes (full duplex).
    pub const COLLISIONS: u32 = 0x0f << 4 | 0x40 << 12;
}

/// Inter packet gap for copper.
pub const TIPG_COPPER: u32 = 8 | 8 << 10 | 6 << 20;

/// Legacy descriptor of both rings, 16 bytes.
pub mod descriptor {
    pub const SIZE: usize = 16;
    /// Bits of `status`.
    pub const DONE: u8 = 1 << 0;
    pub const END_OF_PACKET: u8 = 1 << 1;
    /// Bits of the send command.
    pub const SEND_END: u8 = 1 << 0;
    pub const SEND_CHECKSUM: u8 = 1 << 1;
    pub const SEND_REPORT: u8 = 1 << 3;
    /// Offsets.
    pub const LENGTH: usize = 8;
    pub const COMMAND: usize = 11;
    pub const STATUS: usize = 12;
    pub const ERRORS: usize = 13;
}

pub struct Registers {
    mapping: Mapping,
}

impl Registers {
    /// `None` if the BAR is too small or the device does not answer.
    pub fn new(mapping: Mapping) -> Option<Registers> {
        if mapping.len() < SIZE {
            return None;
        }
        let registers = Registers { mapping };
        (registers.read(STATUS) != u32::MAX).then_some(registers)
    }

    pub fn read(&self, offset: usize) -> u32 {
        self.mapping.register::<u32>(offset).read()
    }

    pub fn write(&self, offset: usize, value: u32) {
        self.mapping.register::<u32>(offset).write(value);
    }
}
