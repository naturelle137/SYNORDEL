//! Registers of the controller (High Definition Audio 1.0a, chapter 3).

pub const GCAP: usize = 0x00;
pub const GCTL: usize = 0x08;
pub const GCTL_RUN: u32 = 1;
pub const STATESTS: usize = 0x0e;
pub const INTCTL: usize = 0x20;
pub const INTCTL_GLOBAL: u32 = 1 << 31;

pub const CORBLBASE: usize = 0x40;
pub const CORBUBASE: usize = 0x44;
pub const CORBWP: usize = 0x48;
pub const CORBRP: usize = 0x4a;
pub const CORBRP_RESET: u16 = 1 << 15;
pub const CORBCTL: usize = 0x4c;
pub const CORBSIZE: usize = 0x4e;
pub const RIRBLBASE: usize = 0x50;
pub const RIRBUBASE: usize = 0x54;
pub const RIRBWP: usize = 0x58;
pub const RIRBWP_RESET: u16 = 1 << 15;
pub const RINTCNT: usize = 0x5a;
pub const RIRBCTL: usize = 0x5c;
pub const RIRBSTS: usize = 0x5d;
pub const RIRBSIZE: usize = 0x5e;
/// Ring runs.
pub const RUN: u8 = 1 << 1;
/// The response ring sets its status after `RINTCNT` answers. Without this the
/// status stays clear and some controllers, QEMU's among them, wait for ever.
/// No interrupt arrives, because `INTCTL` does not let it through.
pub const RIRB_STATUS: u8 = 1;
/// Status bits of the response ring; written back to clear them.
pub const RIRBSTS_ALL: u8 = 0b101;
/// 256 entries, in both size registers.
pub const SIZE_256: u8 = 2;

/// First stream descriptor; input streams come first.
pub const STREAMS: usize = 0x80;
pub const STREAM: usize = 0x20;
pub const SD_CTL: usize = 0x00;
/// Third byte of the control register: stream number.
pub const SD_CTL_TAG: usize = 0x02;
pub const SD_STS: usize = 0x03;
pub const SD_LPIB: usize = 0x04;
pub const SD_CBL: usize = 0x08;
pub const SD_LVI: usize = 0x0c;
pub const SD_FMT: usize = 0x12;
pub const SD_BDPL: usize = 0x18;
pub const SD_BDPU: usize = 0x1c;
pub const SD_RESET: u8 = 1;
pub const SD_RUN: u8 = 1 << 1;
/// Interrupt when a buffer with the flag is done.
pub const SD_IOCE: u8 = 1 << 2;
pub const SD_STS_ALL: u8 = 0b1_1100;

/// 48 kHz, 16 bit, two channels.
pub const FORMAT: u16 = 0x0011;
