//! NVM Express Base Specification 2.0: controller registers, commands,
//! completions. Numbers in names of constants are bit positions or values
//! from there.

use synordel_rt::Mapping;

/// The driver uses pages of this size for queues and transfers (CC.MPS = 0).
pub const PAGE: usize = 4096;

/// Offsets of the registers.
mod offset {
    pub const CAPABILITIES: usize = 0x00;
    pub const CONFIGURATION: usize = 0x14;
    pub const STATUS: usize = 0x1c;
    pub const ADMIN_QUEUE_SIZES: usize = 0x24;
    pub const ADMIN_SUBMISSION: usize = 0x28;
    pub const ADMIN_COMPLETION: usize = 0x30;
    pub const DOORBELLS: usize = 0x1000;
}

/// CC
mod configuration {
    pub const ENABLE: u32 = 1 << 0;
    pub const SHUTDOWN: u32 = 1 << 14;
    /// Entries of 2^6 and 2^4 bytes in submission and completion queues.
    pub const ENTRY_SIZES: u32 = 6 << 16 | 4 << 20;
}

/// CSTS
mod state {
    pub const READY: u32 = 1 << 0;
    pub const FATAL: u32 = 1 << 1;
    pub const SHUTDOWN: u32 = 3 << 2;
    pub const SHUTDOWN_COMPLETE: u32 = 2 << 2;
}

/// CAP
#[derive(Clone, Copy, Debug)]
pub struct Capabilities(u64);

impl Capabilities {
    /// Entries that an I/O queue may have.
    pub fn queue_entries(self) -> u32 {
        (self.0 as u32 & 0xffff) + 1
    }

    /// Longest time for starting or stopping, in milliseconds.
    pub fn ready_timeout(self) -> u64 {
        // 0 is not a time any controller keeps.
        (self.0 >> 24 & 0xff).max(1) * 500
    }

    fn doorbell_stride(self) -> usize {
        4 << (self.0 >> 32 & 0xf)
    }

    pub fn has_block_commands(self) -> bool {
        self.0 >> 37 & 1 != 0
    }

    pub fn has_small_pages(self) -> bool {
        self.0 >> 48 & 0xf == 0
    }
}

/// The registers of a controller.
pub struct Registers {
    mapping: Mapping,
    capabilities: Capabilities,
}

impl Registers {
    /// `None` if the BAR is too small to be one of a controller or the device
    /// does not answer.
    pub fn new(mapping: Mapping) -> Option<Registers> {
        if mapping.len() < offset::DOORBELLS + PAGE {
            return None;
        }
        let raw = mapping.register::<u64>(offset::CAPABILITIES).read();
        let registers = Registers {
            mapping,
            capabilities: Capabilities(raw),
        };
        // Two queue pairs of the largest stride end far behind one page.
        let last = offset::DOORBELLS + 4 * registers.capabilities.doorbell_stride();
        (raw != u64::MAX && last <= registers.mapping.len()).then_some(registers)
    }

    pub fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn read(&self, offset: usize) -> u32 {
        self.mapping.register::<u32>(offset).read()
    }

    fn write(&self, offset: usize, value: u32) {
        self.mapping.register::<u32>(offset).write(value);
    }

    /// Announces the end of a submission queue to the device.
    pub fn ring_submission(&self, queue: u16, tail: u16) {
        self.ring(2 * usize::from(queue), tail);
    }

    /// Tells the device up to where completions were read.
    pub fn ring_completion(&self, queue: u16, head: u16) {
        self.ring(2 * usize::from(queue) + 1, head);
    }

    fn ring(&self, index: usize, value: u16) {
        // Everything written to memory before has to be visible first.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let stride = self.capabilities.doorbell_stride();
        self.write(offset::DOORBELLS + index * stride, value.into());
    }

    pub fn disable(&self) {
        let value = self.read(offset::CONFIGURATION);
        self.write(offset::CONFIGURATION, value & !configuration::ENABLE);
    }

    pub fn is_enabled(&self) -> bool {
        self.read(offset::CONFIGURATION) & configuration::ENABLE != 0
    }

    /// Starts the controller with its admin queues of `entries` entries.
    pub fn enable(&self, entries: u16, submission: u64, completion: u64) {
        let sizes = u32::from(entries - 1);
        self.write(offset::ADMIN_QUEUE_SIZES, sizes << 16 | sizes);
        for (at, address) in [
            (offset::ADMIN_SUBMISSION, submission),
            (offset::ADMIN_COMPLETION, completion),
        ] {
            self.write(at, address as u32);
            self.write(at + 4, (address >> 32) as u32);
        }
        self.write(
            offset::CONFIGURATION,
            configuration::ENTRY_SIZES | configuration::ENABLE,
        );
    }

    /// Asks the controller to write everything down before the power goes.
    pub fn shut_down(&self) {
        let value = self.read(offset::CONFIGURATION);
        self.write(offset::CONFIGURATION, value | configuration::SHUTDOWN);
    }

