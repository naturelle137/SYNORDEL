//! One function in the hands of a driver.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_contracts::pci::{PciAddress, PciError, pci_function};
use synordel_rt::abi::{MsiInfo, PAGE_SIZE};
use synordel_rt::{Access, Interrupt, Lease, Memory, Rights, time, warn};

use crate::machine::Machine;
use crate::registers::*;

/// Vectors for one function: one for each processor and some more.
const INTERRUPTS: u32 = 72;
/// Memory of one function that its device can reach. This service pays for
/// it, so no driver may take everything.
const DMA_LIMIT: u64 = 64 << 20;

/// What the specification grants a function after a reset, and how long to
/// ask again before it counts as broken.
const RESET_TIME: Duration = Duration::from_millis(100);
const RESET_LIMIT: Duration = Duration::from_secs(1);
/// Outstanding reads and writes of a device that was told to stop.
const DRAIN_LIMIT: Duration = Duration::from_millis(100);
const DRAIN_STEP: Duration = Duration::from_millis(5);

const DATA: Rights = Rights(
    Rights::READ.0
        | Rights::WRITE.0
        | Rights::MAP.0
        | Rights::DUPLICATE.0
        | Rights::TRANSFER.0
        | Rights::INSPECT.0,
);

/// Configuration space of one function.
#[derive(Clone)]
pub struct Space {
    machine: Rc<dyn Machine>,
    address: PciAddress,
}

impl Space {
    pub fn new(machine: &Rc<dyn Machine>, address: PciAddress) -> Self {
        Space {
            machine: machine.clone(),
            address,
        }
    }

    pub fn read(&self, offset: u16, width: u8) -> u32 {
        self.machine.read(self.address, offset, width)
    }

    fn read_u16(&self, offset: u16) -> u16 {
        self.read(offset, 2) as u16
    }

    fn write_u16(&self, offset: u16, value: u16) {
        self.machine.write(self.address, offset, 2, value.into());
    }

    fn write_u32(&self, offset: u16, value: u32) {
        self.machine.write(self.address, offset, 4, value);
    }

    fn change(&self, offset: u16, clear: u16, set: u16) {
        let old = self.read_u16(offset);
        let new = old & !clear | set;
        if new != old {
            self.write_u16(offset, new);
        }
    }

    /// Offset of a capability. The list comes from the device, so it may be
    /// damaged.
    fn capability(&self, id: u8) -> Option<u16> {
        self.capabilities(id).next()
    }

