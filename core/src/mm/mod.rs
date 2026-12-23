//! Memory: physical frames, kernel heap, page tables, address spaces and the
//! memory objects mapped into them.

pub mod aspace;
pub mod frames;
pub mod heap;
pub mod memory;
pub mod paging;
pub mod stack;
pub mod tlb;

pub use synordel_abi::PAGE_SIZE;
use synordel_abi::boot::PHYSICAL_MAP_BASE;

pub const PAGE: u64 = PAGE_SIZE as u64;
pub const LARGE_PAGE: u64 = 2 << 20;

/// Kernel address of physical memory. Valid for RAM listed by the loader;
/// device registers have their own mappings.
#[inline(always)]
pub fn physical_to_virtual(physical: u64) -> *mut u8 {
    (PHYSICAL_MAP_BASE + physical) as *mut u8
}

pub const fn round_down(value: u64, to: u64) -> u64 {
    value & !(to - 1)
}

/// Saturates instead of wrapping; callers compare against real limits.
pub const fn round_up(value: u64, to: u64) -> u64 {
    match value.checked_add(to - 1) {
        Some(v) => v & !(to - 1),
        None => !(to - 1),
    }
}

/// Clears whole frames through the physical map.
///
/// # Safety
/// The frames must be RAM owned by the caller.
pub unsafe fn zero_frames(physical: u64, count: usize) {
    // SAFETY: promise of the caller; `rep stosb` is the fastest way on every
    // processor of the baseline.
    unsafe {
        core::arch::asm!("rep stosb",
            inout("rdi") physical_to_virtual(physical) => _,
            inout("rcx") count * PAGE_SIZE => _,
            in("al") 0u8,
            options(nostack, preserves_flags));
    }
}
