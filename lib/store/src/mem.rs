//! A sparse block device in memory, for tests and RAM-backed stores.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use core::cell::{Cell, RefCell};

use crate::io::{BLOCK_SIZE, BlockIo, IoError};

pub struct MemDisk {
    blocks: u64,
    data: RefCell<BTreeMap<u64, Box<[u8; BLOCK_SIZE]>>>,
    reads: Cell<u64>,
    writes: Cell<u64>,
}

impl MemDisk {
    pub fn new(blocks: u64) -> Self {
        Self {
            blocks,
            data: RefCell::new(BTreeMap::new()),
            reads: Cell::new(0),
            writes: Cell::new(0),
        }
    }

    /// Blocks read and written so far.
    pub fn transfers(&self) -> (u64, u64) {
        (self.reads.get(), self.writes.get())
    }

    fn check(&self, block: u64, len: usize) -> Result<(), IoError> {
        let end = block.checked_add((len / BLOCK_SIZE) as u64);
        if len.is_multiple_of(BLOCK_SIZE) && end.is_some_and(|e| e <= self.blocks) {
            Ok(())
        } else {
            Err(IoError)
        }
    }
}

impl BlockIo for MemDisk {
    fn blocks(&self) -> u64 {
        self.blocks
    }

    async fn read(&self, block: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.check(block, buf.len())?;
        let data = self.data.borrow();
        for (n, out) in (block..).zip(buf.as_chunks_mut::<BLOCK_SIZE>().0) {
            match data.get(&n) {
                Some(stored) => out.copy_from_slice(&stored[..]),
                None => out.fill(0),
            }
            self.reads.set(self.reads.get() + 1);
        }
        Ok(())
    }

    async fn write(&self, block: u64, buf: &[u8]) -> Result<(), IoError> {
        self.check(block, buf.len())?;
        let mut data = self.data.borrow_mut();
        for (n, new) in (block..).zip(buf.as_chunks::<BLOCK_SIZE>().0) {
            data.entry(n)
                .or_insert_with(|| Box::new([0; BLOCK_SIZE]))
                .copy_from_slice(new);
            self.writes.set(self.writes.get() + 1);
        }
        Ok(())
    }

    async fn flush(&self) -> Result<(), IoError> {
        Ok(())
    }
}
