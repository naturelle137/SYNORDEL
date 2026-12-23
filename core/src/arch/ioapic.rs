//! I/O interrupt controllers for legacy lines. PCI devices use messages.

use alloc::vec::Vec;

use synordel_abi::{CacheMode, Error, Result};

use super::acpi::Platform;
use super::{cpu, trap};
use crate::mm::paging;
use crate::sync::SpinLock;

const MASKED: u32 = 1 << 16;
const LEVEL: u32 = 1 << 15;
const ACTIVE_LOW: u32 = 1 << 13;

struct Controller {
    registers: *mut u32,
    first: u32,
    /// Lines in use.
    lines: Vec<bool>,
}

// SAFETY: the registers are accessed only under the lock.
unsafe impl Send for Controller {}

static CONTROLLERS: SpinLock<Vec<Controller>> = SpinLock::new(Vec::new());

impl Controller {
    fn read(&mut self, index: u32) -> u32 {
        // SAFETY: select and window register of a controller named by ACPI.
        unsafe {
            self.registers.write_volatile(index);
            self.registers.byte_add(0x10).read_volatile()
        }
    }

    fn write(&mut self, index: u32, value: u32) {
        // SAFETY: as above.
        unsafe {
            self.registers.write_volatile(index);
            self.registers.byte_add(0x10).write_volatile(value);
        }
    }

    fn update(&mut self, line: u32, f: impl FnOnce(u32) -> u32) {
        let index = 0x10 + 2 * line;
        let value = self.read(index);
        self.write(index, f(value));
    }
}

/// Masks everything, including the two controllers of the PC/AT.
pub fn init(platform: &Platform) {
    // SAFETY: standard ports; after this they never deliver an interrupt.
    unsafe {
        for (port, value) in [
            (0x20, 0x11),
            (0xa0, 0x11),
            (0x21, trap::LEGACY_BASE),
            (0xa1, trap::LEGACY_BASE + 8),
            (0x21, 4),
            (0xa1, 2),
            (0x21, 1),
            (0xa1, 1),
            (0x21, 0xff),
            (0xa1, 0xff),
        ] {
            cpu::outb(port, value);
        }
    }
    let mut controllers = CONTROLLERS.lock();
    for &(address, first) in &platform.io_apics {
        let registers = paging::map_device(address, 0x20, CacheMode::Uncached).cast();
        let mut controller = Controller {
            registers,
            first,
            lines: Vec::new(),
        };
        let count = (controller.read(1) >> 16 & 0xff) + 1;
        controller.lines.resize(count as usize, false);
        for line in 0..count {
            controller.write(0x10 + 2 * line, MASKED);
        }
        controllers.push(controller);
    }
}

fn with<R>(gsi: u32, f: impl FnOnce(&mut Controller, u32) -> R) -> Result<R> {
    let mut controllers = CONTROLLERS.lock();
    let controller = controllers
        .iter_mut()
        .find(|c| gsi >= c.first && gsi - c.first < c.lines.len() as u32)
        .ok_or(Error::NotFound)?;
    let line = gsi - controller.first;
    Ok(f(controller, line))
}

/// Routes a line to a processor and unmasks it. Each line has one user.
pub fn connect(gsi: u32, apic: u32, vector: u8, level: bool, active_low: bool) -> Result<()> {
    with(gsi, |controller, line| {
        if core::mem::replace(&mut controller.lines[line as usize], true) {
            return Err(Error::Exists);
        }
        controller.write(0x11 + 2 * line, apic << 24);
        let value = u32::from(vector)
            | if level { LEVEL } else { 0 }
            | if active_low { ACTIVE_LOW } else { 0 };
        controller.write(0x10 + 2 * line, value);
        Ok(())
    })?
}

pub fn disconnect(gsi: u32) {
    let _ = with(gsi, |controller, line| {
        controller.write(0x10 + 2 * line, MASKED);
        controller.lines[line as usize] = false;
    });
}

pub fn set_masked(gsi: u32, masked: bool) {
    let _ = with(gsi, |controller, line| {
        controller.update(line, |v| if masked { v | MASKED } else { v & !MASKED });
    });
}
