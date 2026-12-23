//! Global allocator: size classes for blocks up to 64 KiB, whole mappings
//! above, which return to the kernel as soon as they are freed.
//!
//! All memory is committed when it is requested: running out of memory is an
//! allocation error, never a fault at some later write. To keep idle
//! components small, the arenas behind the classes grow with the heap.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

use synordel_sys::abi::{PAGE_SIZE, memory_flags};
use synordel_sys::lock::Lock;
use synordel_sys::{Handle, Memory, Result, local, raw};

/// Source of zeroed memory in whole pages.
///
/// # Safety
/// `map` returns memory nobody else uses, zeroed and page-aligned, or null.
pub unsafe trait Pages {
    fn map(&self, len: usize) -> *mut u8;

    /// # Safety
    /// The range must come from one call of `map` and not be used any more.
    unsafe fn unmap(&self, address: *mut u8, len: usize);
}

/// Memory objects of the own domain.
#[derive(Debug)]
pub struct KernelPages;

// SAFETY: every mapping has its own new memory object. The object lives as
// long as the mapping, so the handle can be closed at once.
unsafe impl Pages for KernelPages {
    fn map(&self, len: usize) -> *mut u8 {
        let map = || -> Result<u64> {
            let memory = Memory::from(Handle::from_raw(raw::memory_create(
                len as u64,
                memory_flags::COMMIT,
            )?));
            let access = memory_flags::READ | memory_flags::WRITE;
            raw::memory_map(local::domain(), memory.raw(), 0, len as u64, 0, access)
        };
        map().map_or(null_mut(), |address| address as *mut u8)
    }

    unsafe fn unmap(&self, address: *mut u8, len: usize) {
        // SAFETY: the caller has given up the range.
        let _ = unsafe { raw::memory_unmap(local::domain(), address as u64, len as u64) };
    }
}

/// Bounds of the size of one arena.
const SMALLEST_ARENA: usize = 64 * 1024;
const LARGEST_ARENA: usize = 1024 * 1024;
/// Spans above this size are mapped on their own, so little is left over at
/// the end of an arena.
const LARGEST_ARENA_SPAN: usize = 16 * 1024;

/// Steps of 1.5 and 1.33 keep the waste below a third.
const CLASSES: [usize; 24] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192,
    12288, 16384, 24576, 32768, 49152, 65536,
];

/// Free block; the link lives in the block itself.
struct Free {
    next: *mut Free,
}

struct Class {
    free: *mut Free,
    /// Part of the current span that was never handed out.
    unused: usize,
    end: usize,
}

struct Arena {
    unused: usize,
    end: usize,
    /// Size of all arenas so far.
    total: usize,
}

/// Memory taken for one class at a time: a page of small blocks, four of
/// medium ones, one large block.
fn span_of(size: usize) -> usize {
    if size <= 512 {
        PAGE_SIZE
    } else {
        (size * 4).min(LARGEST_ARENA_SPAN.max(size))
    }
}

// SAFETY: the pointers refer to memory owned by the heap and are only used
// under its locks.
unsafe impl Send for Class {}

#[derive(Debug)]
pub struct Heap<P> {
    classes: [Lock<Class>; CLASSES.len()],
    arena: Lock<Arena>,
    pages: P,
}

/// Smallest class whose blocks fit and are aligned. Spans start at pages, so
/// a block is aligned to `align` if its class is a multiple of it.
fn class_of(layout: Layout) -> Option<usize> {
    CLASSES
        .iter()
        .position(|&size| size >= layout.size() && size.is_multiple_of(layout.align()))
}

impl<P: Pages> Heap<P> {
    pub const fn new(pages: P) -> Heap<P> {
        Heap {
            classes: [const {
                Lock::new(Class {
                    free: null_mut(),
                    unused: 0,
                    end: 0,
                })
            }; CLASSES.len()],
            arena: Lock::new(Arena {
                unused: 0,
                end: 0,
                total: 0,
            }),
            pages,
        }
    }

