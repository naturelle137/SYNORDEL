//! Extended processor state (x87, SSE, AVX) of threads.
//!
//! The kernel is built without floating point, so the registers keep the
//! state of the last ring 3 thread until another one runs.

use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use core::arch::asm;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::cpu;

/// x87 | SSE | AVX: exactly what x86-64-v3 programs use.
const STATE: u64 = 0b111;

static SIZE: AtomicUsize = AtomicUsize::new(0);
static OPTIMISED: AtomicBool = AtomicBool::new(false);

/// Enables the state components on the calling processor.
pub fn init() {
    // SAFETY: CR4.OSXSAVE is set by `init_control`; the baseline contains AVX.
    unsafe {
        asm!("xsetbv", in("ecx") 0, in("eax") STATE as u32, in("edx") 0,
             options(nostack, preserves_flags));
    }
    // EBX reports the size for what is enabled right now.
    SIZE.store(cpu::cpuid(0xd, 0).ebx as usize, Ordering::Relaxed);
    OPTIMISED.store(cpu::cpuid(0xd, 1).eax & 1 != 0, Ordering::Relaxed);
}

pub struct FpuState(NonNull<u8>);

// SAFETY: accessed only by the processor that runs or switches the thread.
unsafe impl Send for FpuState {}
// SAFETY: as above.
unsafe impl Sync for FpuState {}

impl FpuState {
    fn layout() -> Layout {
        Layout::from_size_align(SIZE.load(Ordering::Relaxed), 64).expect("valid size")
    }

    /// Initial state as after `fninit` with all exceptions masked.
    pub fn new() -> Option<Self> {
        // SAFETY: the size is not zero after `init`.
        let area = NonNull::new(unsafe { alloc_zeroed(Self::layout()) })?;
        // MXCSR is loaded even for components marked as "initial".
        // SAFETY: offset 24 of the legacy region, inside the allocation.
        unsafe { area.as_ptr().add(24).cast::<u32>().write(0x1f80) };
        Some(FpuState(area))
    }

    /// Saves the registers of the calling processor.
    #[inline]
    pub fn save(&self) {
        // SAFETY: the area is large enough for STATE and 64 byte aligned.
        unsafe {
            if OPTIMISED.load(Ordering::Relaxed) {
                asm!("xsaveopt64 [{}]", in(reg) self.0.as_ptr(),
                     in("eax") STATE as u32, in("edx") 0, options(nostack));
            } else {
                asm!("xsave64 [{}]", in(reg) self.0.as_ptr(),
                     in("eax") STATE as u32, in("edx") 0, options(nostack));
            }
        }
    }

    #[inline]
    pub fn restore(&self) {
        // SAFETY: the area holds a state written by `new` or `save`; ring 3
        // cannot reach it, so the header is always valid.
        unsafe {
            asm!("xrstor64 [{}]", in(reg) self.0.as_ptr(),
                 in("eax") STATE as u32, in("edx") 0, options(nostack));
        }
    }
}

impl Drop for FpuState {
    fn drop(&mut self) {
        // SAFETY: allocated with the same layout; `SIZE` never changes after
        // boot because all processors enable the same components.
        unsafe { dealloc(self.0.as_ptr(), Self::layout()) };
    }
}
