//! Device interrupts as objects.
//!
//! The handler only marks the interrupt as pending; the driver waits for
//! SIGNALED, acknowledges and then serves the device. An interrupt that
//! arrives while the previous one is not acknowledged yet is remembered, so
//! the order of the driver's steps cannot lose one.

use alloc::sync::Arc;

use synordel_abi::{Error, MsiInfo, Result, signals};

use super::Header;
use crate::arch::trap::{DEVICE_BASE, DEVICE_VECTORS};
use crate::arch::{ioapic, percpu};
use crate::sync::SpinLock;

/// `interrupt_create_gsi` flags.
const LEVEL: u32 = 1 << 0;
const ACTIVE_LOW: u32 = 1 << 1;

struct State {
    pending: bool,
    /// Another one arrived before the acknowledgement.
    again: bool,
    released: bool,
}

pub struct Interrupt {
    pub header: Header,
    cpu: usize,
    index: usize,
    /// Global system interrupt with its trigger mode; `None` for messages.
    line: Option<(u32, bool)>,
    state: SpinLock<State>,
}

/// Next processor and vector to try: spreads the load and keeps a freed
/// vector unused for a while.
static NEXT: SpinLock<(usize, usize)> = SpinLock::new((0, 0));

impl Interrupt {
    /// Finds a free vector and installs the object there.
    fn install(line: Option<(u32, bool)>) -> Result<Arc<Interrupt>> {
        let mut next = NEXT.lock();
        // Message addresses carry 8 bit destinations.
        let targets = || {
            percpu::all().filter(|c| c.apic_id.load(core::sync::atomic::Ordering::Relaxed) < 255)
        };
        let count = targets().count();
        for attempt in 0..count {
            let position = (next.0 + attempt) % count;
            let cpu = targets().nth(position).expect("position below count");
            let mut vectors = cpu.vectors.lock();
            for step in 0..DEVICE_VECTORS {
                let index = (next.1 + step) % DEVICE_VECTORS;
                if vectors[index].is_none() {
                    let interrupt = Arc::try_new(Interrupt {
                        header: Header::new(),
                        cpu: cpu.number(),
                        index,
                        line,
                        state: SpinLock::new(State {
                            pending: false,
                            again: false,
                            released: false,
                        }),
                    })
                    .map_err(|_| Error::NoMemory)?;
                    vectors[index] = Some(interrupt.clone());
                    *next = (position + 1, index + 1);
                    return Ok(interrupt);
                }
            }
        }
        Err(Error::Full)
    }

    fn destination(&self) -> (u32, u8) {
        let cpu = percpu::get(self.cpu).expect("vectors live on started processors");
        (
            cpu.apic_id.load(core::sync::atomic::Ordering::Relaxed),
            DEVICE_BASE + self.index as u8,
        )
    }

    pub fn new_message() -> Result<(Arc<Interrupt>, MsiInfo)> {
        let interrupt = Self::install(None)?;
        let (apic, vector) = interrupt.destination();
        let info = MsiInfo {
            address: 0xfee0_0000 | u64::from(apic) << 12,
            data: u32::from(vector),
            _reserved: 0,
        };
        Ok((interrupt, info))
    }

    pub fn new_line(gsi: u32, flags: u32) -> Result<Arc<Interrupt>> {
        if flags & !(LEVEL | ACTIVE_LOW) != 0 {
            return Err(Error::Invalid);
        }
        let level = flags & LEVEL != 0;
        let interrupt = Self::install(Some((gsi, level)))?;
        let (apic, vector) = interrupt.destination();
        if let Err(error) = ioapic::connect(gsi, apic, vector, level, flags & ACTIVE_LOW != 0) {
            interrupt.uninstall();
            return Err(error);
        }
        Ok(interrupt)
    }

    /// Interrupt handler, before the end-of-interrupt message.
    pub fn fire(&self) {
        {
            let mut state = self.state.lock();
            if state.released {
                return;
            }
            // A level stays asserted until the driver has served the device.
            if let Some((gsi, true)) = self.line {
                ioapic::set_masked(gsi, true);
            }
            if state.pending {
                state.again = true;
                return;
            }
            state.pending = true;
            self.header.signals.assign(0, signals::SIGNALED);
        }
        self.header.signals.notify();
    }

    /// Returns whether another one has arrived; the caller then announces the
    /// signals.
    #[must_use]
    pub fn acknowledge(&self) -> bool {
        {
            let mut state = self.state.lock();
            if state.released {
                return false;
            }
            let again = core::mem::take(&mut state.again);
            state.pending = again;
            if !again {
                self.header.signals.assign(signals::SIGNALED, 0);
            }
            if let Some((gsi, true)) = self.line {
                ioapic::set_masked(gsi, false);
            }
            again
        }
    }

    fn uninstall(&self) {
        let cpu = percpu::get(self.cpu).expect("vectors live on started processors");
        let slot = cpu.vectors.lock()[self.index].take();
        drop(slot);
    }

    /// The last capability is gone: silence the source, free the vector.
    pub fn release(&self) {
        self.state.lock().released = true;
        if let Some((gsi, _)) = self.line {
            ioapic::disconnect(gsi);
        }
        self.uninstall();
    }
}
