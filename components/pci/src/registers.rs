//! Offsets and bits of configuration space (PCI Express Base Specification).

pub const VENDOR: u16 = 0x00;
pub const COMMAND: u16 = 0x04;
pub const CLASS: u16 = 0x08;
pub const HEADER_TYPE: u16 = 0x0e;
pub const BARS: u16 = 0x10;
/// Bridges: primary, secondary and subordinate bus.
pub const SECONDARY_BUS: u16 = 0x19;
pub const CAPABILITIES: u16 = 0x34;
/// Size of configuration space.
pub const SPACE: u16 = 4096;

pub mod command {
    pub const IO: u16 = 1 << 0;
    pub const MEMORY: u16 = 1 << 1;
    pub const BUS_MASTER: u16 = 1 << 2;
    /// No interrupts through the legacy lines.
    pub const NO_LINE_INTERRUPT: u16 = 1 << 10;
}

/// Bit of `STATUS`, the upper half of the word at `COMMAND`.
pub const STATUS: u16 = 0x06;
pub const STATUS_CAPABILITIES: u16 = 1 << 4;

/// Virtio 1.x: the vendor capability that names a structure in a BAR.
pub mod virtio {
    pub const VENDOR_ID: u16 = 0x1af4;
    /// Offsets inside of the capability.
    pub const KIND: u16 = 3;
    pub const BAR: u16 = 4;
    pub const OFFSET: u16 = 8;
    /// Kind of the common configuration.
    pub const COMMON: u32 = 1;
    /// Status of the device in the common configuration; 0 resets it.
    pub const STATUS: u64 = 0x14;
}

pub mod capability {
    pub const MSI: u8 = 0x05;
    pub const VENDOR_SPECIFIC: u8 = 0x09;
    pub const PCI_EXPRESS: u8 = 0x10;
    pub const MSI_X: u8 = 0x11;
}

pub mod msi {
    pub const CONTROL: u16 = 2;
    pub const ADDRESS: u16 = 4;

    pub const ENABLE: u16 = 1 << 0;
    /// Number of vectors in use, as a power of two.
    pub const VECTORS_IN_USE: u16 = 7 << 4;
    pub const WIDE_ADDRESS: u16 = 1 << 7;
    pub const MASKS: u16 = 1 << 8;
}

pub mod msi_x {
    pub const CONTROL: u16 = 2;
    pub const TABLE: u16 = 4;

    pub const ENABLE: u16 = 1 << 15;
    pub const MASK_ALL: u16 = 1 << 14;
    pub const SIZE: u16 = 0x7ff;
    pub const ENTRY: usize = 16;
}

pub mod express {
    pub const DEVICE_CAPABILITIES: u16 = 4;
    pub const DEVICE_CONTROL: u16 = 8;
    pub const DEVICE_STATUS: u16 = 10;
    pub const DEVICE_CONTROL_2: u16 = 40;

    /// In `DEVICE_CAPABILITIES`.
    pub const FUNCTION_RESET: u32 = 1 << 28;
    /// In `DEVICE_CONTROL`.
    pub const START_RESET: u16 = 1 << 15;
    pub const TRANSACTIONS_PENDING: u16 = 1 << 5;
}

/// Class codes of parts that belong to the bus itself or to the picture the
/// firmware has set up.
pub mod class {
    pub const DISPLAY: u8 = 0x03;
    pub const BRIDGE: u8 = 0x06;
}