    /// Returns a block and whether it is known to be zero.
    fn allocate(&self, layout: Layout) -> (*mut u8, bool) {
        let Some(index) = class_of(layout) else {
            if layout.align() > PAGE_SIZE {
                return (null_mut(), false);
            }
            return match layout.size().checked_next_multiple_of(PAGE_SIZE) {
                Some(len) => (self.pages.map(len), true),
                None => (null_mut(), false),
            };
        };
        let size = CLASSES[index];
        let mut class = self.classes[index].lock();
        if !class.free.is_null() {
            let block = class.free;
            // SAFETY: blocks in the list are free, so their link is intact.
            class.free = unsafe { (*block).next };
            return (block.cast(), false);
        }
        if class.unused == class.end {
            let span = span_of(size);
            let Some(start) = self.span(span) else {
                return (null_mut(), false);
            };
            class.unused = start;
            // Not every size divides its span.
            class.end = start + span / size * size;
        }
        let block = class.unused as *mut u8;
        class.unused += size;
        (block, true)
    }

    fn span(&self, len: usize) -> Option<usize> {
        let map = |len| match self.pages.map(len) {
            address if address.is_null() => None,
            address => Some(address as usize),
        };
        let len = len.next_multiple_of(PAGE_SIZE);
        if len > LARGEST_ARENA_SPAN {
            return map(len);
        }
        let mut arena = self.arena.lock();
        if arena.end - arena.unused < len {
            let size = (arena.total / 4)
                .next_multiple_of(PAGE_SIZE)
                .clamp(SMALLEST_ARENA, LARGEST_ARENA);
            arena.unused = map(size)?;
            arena.end = arena.unused + size;
            arena.total += size;
        }
        let start = arena.unused;
        arena.unused += len;
        Some(start)
    }
}

