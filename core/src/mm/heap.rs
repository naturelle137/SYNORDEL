//! Kernel heap: slabs per size class, larger requests directly from the
//! frame allocator. Locks keep interrupts off, so interrupt handlers may use
//! it; empty slabs are given back.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{PAGE, frames, physical_to_virtual};
use crate::sync::SpinLock;
use synordel_abi::boot::PHYSICAL_MAP_BASE;

const CLASSES: [usize; 14] = [
    16, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048,
];
const LARGEST: usize = CLASSES[CLASSES.len() - 1];

/// Block size of the slabs of a class, as frame order.
const fn slab_order(size: usize) -> usize {
    match size {
        0..=256 => 0,
        257..=768 => 2,
        _ => 3,
    }
}

/// At the start of every slab.
#[repr(C)]
struct Slab {
    /// Freed objects, linked through their first word.
    free: *mut u8,
    /// Objects never handed out start here.
    fresh: u32,
    used: u32,
    next: *mut Slab,
    previous: *mut Slab,
    linked: bool,
}

struct Class {
    size: usize,
    /// Slabs with at least one free object.
    partial: *mut Slab,
}

// SAFETY: the pointers refer to memory owned by the heap.
unsafe impl Send for Class {}

pub struct Heap {
    classes: [SpinLock<Class>; CLASSES.len()],
    /// Bytes taken from the frame allocator.
    held: AtomicU64,
}

#[global_allocator]
static HEAP: Heap = Heap {
    classes: {
        let mut classes = [const {
            SpinLock::new(Class {
                size: 0,
                partial: null_mut(),
            })
        }; CLASSES.len()];
        let mut i = 0;
        while i < CLASSES.len() {
            classes[i] = SpinLock::new(Class {
                size: CLASSES[i],
                partial: null_mut(),
            });
            i += 1;
        }
        classes
    },
    held: AtomicU64::new(0),
};

/// Bytes the kernel heap occupies.
pub fn held() -> u64 {
    HEAP.held.load(Ordering::Relaxed)
}

/// Objects start at a multiple of their size's largest power of two, so a
/// class can serve that alignment.
const fn alignment(size: usize) -> usize {
    1 << size.trailing_zeros()
}

const fn first_offset(size: usize) -> usize {
    let align = alignment(size);
    (size_of::<Slab>() + align - 1) & !(align - 1)
}

fn class_for(layout: Layout) -> Option<usize> {
    if layout.size() > LARGEST || layout.align() > LARGEST {
        return None;
    }
    CLASSES
        .iter()
        .position(|&s| s >= layout.size() && alignment(s) >= layout.align())
}

impl Class {
    fn slab_bytes(&self) -> usize {
        (PAGE as usize) << slab_order(self.size)
    }

    unsafe fn link(&mut self, slab: *mut Slab) {
        // SAFETY: `slab` is a live slab of this class that is not linked.
        unsafe {
            (*slab).next = self.partial;
            (*slab).previous = null_mut();
            (*slab).linked = true;
            if !self.partial.is_null() {
                (*self.partial).previous = slab;
            }
        }
        self.partial = slab;
    }

    unsafe fn unlink(&mut self, slab: *mut Slab) {
        // SAFETY: `slab` is linked in this class.
        unsafe {
            let (next, previous) = ((*slab).next, (*slab).previous);
            if previous.is_null() {
                self.partial = next;
            } else {
                (*previous).next = next;
            }
            if !next.is_null() {
                (*next).previous = previous;
            }
            (*slab).linked = false;
        }
    }

    fn allocate(&mut self, held: &AtomicU64) -> *mut u8 {
        if self.partial.is_null() {
            let order = slab_order(self.size);
            let Some(block) = frames::allocate(order) else {
                return null_mut();
            };
            held.fetch_add(PAGE << order, Ordering::Relaxed);
            let slab = physical_to_virtual(block).cast::<Slab>();
            // SAFETY: a fresh block, large enough and page aligned.
            unsafe {
                slab.write(Slab {
                    free: null_mut(),
                    fresh: first_offset(self.size) as u32,
                    used: 0,
                    next: null_mut(),
                    previous: null_mut(),
                    linked: false,
                });
                self.link(slab);
            }
        }
        let slab = self.partial;
        // SAFETY: slabs in the partial list are live and have a free object.
        unsafe {
            let object = if (*slab).free.is_null() {
                let object = slab.cast::<u8>().add((*slab).fresh as usize);
                (*slab).fresh += self.size as u32;
                object
            } else {
                let object = (*slab).free;
                (*slab).free = object.cast::<*mut u8>().read();
                object
            };
            (*slab).used += 1;
            if (*slab).free.is_null() && (*slab).fresh as usize + self.size > self.slab_bytes() {
                self.unlink(slab);
            }
            object
        }
    }

    unsafe fn release(&mut self, object: *mut u8, held: &AtomicU64) {
        let slab = (object as usize & !(self.slab_bytes() - 1)) as *mut Slab;
        // SAFETY: slabs are aligned to their size, so this is the header of
        // the slab the object came from.
        unsafe {
            object.cast::<*mut u8>().write((*slab).free);
            (*slab).free = object;
            (*slab).used -= 1;
            if !(*slab).linked {
                self.link(slab);
            }
            // Keep one empty slab against ping-pong at the boundary.
            let alone = (*slab).next.is_null() && (*slab).previous.is_null();
            if (*slab).used == 0 && !alone {
                self.unlink(slab);
                let order = slab_order(self.size);
                held.fetch_sub(PAGE << order, Ordering::Relaxed);
                frames::free(slab as u64 - PHYSICAL_MAP_BASE, order);
            }
        }
    }
}

// SAFETY: blocks are disjoint, sized and aligned as requested.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(class) = class_for(layout) {
            return self.classes[class].lock().allocate(&self.held);
        }
        // Blocks are aligned to their size.
        let order = frames::order_for((layout.size().max(layout.align()) as u64).div_ceil(PAGE));
        match frames::allocate(order) {
            Some(block) => {
                self.held.fetch_add(PAGE << order, Ordering::Relaxed);
                physical_to_virtual(block)
            }
            None => null_mut(),
        }
    }

    unsafe fn dealloc(&self, object: *mut u8, layout: Layout) {
        if let Some(class) = class_for(layout) {
            // SAFETY: the layout leads to the class that allocated it.
            unsafe { self.classes[class].lock().release(object, &self.held) };
            return;
        }
        let order = frames::order_for((layout.size().max(layout.align()) as u64).div_ceil(PAGE));
        self.held.fetch_sub(PAGE << order, Ordering::Relaxed);
        // SAFETY: allocated above with the same order.
        unsafe { frames::free(object as u64 - PHYSICAL_MAP_BASE, order) };
    }
}
