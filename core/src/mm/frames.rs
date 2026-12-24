//! Physical memory: a buddy allocator over 4 KiB frames.
//!
//! Free blocks are linked through their own first bytes; one byte per frame
//! records where a free block starts and how large it is.

use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::boot::{MemoryRegion, memory_kind};
use synordel_abi::{Error, Result};

use super::{PAGE, PAGE_SIZE, physical_to_virtual, round_down, round_up};
use crate::sync::SpinLock;

/// Largest block: 2^15 frames = 128 MiB.
const ORDERS: usize = 16;
const NONE: u64 = u64::MAX;
const FREE: u8 = 0x80;
/// Memory below this address is never handed out.
pub const LOW_MEMORY: u64 = 1 << 20;

#[repr(C)]
struct Links {
    next: u64,
    previous: u64,
}

struct Buddy {
    /// State of each frame up to `limit`.
    state: *mut u8,
    /// Number of frames covered by `state`.
    limit: u64,
    heads: [u64; ORDERS],
    free: u64,
    total: u64,
    /// Frames ring 3 cannot take, so that the kernel can always finish what
    /// it has begun.
    reserve: u64,
}

// SAFETY: the raw pointer refers to memory owned by the allocator.
unsafe impl Send for Buddy {}

/// Copies of `Buddy::free` and `Buddy::reserve` for a look without the lock.
static FREE_FRAMES: AtomicU64 = AtomicU64::new(0);
static RESERVE: AtomicU64 = AtomicU64::new(0);

static FRAMES: SpinLock<Buddy> = SpinLock::new(Buddy {
    state: core::ptr::null_mut(),
    limit: 0,
    heads: [NONE; ORDERS],
    free: 0,
    total: 0,
    reserve: 0,
});

/// Smallest order whose block holds `frames` frames.
pub fn order_for(frames: u64) -> usize {
    frames.max(1).next_power_of_two().trailing_zeros() as usize
}

impl Buddy {
    fn links(&self, frame: u64) -> *mut Links {
        physical_to_virtual(frame * PAGE).cast()
    }

    fn state_of(&self, frame: u64) -> u8 {
        debug_assert!(frame < self.limit);
        // SAFETY: the table covers all frames below `limit`.
        unsafe { *self.state.add(frame as usize) }
    }

    fn set_state(&mut self, frame: u64, value: u8) {
        // SAFETY: as above, and `&mut self` is exclusive.
        unsafe { *self.state.add(frame as usize) = value };
    }

    fn push(&mut self, frame: u64, order: usize) {
        let head = self.heads[order];
        // SAFETY: the block is free, its first bytes belong to the allocator.
        unsafe {
            self.links(frame).write(Links {
                next: head,
                previous: NONE,
            });
            if head != NONE {
                (*self.links(head)).previous = frame;
            }
        }
        self.heads[order] = frame;
        self.set_state(frame, FREE | order as u8);
    }

    fn unlink(&mut self, frame: u64, order: usize) {
        // SAFETY: the block is free and linked in the list of `order`.
        unsafe {
            let Links { next, previous } = self.links(frame).read();
            if previous == NONE {
                self.heads[order] = next;
            } else {
                (*self.links(previous)).next = next;
            }
            if next != NONE {
                (*self.links(next)).previous = previous;
            }
        }
        self.set_state(frame, 0);
    }

    fn allocate(&mut self, order: usize) -> Option<u64> {
        let mut found = (order..ORDERS).find(|&o| self.heads[o] != NONE)?;
        let frame = self.heads[found];
        self.unlink(frame, found);
        while found > order {
            found -= 1;
            self.push(frame + (1 << found), found);
        }
        self.free -= 1 << order;
        FREE_FRAMES.store(self.free, Ordering::Relaxed);
        Some(frame)
    }

    fn release(&mut self, mut frame: u64, mut order: usize) {
        debug_assert!(self.state_of(frame) & FREE == 0, "frame freed twice");
        self.free += 1 << order;
        FREE_FRAMES.store(self.free, Ordering::Relaxed);
        while order + 1 < ORDERS {
            let buddy = frame ^ (1 << order);
            if buddy + (1 << order) > self.limit || self.state_of(buddy) != FREE | order as u8 {
                break;
            }
            self.unlink(buddy, order);
            frame &= !(1 << order);
            order += 1;
        }
        self.push(frame, order);
    }

    /// Frees any run of frames as naturally aligned blocks.
    fn release_run(&mut self, mut frame: u64, end: u64) {
        while frame < end {
            let aligned = if frame == 0 {
                ORDERS - 1
            } else {
                frame.trailing_zeros() as usize
            };
            let fits = (end - frame).ilog2() as usize;
            let order = aligned.min(fits).min(ORDERS - 1);
            self.release(frame, order);
            frame += 1 << order;
        }
    }
}

