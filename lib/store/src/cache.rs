//! Bounded caches: tree pages by address, content chunks by hash.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::page::{Page, Ptr, Sum};
use crate::types::ContentHash;

struct Slot {
    addr: u64,
    sum: Sum,
    page: Rc<Page>,
    used: bool,
}

/// Second-chance (clock) cache of verified pages.
pub(crate) struct PageCache {
    index: BTreeMap<u64, usize>,
    slots: Vec<Slot>,
    hand: usize,
    capacity: usize,
}

impl PageCache {
    pub fn new(capacity: usize) -> Self {
        PageCache {
            index: BTreeMap::new(),
            slots: Vec::new(),
            hand: 0,
            capacity: capacity.max(16),
        }
    }

    pub fn get(&mut self, ptr: Ptr) -> Option<Rc<Page>> {
        let slot = &mut self.slots[*self.index.get(&ptr.addr)?];
        // The address may have been reused since.
        (slot.sum == ptr.sum).then(|| {
            slot.used = true;
            slot.page.clone()
        })
    }

    pub fn insert(&mut self, ptr: Ptr, page: Rc<Page>) {
        let slot = Slot {
            addr: ptr.addr,
            sum: ptr.sum,
            page,
            used: false,
        };
        if let Some(i) = self.index.get(&ptr.addr) {
            self.slots[*i] = slot;
        } else if self.slots.len() < self.capacity {
            self.index.insert(ptr.addr, self.slots.len());
            self.slots.push(slot);
        } else {
            while core::mem::take(&mut self.slots[self.hand].used) {
                self.hand = (self.hand + 1) % self.slots.len();
            }
            self.index.remove(&self.slots[self.hand].addr);
            self.index.insert(ptr.addr, self.hand);
            self.slots[self.hand] = slot;
            self.hand = (self.hand + 1) % self.slots.len();
        }
    }
}

/// Least-recently-used cache of verified chunks, bounded in bytes.
pub(crate) struct ChunkCache {
    chunks: BTreeMap<ContentHash, (Rc<[u8]>, u64)>,
    ages: BTreeMap<u64, ContentHash>,
    clock: u64,
    bytes: usize,
    capacity: usize,
}

impl ChunkCache {
    pub fn new(capacity: usize) -> Self {
        ChunkCache {
            chunks: BTreeMap::new(),
            ages: BTreeMap::new(),
            clock: 0,
            bytes: 0,
            capacity,
        }
    }

    pub fn get(&mut self, hash: &ContentHash) -> Option<Rc<[u8]>> {
        let (data, age) = self.chunks.get_mut(hash)?;
        self.clock += 1;
        self.ages.remove(age);
        self.ages.insert(self.clock, *hash);
        *age = self.clock;
        Some(data.clone())
    }

    pub fn insert(&mut self, hash: ContentHash, data: Rc<[u8]>) {
        if self.chunks.contains_key(&hash) {
            return;
        }
        self.clock += 1;
        self.bytes += data.len();
        self.ages.insert(self.clock, hash);
        self.chunks.insert(hash, (data, self.clock));
        // The newest chunk stays even if it is larger than the budget.
        while self.bytes > self.capacity && self.chunks.len() > 1 {
            let Some((_, oldest)) = self.ages.pop_first() else {
                break;
            };
            if let Some((data, _)) = self.chunks.remove(&oldest) {
                self.bytes -= data.len();
            }
        }
    }
}
