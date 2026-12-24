//! Memory: physical frames, kernel heap, page tables, address spaces and the
//! memory objects mapped into them.

pub mod aspace;
pub mod frames;
pub mod heap;
pub mod memory;
pub mod paging;
pub mod stack;
pub mod tlb;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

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

/// Entries a list keeps room for however empty it is. Lists that belong to an
/// object are bounded by the number of handles up to this.
const KEEP: usize = 16;

fn oversized(len: usize, capacity: usize) -> bool {
    capacity > KEEP && len <= capacity / 4
}

/// Gives back the room of a queue that has become much emptier. What once
/// filled it is not charged for it any more. Without memory it stays as it is.
pub fn compact_queue<T>(queue: &mut VecDeque<T>) {
    if oversized(queue.len(), queue.capacity()) {
        let mut smaller = VecDeque::new();
        if smaller
            .try_reserve_exact((queue.len() * 2).max(KEEP))
            .is_ok()
        {
            smaller.append(queue);
            *queue = smaller;
        }
    }
}

/// [`compact_queue`] for a list.
pub fn compact_list<T>(list: &mut Vec<T>) {
    if oversized(list.len(), list.capacity()) {
        let mut smaller = Vec::new();
        if smaller
            .try_reserve_exact((list.len() * 2).max(KEEP))
            .is_ok()
        {
            smaller.append(list);
            *list = smaller;
        }
    }
}