/// Takes over the usable regions. Needs only the loader's physical map.
pub fn init(regions: &[MemoryRegion]) {
    let ram_end = regions
        .iter()
        .filter(|r| {
            matches!(
                r.kind,
                memory_kind::USABLE | memory_kind::LOADER_RECLAIMABLE
            )
        })
        .map(|r| r.base + r.size)
        .max()
        .expect("no usable memory");
    let limit = ram_end / PAGE;
    let table_size = round_up(limit, PAGE);
    let home = regions
        .iter()
        .filter(|r| r.kind == memory_kind::USABLE && r.base >= LOW_MEMORY)
        .find(|r| r.size >= table_size)
        .expect("no room for the frame table")
        .base;

    let mut frames = FRAMES.lock();
    frames.state = physical_to_virtual(home);
    frames.limit = limit;
    // SAFETY: usable memory that nobody has yet, mapped by the loader.
    unsafe { frames.state.write_bytes(0, table_size as usize) };
    for region in regions.iter().filter(|r| r.kind == memory_kind::USABLE) {
        // Low memory stays reserved for the start code of other processors.
        let start = round_up(region.base.max(LOW_MEMORY), PAGE) / PAGE;
        let end = round_down(region.base + region.size, PAGE) / PAGE;
        if region.base == home {
            frames.release_run(start + table_size / PAGE, end);
        } else {
            frames.release_run(start, end);
        }
    }
    frames.total = frames.free;
    frames.reserve = (frames.total / 32).min(16 * 256);
    RESERVE.store(frames.reserve, Ordering::Relaxed);
}

/// Hands over more memory, e.g. what the loader has left behind.
pub fn add_region(base: u64, size: u64) {
    let mut frames = FRAMES.lock();
    let start = round_up(base.max(LOW_MEMORY), PAGE) / PAGE;
    let end = round_down(base + size, PAGE) / PAGE;
    if start < end {
        frames.release_run(start, end);
        frames.total += end - start;
    }
}

/// Allocates `2^order` contiguous frames for the kernel.
pub fn allocate(order: usize) -> Option<u64> {
    if order >= ORDERS {
        return None;
    }
    FRAMES.lock().allocate(order).map(|f| f * PAGE)
}

/// Allocates one cleared frame for kernel structures.
pub fn allocate_zeroed() -> Option<u64> {
    let frame = allocate(0)?;
    // SAFETY: just allocated.
    unsafe { super::zero_frames(frame, 1) };
    Some(frame)
}

/// Allocates one frame for ring 3; fails while the kernel reserve would be
/// touched. The content is stale.
pub fn allocate_for_user() -> Result<u64> {
    let mut frames = FRAMES.lock();
    if frames.free <= frames.reserve {
        return Err(Error::NoMemory);
    }
    frames.allocate(0).map(|f| f * PAGE).ok_or(Error::NoMemory)
}

/// Contiguous memory for devices: the next larger block, with the unused
/// tail returned at once.
pub fn allocate_contiguous(count: u64) -> Result<u64> {
    let order = order_for(count);
    if order >= ORDERS {
        return Err(Error::NoMemory);
    }
    let mut frames = FRAMES.lock();
    if frames.free <= frames.reserve + count {
        return Err(Error::NoMemory);
    }
    let start = frames.allocate(order).ok_or(Error::NoMemory)?;
    frames.release_run(start + count, start + (1 << order));
    Ok(start * PAGE)
}

/// # Safety
/// The block came from [`allocate`] with the same order (or is one frame of a
/// run) and nothing refers to it any more.
pub unsafe fn free(physical: u64, order: usize) {
    FRAMES.lock().release(physical / PAGE, order);
}

/// # Safety
/// As [`free`], for the result of [`allocate_contiguous`].
pub unsafe fn free_contiguous(physical: u64, count: u64) {
    FRAMES
        .lock()
        .release_run(physical / PAGE, physical / PAGE + count);
}

/// Fails if half of the kernel reserve is gone. Then the kernel refuses to
/// build structures for ring 3 as well and keeps the rest for itself.
pub fn check_reserve() -> Result<()> {
    if FREE_FRAMES.load(Ordering::Relaxed) < RESERVE.load(Ordering::Relaxed) / 2 {
        return Err(Error::NoMemory);
    }
    Ok(())
}

pub struct Usage {
    pub total: u64,
    pub free: u64,
}

/// Bytes managed and free.
pub fn usage() -> Usage {
    let frames = FRAMES.lock();
    Usage {
        total: frames.total * PAGE,
        free: frames.free * PAGE,
    }
}

/// Walks all free lists and checks them against the state table; returns the
/// number of free frames found. For the self-test.
pub fn verify() -> core::result::Result<u64, &'static str> {
    let frames = FRAMES.lock();
    let mut sum = 0;
    for order in 0..ORDERS {
        let mut previous = NONE;
        let mut frame = frames.heads[order];
        while frame != NONE {
            if !frame.is_multiple_of(1 << order) {
                return Err("free block not aligned");
            }
            if frames.state_of(frame) != FREE | order as u8 {
                return Err("free block without state");
            }
            // SAFETY: linked blocks are free, their links are valid.
            let links = unsafe { frames.links(frame).read() };
            if links.previous != previous {
                return Err("broken free list");
            }
            sum += 1 << order;
            previous = frame;
            frame = links.next;
        }
    }
    if sum != frames.free {
        Err("free count wrong")
    } else {
        Ok(sum)
    }
}

const _: () = assert!(PAGE_SIZE == 4096);
