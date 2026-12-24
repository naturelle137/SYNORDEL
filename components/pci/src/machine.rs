//! Access to the hardware.

use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry;
use core::cell::RefCell;

use synordel_contracts::pci::PciAddress;
use synordel_rt::abi::{CacheMode, MsiInfo};
use synordel_rt::{Access, Authority, Error, Interrupt, Mapping, Memory, Result, Startup, error};

use crate::registers::SPACE;

/// What this service needs from the machine.
pub trait Machine {
    /// First and last bus of configuration space.
    fn buses(&self) -> (u8, u8);
    /// `width` is 1, 2 or 4 and `offset` a multiple of it. What does not exist
    /// reads as ones.
    fn read(&self, address: PciAddress, offset: u16, width: u8) -> u32;
    fn write(&self, address: PciAddress, offset: u16, width: u8, value: u32);
    /// Device registers at a physical address.
    fn registers(&self, address: u64, size: usize) -> Result<Memory>;
    fn create_interrupt(&self) -> Result<(Interrupt, MsiInfo)>;
    fn create_dma(&self, size: usize) -> Result<(Memory, u64)>;
}

const BUS: usize = 1 << 20;

/// The memory-mapped configuration space of segment 0.
pub struct Ecam {
    authority: Authority,
    /// Address of bus 0, also if the first bus is another one.
    base: u64,
    buses: (u8, u8),
    mapped: RefCell<BTreeMap<u8, Mapping>>,
}

impl Ecam {
    /// Uses the grants `hardware` (authority) and `boot` (boot information).
    pub fn from_grants(startup: &Startup) -> Result<Ecam> {
        let number = |name| startup.number::<u64>(name).ok_or(Error::NotFound);
        let bus = |name| startup.number::<u8>(name).ok_or(Error::NotFound);
        let base = number("boot.pcie_base")?;
        if base == 0 {
            // No table of the firmware describes it.
            return Err(Error::Unsupported);
        }
        Ok(Ecam {
            authority: startup.take("hardware").map_err(|_| Error::Denied)?,
            base,
            buses: (bus("boot.pcie_first_bus")?, bus("boot.pcie_last_bus")?),
            mapped: RefCell::default(),
        })
    }

    fn map(&self, bus: u8) -> Result<Mapping> {
        if !(self.buses.0..=self.buses.1).contains(&bus) {
            return Err(Error::NotFound);
        }
        let base = self.base + u64::from(bus) * BUS as u64;
        self.registers(base, BUS)?
            .map_range(0, BUS, Access::ReadWrite)
    }

    /// Runs `access` with the registers of a bus and the offset in them;
    /// `None` if there are none.
    fn with<T>(
        &self,
        address: PciAddress,
        offset: u16,
        width: u8,
        access: impl FnOnce(&Mapping, usize) -> T,
    ) -> Option<T> {
        let valid = address.device < 32
            && address.function < 8
            && offset < SPACE
            && offset.is_multiple_of(u16::from(width));
        if !valid {
            return None;
        }
        let mut mapped = self.mapped.borrow_mut();
        let space = match mapped.entry(address.bus) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                self.map(address.bus)
                    .inspect_err(|e| error!("bus {} cannot be mapped: {e:?}", address.bus))
                    .ok()?,
            ),
        };
        let at = usize::from(address.device) << 15
            | usize::from(address.function) << 12
            | usize::from(offset);
        Some(access(space, at))
    }
}

impl Machine for Ecam {
    fn buses(&self) -> (u8, u8) {
        self.buses
    }

    fn read(&self, address: PciAddress, offset: u16, width: u8) -> u32 {
        self.with(address, offset, width, |space, at| match width {
            1 => space.register::<u8>(at).read().into(),
            2 => space.register::<u16>(at).read().into(),
            _ => space.register::<u32>(at).read(),
        })
        .unwrap_or(u32::MAX)
    }

    fn write(&self, address: PciAddress, offset: u16, width: u8, value: u32) {
        self.with(address, offset, width, |space, at| match width {
            1 => space.register::<u8>(at).write(value as u8),
            2 => space.register::<u16>(at).write(value as u16),
            _ => space.register::<u32>(at).write(value),
        });
    }

    fn registers(&self, address: u64, size: usize) -> Result<Memory> {
        Memory::create_physical(&self.authority, address, size, CacheMode::Uncached)
    }

    fn create_interrupt(&self) -> Result<(Interrupt, MsiInfo)> {
        Interrupt::create_msi(&self.authority)
    }

    fn create_dma(&self, size: usize) -> Result<(Memory, u64)> {
        Memory::create_dma(&self.authority, size)
    }
}