    /// All capabilities of one kind.
    fn capabilities(&self, id: u8) -> impl Iterator<Item = u16> + '_ {
        let listed = self.read_u16(STATUS) & STATUS_CAPABILITIES != 0;
        let first = match listed {
            true => self.read(CAPABILITIES, 1) as u16 & 0xfc,
            false => 0,
        };
        // As many as fit; a circle ends here, too.
        let list = core::iter::successors(Some(first), |&at| {
            Some(u16::from(self.read_u16(at).to_le_bytes()[1]) & 0xfc)
        });
        list.take(48)
            .take_while(|&at| at >= 0x40)
            .filter(move |&at| self.read_u16(at).to_le_bytes()[0] == id)
    }

    /// The device may read and write memory. True at the start of this service
    /// means that somebody has left it at work.
    pub fn is_bus_master(&self) -> bool {
        self.read_u16(COMMAND) & command::BUS_MASTER != 0
    }

    /// No access to memory and no interrupts by the device from now on.
    pub fn quiet(&self) {
        self.change(COMMAND, command::BUS_MASTER, command::NO_LINE_INTERRUPT);
        if let Some(at) = self.capability(capability::MSI) {
            self.change(at + msi::CONTROL, msi::ENABLE, 0);
        }
        if let Some(at) = self.capability(capability::MSI_X) {
            self.change(at + msi_x::CONTROL, msi_x::ENABLE, 0);
        }
    }

    /// Finds the size of each BAR by writing ones to it. The registers do not
    /// answer meanwhile.
    fn measure_bars(&self) -> [Option<Bar>; 6] {
        let mut bars = [None; 6];
        let command = self.read_u16(COMMAND);
        self.write_u16(COMMAND, command & !(command::IO | command::MEMORY));
        let mut index = 0;
        while index < 6 {
            let at = BARS + 4 * index as u16;
            let low = self.read(at, 4);
            // I/O ports are not lent.
            if low & 1 != 0 {
                index += 1;
                continue;
            }
            let wide = low >> 1 & 3 == 2 && index < 5;
            let high = if wide { self.read(at + 4, 4) } else { 0 };
            self.write_u32(at, u32::MAX);
            let mut mask = u64::from(self.read(at, 4) & !0xf) | 0xffff_ffff << 32;
            self.write_u32(at, low);
            if wide {
                self.write_u32(at + 4, u32::MAX);
                mask = mask & 0xffff_ffff | u64::from(self.read(at + 4, 4)) << 32;
                self.write_u32(at + 4, high);
            }
            let address = u64::from(high) << 32 | u64::from(low & !0xf);
            // The lowest bit that can be changed is the size.
            if mask as u32 != 0 || wide && mask != 0 {
                let size = 1u64 << mask.trailing_zeros();
                if address == 0 {
                    warn!("BAR {index} has no address");
                } else {
                    bars[index] = Some(Bar { address, size });
                }
            }
            index += if wide { 2 } else { 1 };
        }
        self.write_u16(COMMAND, command);
        bars
    }

    /// Function level reset of a device that is quiet: afterwards it has
    /// forgotten all addresses. False if it has no such reset or does not come
    /// back.
    pub async fn reset(&self) -> bool {
        let Some(express) = self.capability(capability::PCI_EXPRESS) else {
            return false;
        };
        let capabilities = self.read(express + express::DEVICE_CAPABILITIES, 4);
        if capabilities & express::FUNCTION_RESET == 0 {
            return false;
        }
        let start = time::Instant::now();
        while self.read_u16(express + express::DEVICE_STATUS) & express::TRANSACTIONS_PENDING != 0
            && start.elapsed() < DRAIN_LIMIT
        {
            time::sleep(DRAIN_STEP).await;
        }
        // Everything the firmware has set up is lost by the reset.
        let words = [COMMAND, express + express::DEVICE_CONTROL_2];
        let words = words.map(|at| (at, self.read_u16(at)));
        let control = self.read_u16(express + express::DEVICE_CONTROL);
        let cache_line = self.read(0x0c, 1);
        let line = self.read(0x3c, 1);
        let bars: [u32; 6] = core::array::from_fn(|index| self.read(BARS + 4 * index as u16, 4));

        self.write_u16(
            express + express::DEVICE_CONTROL,
            control | express::START_RESET,
        );
        time::sleep(RESET_TIME).await;
        let start = time::Instant::now();
        while self.read_u16(VENDOR) == 0xffff {
            if start.elapsed() > RESET_LIMIT {
                warn!("a device does not answer after its reset");
                return false;
            }
            time::sleep(DRAIN_STEP).await;
        }

        for (index, bar) in bars.into_iter().enumerate() {
            self.write_u32(BARS + 4 * index as u16, bar);
        }
        self.machine.write(self.address, 0x0c, 1, cache_line);
        self.machine.write(self.address, 0x3c, 1, line);
        self.write_u16(express + express::DEVICE_CONTROL, control);
        for (at, value) in words.into_iter().rev() {
            self.write_u16(at, value);
        }
        true
    }
}

/// Range of device registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bar {
    address: u64,
    size: u64,
}

/// The function as long as one driver has it. What was handed out ends with
/// [`Loan::end`], except for DMA memory: that is ordinary memory, and clients
/// of the driver may still be using it.
pub struct Loan {
    machine: Rc<dyn Machine>,
    space: Space,
    bars: [Option<Bar>; 6],
    /// BARs that the driver has asked for.
    registers: [Option<(Memory, Lease)>; 6],
    interrupts: Vec<(Interrupt, Lease)>,
    dma: Vec<Memory>,
    dma_size: u64,
    used_dma: bool,
}

impl Loan {
    pub fn begin(machine: &Rc<dyn Machine>, address: PciAddress) -> Loan {
        let space = Space::new(machine, address);
        space.quiet();
        let bars = space.measure_bars();
        space.change(COMMAND, 0, command::MEMORY);
        Loan {
            machine: machine.clone(),
            space,
            bars,
            registers: [const { None }; 6],
            interrupts: Vec::new(),
            dma: Vec::new(),
            dma_size: 0,
            used_dma: false,
        }
    }