    pub fn is_shut_down(&self) -> bool {
        self.read(offset::STATUS) & state::SHUTDOWN == state::SHUTDOWN_COMPLETE
    }

    /// The device is not there any more, or the bus service has switched it
    /// off already.
    pub fn is_gone(&self) -> bool {
        self.read(offset::STATUS) == u32::MAX
    }

    pub fn is_ready(&self) -> bool {
        self.read(offset::STATUS) & state::READY != 0
    }

    /// The controller has given up. A device that is gone reads as all ones,
    /// which includes this bit.
    pub fn is_fatal(&self) -> bool {
        self.read(offset::STATUS) & state::FATAL != 0
    }
}

pub mod admin {
    pub const CREATE_SUBMISSION_QUEUE: u8 = 0x01;
    pub const CREATE_COMPLETION_QUEUE: u8 = 0x05;
    pub const IDENTIFY: u8 = 0x06;
    pub const SET_FEATURES: u8 = 0x09;

    /// Values for `IDENTIFY`
    pub const NAMESPACE: u32 = 0;
    pub const CONTROLLER: u32 = 1;
    pub const ACTIVE_NAMESPACES: u32 = 2;

    /// Feature "number of queues"
    pub const QUEUE_COUNT: u32 = 7;
}

pub mod io {
    pub const FLUSH: u8 = 0x00;
    pub const WRITE: u8 = 0x01;
    pub const READ: u8 = 0x02;
}

/// A command without its number, which belongs to the queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Command {
    pub opcode: u8,
    pub namespace: u32,
    /// Contiguous memory of the device's view, or none.
    pub data: Option<(u64, u32)>,
    /// Command dwords 10 to 12.
    pub words: [u32; 3],
}

impl Command {
    /// Reading or writing `blocks` blocks (1 to 65536) from `lba`.
    pub fn transfer(opcode: u8, namespace: u32, lba: u64, blocks: u32, data: (u64, u32)) -> Self {
        Command {
            opcode,
            namespace,
            data: Some(data),
            words: [lba as u32, (lba >> 32) as u32, blocks - 1],
        }
    }

    /// The 64 bytes in the queue. `first` and `second` are the PRP entries.
    pub fn encode(&self, number: u16, first: u64, second: u64) -> [u32; 16] {
        let mut words = [0; 16];
        words[0] = u32::from(self.opcode) | u32::from(number) << 16;
        words[1] = self.namespace;
        words[6] = first as u32;
        words[7] = (first >> 32) as u32;
        words[8] = second as u32;
        words[9] = (second >> 32) as u32;
        words[10..13].copy_from_slice(&self.words);
        words
    }
}

/// Why the device refused or failed a command: status code type and code,
/// without the flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    code: u16,
    /// The device says that trying again is pointless.
    pub is_final: bool,
}

impl Status {
    /// From the upper half of dword 3 of a completion.
    pub fn result(field: u16) -> Result<(), Status> {
        let code = field >> 1 & 0x7ff;
        if code == 0 {
            return Ok(());
        }
        Err(Status {
            code,
            is_final: field >> 15 != 0,
        })
    }

    pub fn is_out_of_range(self) -> bool {
        self.code == 0x80
    }

    pub fn is_not_ready(self) -> bool {
        // Namespace not ready
        self.code == 0x82
    }

    pub fn number(self) -> u16 {
        self.code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let command = Command::transfer(io::WRITE, 1, 0x1_2345_6789, 8, (0x7000, 4096));
        let words = command.encode(0x1234, 0x1_0000_7000, 0x9000);
        assert_eq!(words[0], 0x1234_0001);
        assert_eq!(words[1], 1);
        assert_eq!(words[6..10], [0x7000, 1, 0x9000, 0]);
        assert_eq!(words[10..13], [0x2345_6789, 1, 7]);
        assert_eq!(words[13..], [0; 3]);
    }

    #[test]
    fn statuses() {
        assert_eq!(Status::result(1), Ok(()));
        let status = Status::result(0x80 << 1 | 1 << 15).unwrap_err();
        assert!(status.is_out_of_range() && status.is_final);
        let status = Status::result(0x82 << 1 | 1).unwrap_err();
        assert!(status.is_not_ready() && !status.is_final);
        // Same code in another type: something else
        assert!(!Status::result(0x180 << 1).unwrap_err().is_out_of_range());
    }

    #[test]
    fn capabilities() {
        let capabilities = Capabilities(1 << 37 | 2 << 32 | 15 << 24 | 0x7ff);
        assert_eq!(capabilities.queue_entries(), 2048);
        assert_eq!(capabilities.ready_timeout(), 7500);
        assert_eq!(capabilities.doorbell_stride(), 16);
        assert!(capabilities.has_block_commands() && capabilities.has_small_pages());
        assert_eq!(Capabilities(0).ready_timeout(), 500);
    }
}
