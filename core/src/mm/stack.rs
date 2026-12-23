//! Kernel stacks with an unmapped guard area below each.
//!
//! Stacks are recycled and never unmapped, which avoids TLB shootdowns on
//! thread exit. Their number is bounded by the largest number of threads that
//! existed at the same time.

use alloc::vec::Vec;

use synordel_abi::{Error, Result};

use super::{PAGE, frames, paging};
use crate::sync::SpinLock;

pub const STACK_SIZE: u64 = 32 * 1024;
const SLOT: u64 = 2 * STACK_SIZE;

struct Pool {
    free: Vec<u64>,
    created: u64,
}

static POOL: SpinLock<Pool> = SpinLock::new(Pool { free: Vec::new(), created: 0 });

pub struct KernelStack {
    top: u64,
}

impl KernelStack {
    pub fn new() -> Result<Self> {
        if let Some(top) = POOL.lock().free.pop() {
            return Ok(KernelStack { top });
        }
        let order = frames::order_for(STACK_SIZE / PAGE);
        let block = frames::allocate(order).ok_or(Error::NoMemory)?;
        let slot = {
            let mut pool = POOL.lock();
            // Room for every stack in the free list: `drop` never allocates.
            let created = pool.created as usize + 1;
            let missing = created.saturating_sub(pool.free.len());
            if pool.free.try_reserve(missing).is_err() {
                drop(pool);
                // SAFETY: allocated above, not used yet.
                unsafe { frames::free(block, order) };
                return Err(Error::NoMemory);
            }
            pool.created += 1;
            pool.created - 1
        };
        let top = paging::STACK_AREA + (slot + 1) * SLOT;
        paging::map_stack(top - STACK_SIZE, block, STACK_SIZE);
        Ok(KernelStack { top })
    }

    pub fn top(&self) -> u64 {
        self.top
    }
}

impl Drop for KernelStack {
    fn drop(&mut self) {
        POOL.lock().free.push(self.top);
    }
}

/// Whether an address lies in the guard area of a stack.
pub fn is_guard(address: u64) -> bool {
    address >= paging::STACK_AREA
        && address < paging::STACK_AREA + (1 << 39)
        && address % SLOT < SLOT - STACK_SIZE
}