    pub fn map_bar(&mut self, index: u8) -> Result<pci_function::MapBarResult, PciError> {
        let index = usize::from(index);
        let bar = self.bars.get(index).copied().flatten();
        let bar = bar.ok_or(PciError::NoSuchBar)?;
        if self.registers[index].is_none() {
            if !bar.address.is_multiple_of(PAGE_SIZE as u64) {
                // Its page may hold registers of another function.
                warn!("BAR {index} does not begin with a page, it cannot be lent");
                return Err(PciError::Device);
            }
            let size = usize::try_from(bar.size).map_err(|_| PciError::NoMemory)?;
            let shared = self
                .machine
                .registers(bar.address, size)
                .and_then(|memory| memory.lease(DATA));
            self.registers[index] = Some(shared.map_err(|error| {
                warn!("BAR {index} at {:#x}: {error:?}", bar.address);
                PciError::Device
            })?);
        }
        let shared = self.registers[index].as_ref().ok_or(PciError::Device)?;
        let memory = shared.0.duplicate(DATA).map_err(|_| PciError::NoMemory)?;
        Ok(pci_function::MapBarResult {
            memory,
            size: bar.size,
        })
    }

    pub fn enable_bus_mastering(&mut self) {
        self.used_dma = true;
        self.space.change(COMMAND, 0, command::BUS_MASTER);
    }

    pub fn allocate_dma(&mut self, size: u64) -> Result<pci_function::AllocateDmaResult, PciError> {
        let size = size
            .checked_next_multiple_of(PAGE_SIZE as u64)
            .filter(|size| (1..=DMA_LIMIT - self.dma_size).contains(size))
            .ok_or(PciError::NoMemory)?;
        let (own, bus_address) = self
            .machine
            .create_dma(size as usize)
            .map_err(|_| PciError::NoMemory)?;
        let memory = own.duplicate(DATA).map_err(|_| PciError::NoMemory)?;
        self.dma.push(own);
        self.dma_size += size;
        Ok(pci_function::AllocateDmaResult {
            memory,
            bus_address,
        })
    }

    pub fn read_config(&self, offset: u16, width: u8) -> Result<u32, PciError> {
        let valid =
            matches!(width, 1 | 2 | 4) && offset < SPACE && offset.is_multiple_of(u16::from(width));
        if !valid {
            return Err(PciError::Device);
        }
        Ok(self.space.read(offset, width))
    }

    pub fn interrupts(&mut self, count: u32) -> Result<Vec<Interrupt>, PciError> {
        if !self.interrupts.is_empty() {
            return Err(PciError::InUse);
        }
        if count == 0 || count > INTERRUPTS {
            return Err(PciError::NoInterrupts);
        }
        let extended = self.space.capability(capability::MSI_X).filter(|at| {
            let size = self.space.read_u16(at + msi_x::CONTROL) & msi_x::SIZE;
            count <= u32::from(size) + 1
        });
        let simple = self.space.capability(capability::MSI);
        let (created, messages) = match (extended, simple) {
            (Some(at), _) => {
                let table = self.message_table(at)?;
                let (created, messages) = self.create_interrupts(count)?;
                self.write_message_table(at, &table, &messages);
                (created, messages)
            }
            (None, Some(_)) if count == 1 => self.create_interrupts(1)?,
            _ => return Err(PciError::NoInterrupts),
        };
        if let (None, Some(at), [message]) = (extended, simple, &messages[..]) {
            self.write_message(at, *message);
        }
        let mut handed_out = Vec::new();
        for interrupt in created {
            let (shared, lease) = interrupt
                .lease(Rights::ALL)
                .map_err(|_| PciError::NoMemory)?;
            handed_out.push(shared);
            self.interrupts.push((interrupt, lease));
        }
        Ok(handed_out)
    }

    fn create_interrupts(&self, count: u32) -> Result<(Vec<Interrupt>, Vec<MsiInfo>), PciError> {
        (0..count)
            .map(|_| self.machine.create_interrupt())
            .collect::<Result<_, synordel_rt::Error>>()
            .map_err(|_| PciError::NoMemory)
    }

    /// The registers with the MSI-X table; they are somewhere in a BAR.
    fn message_table(&self, at: u16) -> Result<Table, PciError> {
        let entries = usize::from(self.space.read_u16(at + msi_x::CONTROL) & msi_x::SIZE) + 1;
        let place = self.space.read(at + msi_x::TABLE, 4);
        let offset = u64::from(place & !7);
        let bar = self.bars.get((place & 7) as usize).copied().flatten();
        let length = (entries * msi_x::ENTRY) as u64;
        let bar = bar
            .filter(|bar| offset + length <= bar.size)
            .ok_or(PciError::Device)?;
        let start = bar.address + offset;
        let in_page = start % PAGE_SIZE as u64;
        let mapping = self
            .machine
            .registers(start - in_page, (in_page + length) as usize)
            .and_then(|memory| memory.map(Access::ReadWrite))
            .map_err(|_| PciError::Device)?;
        Ok(Table {
            mapping,
            start: in_page as usize,
            entries,
        })
    }

