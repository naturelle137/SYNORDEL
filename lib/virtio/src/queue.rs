//! One split virtqueue (virtio 1.2, 2.7).

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use synordel_rt::Mapping;

const DESCRIPTOR: usize = 16;
const NEXT: u16 = 1;
const WRITE: u16 = 2;

/// One part of a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    /// Address for the device.
    pub address: u64,
    pub length: u32,
    /// The device writes it; otherwise it reads it. All written parts come
    /// after the read ones.
    pub device_writes: bool,
}

/// A chain the device is done with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Used {
    /// As returned by [`Queue::submit`].
    pub chain: u16,
    /// Bytes the device has written.
    pub written: u32,
}

pub struct Queue {
    number: u16,
    size: u16,
    memory: Mapping,
    bus: u64,
    free: Vec<u16>,
    /// For each descriptor the next one of its chain, and for heads that are
    /// with the device `true`.
    next: Vec<Option<u16>>,
    busy: Vec<bool>,
    available: u16,
    seen: u16,
}

impl Queue {
    const fn available_at(size: u16) -> usize {
        size as usize * DESCRIPTOR
    }

    const fn used_at(size: u16) -> usize {
        (Self::available_at(size) + 6 + 2 * size as usize).next_multiple_of(4)
    }

    /// Memory for a queue with `size` entries.
    pub const fn bytes(size: u16) -> usize {
        Self::used_at(size) + 6 + 8 * size as usize
    }

    /// `memory` is zeroed, at least [`Queue::bytes`] long and lies at `bus`
    /// for the device; `size` is a power of two.
    pub fn new(number: u16, size: u16, memory: Mapping, bus: u64) -> Queue {
        assert!(size.is_power_of_two() && memory.len() >= Self::bytes(size));
        Queue {
            number,
            size,
            memory,
            bus,
            free: (0..size).rev().collect(),
            next: alloc::vec![None; size.into()],
            busy: alloc::vec![false; size.into()],
            available: 0,
            seen: 0,
        }
    }

    pub fn number(&self) -> u16 {
        self.number
    }

    pub fn size(&self) -> u16 {
        self.size
    }

    pub fn descriptors_address(&self) -> u64 {
        self.bus
    }

    pub fn available_address(&self) -> u64 {
        self.bus + Self::available_at(self.size) as u64
    }

    pub fn used_address(&self) -> u64 {
        self.bus + Self::used_at(self.size) as u64
    }

    /// Hands a chain to the device; `None` if there are not enough free
    /// descriptors. The device is told by [`crate::Transport::notify`].
    pub fn submit(&mut self, chain: &[Buffer]) -> Option<u16> {
        if chain.is_empty() || chain.len() > self.free.len() {
            return None;
        }
        let taken = self.free.split_off(self.free.len() - chain.len());
        for (place, buffer) in chain.iter().enumerate() {
            let index = taken[place];
            let next = taken.get(place + 1).copied();
            let mut flags = if buffer.device_writes { WRITE } else { 0 };
            if next.is_some() {
                flags |= NEXT;
            }
            let at = usize::from(index) * DESCRIPTOR;
            self.memory.register::<u64>(at).write(buffer.address);
            self.memory.register::<u32>(at + 8).write(buffer.length);
            self.memory.register::<u16>(at + 12).write(flags);
            self.memory
                .register::<u16>(at + 14)
                .write(next.unwrap_or(0));
            self.next[usize::from(index)] = next;
        }
        let head = taken[0];
        self.busy[usize::from(head)] = true;
        let ring = Self::available_at(self.size);
        let slot = usize::from(self.available % self.size);
        self.memory
            .register::<u16>(ring + 4 + 2 * slot)
            .write(head);
        // The device must see the descriptors before it sees the entry.
        fence(Ordering::SeqCst);
        self.available = self.available.wrapping_add(1);
        self.memory
            .register::<u16>(ring + 2)
            .write(self.available);
        fence(Ordering::SeqCst);
        Some(head)
    }

    /// The next chain the device is done with. Entries that name no chain of
    /// this queue are passed over.
    pub fn collect(&mut self) -> Option<Used> {
        let ring = Self::used_at(self.size);
        loop {
            let index = self.memory.register::<u16>(ring + 2).read();
            if index == self.seen {
                return None;
            }
            // The device writes the entry before the index.
            fence(Ordering::Acquire);
            let at = ring + 4 + 8 * usize::from(self.seen % self.size);
            let chain = self.memory.register::<u32>(at).read();
            let written = self.memory.register::<u32>(at + 4).read();
            self.seen = self.seen.wrapping_add(1);
            let head = u16::try_from(chain).ok().filter(|&head| {
                let busy = self.busy.get(usize::from(head));
                busy.copied().unwrap_or(false)
            });
            let Some(head) = head else { continue };
            self.busy[usize::from(head)] = false;
            let mut link = Some(head);
            while let Some(index) = link {
                self.free.push(index);
                link = self.next[usize::from(index)].take();
            }
            return Some(Used {
                chain: head,
                written,
            });
        }
    }

    /// Descriptors that are not with the device.
    pub fn free(&self) -> usize {
        self.free.len()
    }
}
