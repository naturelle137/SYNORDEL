//! Ranges of x86 I/O ports. Ring 3 has no I/O permission map; each access is
//! a system call, which is fast enough for the few legacy devices left.

use alloc::sync::Arc;

use synordel_abi::{Error, Result};

use super::Header;
use crate::arch::cpu;

pub struct IoPorts {
    pub header: Header,
    base: u16,
    count: u32,
}

impl IoPorts {
    pub fn new(base: u64, count: u64) -> Result<Arc<IoPorts>> {
        if count == 0 || base.checked_add(count).is_none_or(|end| end > 0x1_0000) {
            return Err(Error::Invalid);
        }
        Arc::try_new(IoPorts {
            header: Header::new(),
            base: base as u16,
            count: count as u32,
        })
        .map_err(|_| Error::NoMemory)
    }

    fn port(&self, offset: u64, width: u64) -> Result<u16> {
        if !matches!(width, 1 | 2 | 4)
            || offset
                .checked_add(width)
                .is_none_or(|end| end > u64::from(self.count))
        {
            return Err(Error::Invalid);
        }
        Ok(self.base + offset as u16)
    }

    pub fn read(&self, offset: u64, width: u64) -> Result<u64> {
        let port = self.port(offset, width)?;
        // SAFETY: whoever created the object had the authority for these
        // ports; the kernel's own state is not reachable through them except
        // for the debug console.
        Ok(unsafe {
            match width {
                1 => cpu::inb(port).into(),
                2 => cpu::inw(port).into(),
                _ => cpu::inl(port).into(),
            }
        })
    }

    pub fn write(&self, offset: u64, width: u64, value: u64) -> Result<()> {
        let port = self.port(offset, width)?;
        // SAFETY: as in `read`.
        unsafe {
            match width {
                1 => cpu::outb(port, value as u8),
                2 => cpu::outw(port, value as u16),
                _ => cpu::outl(port, value as u32),
            }
        }
        Ok(())
    }
}
