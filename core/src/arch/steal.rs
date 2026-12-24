//! Time during which the host ran something else on our virtual processor.
//!
//! KVM reports it in a small shared structure. Without the correction a
//! thread would pay with its slice or deadline budget for time it never had.

use core::cell::UnsafeCell;
use core::sync::atomic::{Ordering, fence};

use super::cpu;
use crate::mm::paging;

const MSR_STEAL_TIME: u32 = 0x4b56_4d03;
const FEATURE: u32 = 1 << 5;

/// `struct kvm_steal_time`, written by the host.
#[repr(C, align(64))]
struct Shared {
    steal: u64,
    version: u32,
    flags: u32,
    _reserved: [u32; 12],
}

pub struct StealClock(UnsafeCell<Shared>);

// SAFETY: written only by the host, read with a version check.
unsafe impl Sync for StealClock {}

impl StealClock {
    pub const fn new() -> Self {
        StealClock(UnsafeCell::new(Shared {
            steal: 0,
            version: 0,
            flags: 0,
            _reserved: [0; 12],
        }))
    }

    /// Hands the structure of the calling processor to the host.
    pub fn enable(&'static self) {
        let id = cpu::cpuid(0x4000_0000, 0);
        let kvm = cpu::is_virtual()
            && (id.ebx, id.ecx, id.edx) == (0x4b4d_564b, 0x564b_4d56, 0x0000_004d);
        if !kvm || cpu::cpuid(0x4000_0001, 0).eax & FEATURE == 0 {
            return;
        }
        let physical = paging::translate(paging::kernel_root(), self.0.get() as u64)
            .expect("kernel memory is mapped");
        // SAFETY: the register exists on KVM with this feature; the memory
        // is aligned, inside of one page and never freed.
        unsafe { cpu::wrmsr(MSR_STEAL_TIME, physical | 1) };
    }

    /// Nanoseconds stolen since the start; 0 where nobody reports them.
    #[inline]
    pub fn read(&self) -> u64 {
        let shared = self.0.get();
        loop {
            // SAFETY: valid memory; the host may write at any time, which the
            // odd or changed version reveals.
            unsafe {
                let version = (&raw const (*shared).version).read_volatile();
                fence(Ordering::Acquire);
                let steal = (&raw const (*shared).steal).read_volatile();
                fence(Ordering::Acquire);
                let after = (&raw const (*shared).version).read_volatile();
                if version == after && version & 1 == 0 {
                    return steal;
                }
            }
            cpu::pause();
        }
    }
}
