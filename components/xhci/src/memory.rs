//! Memory the controller can reach, and the rings in it.

use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{Ordering, fence};

use synordel_contracts::pci::pci_function;
use synordel_rt::{Access, Mapping};

use crate::Failure;
use crate::registers::{Block, flag, kind};

pub const PAGE: usize = 4096;

/// Contiguous memory with its address on the bus.
pub struct Shared {
    mapping: Mapping,
    address: u64,
}

impl Shared {
    pub async fn allocate(function: &pci_function::Client, size: usize) -> Result<Shared, Failure> {
        let memory = function
            .allocate_dma(size as u64)
            .await
            .map_err(|_| Failure("no memory for the controller"))?;
        let mapping = memory
            .memory
            .map(Access::ReadWrite)
            .map_err(|_| Failure("no room for memory of the controller"))?;
        Ok(Shared {
            mapping,
            address: memory.bus_address,
        })
    }

    pub fn address(&self, offset: usize) -> u64 {
        self.address + offset as u64
    }

    pub fn read(&self, offset: usize) -> u32 {
        self.mapping.register::<u32>(offset).read()
    }

    pub fn write(&self, offset: usize, value: u32) {
        self.mapping.register::<u32>(offset).write(value);
    }

    pub fn write_wide(&self, offset: usize, value: u64) {
        self.mapping.register::<u64>(offset).write(value);
    }

    pub fn clear(&self, offset: usize, length: usize) {
        for at in (offset..offset + length).step_by(4) {
            self.write(at, 0);
        }
    }

    /// Copies out what the device has written.
    pub fn bytes(&self, offset: usize, length: usize) -> Vec<u8> {
        let mut bytes = alloc::vec![0; length];
        // All callers stay inside of the memory.
        let _ = self.mapping.read_bytes(offset, &mut bytes);
        bytes
    }

    pub fn set_bytes(&self, offset: usize, bytes: &[u8]) {
        let _ = self.mapping.write_bytes(offset, bytes);
    }

    fn block(&self, offset: usize) -> Block {
        let word = |index: usize| self.read(offset + index * 4);
        Block {
            parameter: u64::from(word(1)) << 32 | u64::from(word(0)),
            status: word(2),
            control: word(3),
        }
    }

    /// The word with the cycle bit comes last: it hands the block over.
    fn set_block(&self, offset: usize, block: Block) {
        self.write(offset, block.parameter as u32);
        self.write(offset + 4, (block.parameter >> 32) as u32);
        self.write(offset + 8, block.status);
        fence(Ordering::Release);
        self.write(offset + 12, block.control);
    }
}

/// Memory of devices that were unplugged. The bus service takes nothing back
/// before the driver ends, so it is used for the next device.
#[derive(Default)]
pub struct Pool(RefCell<Vec<Shared>>);

impl Pool {
    pub async fn take(
        &self,
        function: &pci_function::Client,
        size: usize,
    ) -> Result<Shared, Failure> {
        let free = self.0.borrow_mut().pop();
        match free {
            Some(memory) => {
                memory.clear(0, size);
                Ok(memory)
            }
            None => Shared::allocate(function, size).await,
        }
    }

    /// The controller must not know its address any more.
    pub fn give_back(&self, memory: Shared) {
        self.0.borrow_mut().push(memory);
    }
}

/// Blocks for the controller: commands or transfers of one endpoint. The
/// last block leads back to the first one.
pub struct Ring {
    /// Place in the memory.
    offset: usize,
    entries: usize,
    next: Cell<usize>,
    cycle: Cell<bool>,
}

impl Ring {
    pub const fn size(entries: usize) -> usize {
        entries * Block::SIZE
    }

    /// The memory is zero.
    pub fn new(memory: &Shared, offset: usize, entries: usize) -> Ring {
        let ring = Ring {
            offset,
            entries,
            next: Cell::new(0),
            cycle: Cell::new(true),
        };
        ring.reset(memory);
        ring
    }

    /// Begins anew, after the controller has let go of it.
    pub fn reset(&self, memory: &Shared) {
        memory.clear(self.offset, Self::size(self.entries));
        self.next.set(0);
        self.cycle.set(true);
        let last = self.offset + (self.entries - 1) * Block::SIZE;
        // Handed over when the producer gets there.
        let link = Block::new(kind::LINK, memory.address(self.offset), 0, flag::TOGGLE);
        memory.set_block(last, link);
    }

    /// Address for the controller, with the cycle state of the producer.
    pub fn start(&self, memory: &Shared) -> u64 {
        memory.address(self.offset) | 1
    }

    /// Adds one block and returns its address. The caller makes sure that no
    /// more blocks are on their way than fit.
    pub fn push(&self, memory: &Shared, block: Block) -> u64 {
        let at = self.offset + self.next.get() * Block::SIZE;
        let cycle = u32::from(self.cycle.get());
        memory.set_block(
            at,
            Block {
                control: block.control | cycle,
                ..block
            },
        );
        let next = self.next.get() + 1;
        self.next.set(next);
        if next == self.entries - 1 {
            let last = self.offset + next * Block::SIZE;
            let link = Block::new(
                kind::LINK,
                memory.address(self.offset),
                0,
                flag::TOGGLE | cycle,
            );
            memory.set_block(last, link);
            self.next.set(0);
            self.cycle.set(!self.cycle.get());
        }
        memory.address(at)
    }
}

/// Blocks from the controller.
pub struct EventRing {
    memory: Shared,
    next: Cell<usize>,
    cycle: Cell<bool>,
}

impl EventRing {
    const ENTRIES: usize = 256;
    /// The table with the only segment comes behind the ring.
    const TABLE: usize = Self::ENTRIES * Block::SIZE;
    pub const SIZE: usize = Self::TABLE + PAGE;

    pub fn new(memory: Shared) -> EventRing {
        memory.write_wide(Self::TABLE, memory.address(0));
        memory.write(Self::TABLE + 8, Self::ENTRIES as u32);
        EventRing {
            memory,
            next: Cell::new(0),
            cycle: Cell::new(true),
        }
    }

    pub fn table(&self) -> u64 {
        self.memory.address(Self::TABLE)
    }

    /// Where the next event will be.
    pub fn position(&self) -> u64 {
        self.memory.address(self.next.get() * Block::SIZE)
    }

    pub fn take(&self) -> Option<Block> {
        let at = self.next.get() * Block::SIZE;
        let block = self.memory.block(at);
        if (block.control & flag::CYCLE != 0) != self.cycle.get() {
            return None;
        }
        fence(Ordering::Acquire);
        // The rest may have been written after the first look.
        let block = self.memory.block(at);
        let next = (self.next.get() + 1) % Self::ENTRIES;
        self.next.set(next);
        if next == 0 {
            self.cycle.set(!self.cycle.get());
        }
        Some(block)
    }
}
