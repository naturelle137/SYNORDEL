//! Memory for transfers that the device can reach and a client has mapped.
//!
//! The bus service keeps such memory until the driver ends, so a buffer that
//! is given back is used again. Its last client loses access before that, and
//! not when a connection ends: a driver that ends closes all of them, and its
//! clients would find holes in their address space instead of an error.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::block::block::BlockError;
use synordel_contracts::pci::pci_function;
use synordel_rt::{Lease, Memory, Rights, warn};

/// Page size of x86-64.
const PAGE: usize = 4096;

/// Largest single buffer.
pub const MAX_BUFFER: u64 = 4 << 20;

const CLIENT: Rights = Rights(
    Rights::READ.0 | Rights::WRITE.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0,
);

struct Block {
    memory: Memory,
    bus: u64,
    size: u64,
    /// Access of the last client.
    lease: Option<Lease>,
}

impl Block {
    /// The client loses access. Cannot fail for a lease of this domain; if it
    /// did, the client could still write to the memory.
    fn withdraw(&self) -> Result<(), BlockError> {
        let result = self.lease.as_ref().map_or(Ok(()), Lease::revoke);
        result.map_err(|_| BlockError::NotReady)
    }

    /// The next client must not see what the last one has moved.
    fn clear(&self) -> Result<(), BlockError> {
        const ZEROS: [u8; PAGE] = [0; PAGE];
        for offset in (0..self.size as usize).step_by(PAGE) {
            let cleared = self.memory.write(offset, &ZEROS);
            cleared.map_err(|_| BlockError::NotReady)?;
        }
        Ok(())
    }
}

pub struct Pool {
    function: pci_function::Client,
    unused: Rc<RefCell<Vec<Block>>>,
}

/// A buffer lent to a client. Commands under way hold it as well; when the
/// last holder is gone it returns to the pool.
pub struct Buffer {
    block: Option<Block>,
    unused: Rc<RefCell<Vec<Block>>>,
}

impl Pool {
    pub fn new(function: pci_function::Client) -> Pool {
        Pool {
            function,
            unused: Rc::default(),
        }
    }

    /// A zeroed buffer and the client's capability to it.
    pub async fn lend(&self, size: u64) -> Result<(Buffer, Memory), BlockError> {
        let size = size
            .checked_next_multiple_of(PAGE as u64)
            .filter(|size| (1..=MAX_BUFFER).contains(size))
            .ok_or(BlockError::BadBuffer)?;
        let reused = {
            let mut unused = self.unused.borrow_mut();
            let fitting = unused.iter().position(|block| block.size == size);
            fitting.map(|index| unused.swap_remove(index))
        };
        let mut block = match reused {
            Some(block) => {
                block.withdraw()?;
                block.clear()?;
                block
            }
            None => {
                let new = self.function.allocate_dma(size).await.map_err(|error| {
                    warn!("no memory for a buffer of {size} bytes: {error}");
                    BlockError::NotReady
                })?;
                Block {
                    memory: new.memory,
                    bus: new.bus_address,
                    size,
                    lease: None,
                }
            }
        };
        let (shared, lease) = block
            .memory
            .lease(CLIENT)
            .map_err(|_| BlockError::NotReady)?;
        block.lease = Some(lease);
        let buffer = Buffer {
            block: Some(block),
            unused: self.unused.clone(),
        };
        Ok((buffer, shared))
    }
}

impl Buffer {
    /// Ends the access of the client, which has given the buffer back.
    pub fn withdraw(&self) -> Result<(), BlockError> {
        self.block.as_ref().map_or(Ok(()), Block::withdraw)
    }

    /// Address for the device and size of `length` bytes from `offset` on.
    pub fn range(&self, offset: u64, length: u64) -> Result<(u64, u32), BlockError> {
        let block = self.block.as_ref().ok_or(BlockError::BadBuffer)?;
        let inside = offset
            .checked_add(length)
            .is_some_and(|end| end <= block.size);
        // The device wants addresses that are multiples of four.
        if !inside || !offset.is_multiple_of(4) {
            return Err(BlockError::BadBuffer);
        }
        Ok((block.bus + offset, length as u32))
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.unused.borrow_mut().extend(self.block.take());
    }
}