// SAFETY: blocks of a class are disjoint and handed out once until freed;
// large blocks are mappings of their own.
unsafe impl<P: Pages> GlobalAlloc for Heap<P> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.allocate(layout).0
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let (block, zeroed) = self.allocate(layout);
        if !block.is_null() && !zeroed {
            // SAFETY: the block has at least this size.
            unsafe { block.write_bytes(0, layout.size()) };
        }
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let Some(index) = class_of(layout) else {
            // SAFETY: a large block is exactly one mapping of this size.
            unsafe {
                self.pages
                    .unmap(block, layout.size().next_multiple_of(PAGE_SIZE));
            }
            return;
        };
        let mut class = self.classes[index].lock();
        let block = block.cast::<Free>();
        // SAFETY: the block is ours again, large and aligned enough for a link.
        unsafe { block.write(Free { next: class.free }) };
        class.free = block;
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: `size` is not zero and does not overflow, as the caller
        // guarantees.
        let new_layout = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        let stays = match (class_of(layout), class_of(new_layout)) {
            (Some(old), Some(new)) => old == new,
            (None, None) => {
                layout.size().next_multiple_of(PAGE_SIZE) == size.next_multiple_of(PAGE_SIZE)
            }
            _ => false,
        };
        if stays {
            return block;
        }
        let (new_block, _) = self.allocate(new_layout);
        if !new_block.is_null() {
            // SAFETY: both blocks hold at least the smaller size and are
            // disjoint; the old one is not used afterwards.
            unsafe {
                new_block.copy_from_nonoverlapping(block, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        new_block
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::System;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::vec::Vec;

    use super::*;

    #[derive(Default)]
    struct TestPages {
        mapped: AtomicUsize,
    }

    // SAFETY: page-aligned, zeroed memory from the system allocator.
    unsafe impl Pages for TestPages {
        fn map(&self, len: usize) -> *mut u8 {
            assert!(len.is_multiple_of(PAGE_SIZE) && len > 0);
            self.mapped.fetch_add(len, Ordering::Relaxed);
            // SAFETY: size above zero, valid alignment.
            unsafe { System.alloc_zeroed(Layout::from_size_align(len, PAGE_SIZE).unwrap()) }
        }

        unsafe fn unmap(&self, address: *mut u8, len: usize) {
            self.mapped.fetch_sub(len, Ordering::Relaxed);
            // SAFETY: as allocated in `map`.
            unsafe { System.dealloc(address, Layout::from_size_align(len, PAGE_SIZE).unwrap()) }
        }
    }

    fn random(seed: &mut u64) -> usize {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed as usize
    }

    /// Allocates, resizes and frees at random; every block carries a pattern
    /// that would be destroyed by an overlap.
    fn torture(heap: &Heap<TestPages>, mut seed: u64) {
        let fill = |block: *mut u8, size: usize, tag: u8| {
            // SAFETY: inside a block of this size.
            unsafe { block.write_bytes(tag, size) }
        };
        let check = |block: *mut u8, size: usize, tag: u8| {
            // SAFETY: as above.
            let bytes = unsafe { core::slice::from_raw_parts(block, size) };
            assert!(bytes.iter().all(|&byte| byte == tag), "block overwritten");
        };
        let mut blocks: Vec<(*mut u8, Layout, u8)> = Vec::new();
        for step in 0..20_000 {
            let tag = step as u8;
            let scale = random(&mut seed) % 18;
            let size = random(&mut seed) % (1 << scale) + 1;
            match random(&mut seed) % 4 {
                0 | 1 => {
                    let align = 1 << (random(&mut seed) % 13);
                    let layout = Layout::from_size_align(size, align).unwrap();
                    let zeroed = random(&mut seed).is_multiple_of(2);
                    // SAFETY: size above zero.
                    let block = unsafe {
                        if zeroed {
                            heap.alloc_zeroed(layout)
                        } else {
                            heap.alloc(layout)
                        }
                    };
                    assert!(!block.is_null() && (block as usize).is_multiple_of(align));
                    if zeroed {
                        check(block, size, 0);
                    }
                    fill(block, size, tag);
                    blocks.push((block, layout, tag));
                }
                choice => {
                    if blocks.is_empty() {
                        continue;
                    }
                    let index = random(&mut seed) % blocks.len();
                    let (block, layout, tag) = blocks.swap_remove(index);
                    check(block, layout.size(), tag);
                    if choice == 2 {
                        // SAFETY: allocated above, removed from the table.
                        unsafe { heap.dealloc(block, layout) };
                    } else {
                        // SAFETY: as above.
                        let block = unsafe { heap.realloc(block, layout, size) };
                        check(block, layout.size().min(size), tag);
                        fill(block, size, tag);
                        let layout = Layout::from_size_align(size, layout.align()).unwrap();
                        blocks.push((block, layout, tag));
                    }
                }
            }
        }
        for (block, layout, tag) in blocks {
            check(block, layout.size(), tag);
            // SAFETY: allocated above, freed once.
            unsafe { heap.dealloc(block, layout) };
        }
    }

    #[test]
    fn blocks_never_overlap_and_large_ones_return() {
        let heap = Heap::new(TestPages::default());
        torture(&heap, 0x9e37_79b9_7f4a_7c15);
        let kept = heap.pages.mapped.load(Ordering::Relaxed);
        let layout = Layout::from_size_align(5 << 20, 16).unwrap();
        // SAFETY: size above zero, freed with the same layout.
        unsafe { heap.dealloc(heap.alloc(layout), layout) };
        assert_eq!(heap.pages.mapped.load(Ordering::Relaxed), kept);
        // The same sequence again finds enough freed blocks.
        torture(&heap, 0x9e37_79b9_7f4a_7c15);
        assert_eq!(heap.pages.mapped.load(Ordering::Relaxed), kept);
    }

    #[test]
    fn small_components_stay_small() {
        let heap = Heap::new(TestPages::default());
        for size in CLASSES.into_iter().filter(|size| *size <= 512) {
            let layout = Layout::from_size_align(size, 16).unwrap();
            // SAFETY: size above zero.
            assert!(!unsafe { heap.alloc(layout) }.is_null());
        }
        assert_eq!(heap.pages.mapped.load(Ordering::Relaxed), SMALLEST_ARENA);
    }

    #[test]
    fn threads_share_the_heap() {
        let heap = Heap::new(TestPages::default());
        std::thread::scope(|scope| {
            let threads: Vec<_> = (1..5)
                .map(|seed| {
                    scope.spawn({
                        let heap = &heap;
                        move || torture(heap, seed * 0x1234_5678_9abc)
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
        });
    }

    #[test]
    fn impossible_requests_fail_cleanly() {
        let heap = Heap::new(TestPages::default());
        let layout = Layout::from_size_align(8192, 8192 * 16).unwrap();
        // SAFETY: size above zero.
        assert!(unsafe { heap.alloc(layout) }.is_null());
    }
}