    fn write_message_table(&self, at: u16, table: &Table, messages: &[MsiInfo]) {
        // The device sends nothing while the table is incomplete.
        self.space
            .change(at + msi_x::CONTROL, 0, msi_x::ENABLE | msi_x::MASK_ALL);
        for index in 0..table.entries {
            let entry = table.start + index * msi_x::ENTRY;
            let word = |word: usize| table.mapping.register::<u32>(entry + word * 4);
            // Bit 0 of the last word masks the vector.
            word(3).write(1);
            if let Some(message) = messages.get(index) {
                word(0).write(message.address as u32);
                word(1).write((message.address >> 32) as u32);
                word(2).write(message.data);
                word(3).write(0);
            }
        }
        self.space.change(at + msi_x::CONTROL, msi_x::MASK_ALL, 0);
    }

    fn write_message(&self, at: u16, message: MsiInfo) {
        let space = &self.space;
        let control = space.read_u16(at + msi::CONTROL);
        space.write_u32(at + msi::ADDRESS, message.address as u32);
        let mut next = at + msi::ADDRESS + 4;
        if control & msi::WIDE_ADDRESS != 0 {
            space.write_u32(next, (message.address >> 32) as u32);
            next += 4;
        }
        space.write_u16(next, message.data as u16);
        if control & msi::MASKS != 0 {
            space.write_u32(next + 4, 0);
        }
        space.change(at + msi::CONTROL, msi::VECTORS_IN_USE, msi::ENABLE);
    }

    /// Resets a virtio device through its registers: it forgets every address
    /// and stops showing a picture of its driver. False for other devices and
    /// if it does not answer.
    async fn reset_virtio(&self) -> bool {
        if self.space.read_u16(VENDOR) != virtio::VENDOR_ID {
            return false;
        }
        let Some(at) = self
            .space
            .capabilities(capability::VENDOR_SPECIFIC)
            .find(|at| self.space.read(at + virtio::KIND, 1) == virtio::COMMON)
        else {
            return false;
        };
        let index = self.space.read(at + virtio::BAR, 1) as usize;
        let offset = u64::from(self.space.read(at + virtio::OFFSET, 4));
        let Some(bar) = self.bars.get(index).copied().flatten() else {
            return false;
        };
        if offset.saturating_add(virtio::STATUS + 1) > bar.size {
            return false;
        }
        let address = bar.address + offset + virtio::STATUS;
        let page = address - address % PAGE_SIZE as u64;
        let Ok(mapping) = self
            .machine
            .registers(page, PAGE_SIZE)
            .and_then(|memory| memory.map(Access::ReadWrite))
        else {
            return false;
        };
        let status = mapping.register::<u8>((address - page) as usize);
        status.write(0);
        let start = time::Instant::now();
        while status.read() != 0 {
            if start.elapsed() > RESET_LIMIT {
                warn!("a virtio device does not finish its reset");
                return false;
            }
            time::sleep(DRAIN_STEP).await;
        }
        true
    }

    /// Takes everything back and makes the device harmless. Returns memory
    /// the device may still have the addresses of: it must not be given back
    /// to the system before the next driver has reset the device.
    pub async fn end(mut self) -> Vec<Memory> {
        self.space.quiet();
        let registers = self.registers.iter().flatten().map(|(_, lease)| lease);
        let interrupts = self.interrupts.iter().map(|(_, lease)| lease);
        for lease in registers.chain(interrupts) {
            // Cannot fail for a lease of this domain.
            let _ = lease.revoke();
        }
        self.interrupts.clear();
        // Before a function reset: that would also reset the VGA part of a
        // `virtio-vga` and with it the framebuffer of the firmware, which has
        // to take over.
        if self.reset_virtio().await {
            return Vec::new();
        }
        if !self.used_dma || self.space.reset().await {
            return Vec::new();
        }
        self.dma
    }
}

struct Table {
    mapping: synordel_rt::Mapping,
    start: usize,
    entries: usize,
}
