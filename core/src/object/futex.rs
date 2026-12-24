//! Futexes: sleeping on a word of memory.
//!
//! The key is the physical address, so the same word can be shared between
//! domains through a memory object. Whoever uses a key holds the memory: a
//! frame that was freed and given to somebody else would be the same key.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::{Deadline, Error, Result};

use crate::mm::memory::Memory;
use crate::mm::physical_to_virtual;
use crate::sched::wait::{WaitToken, Wake};
use crate::sched::{self, Thread};
use crate::sync::SpinLock;

const BUCKETS: usize = 256;

struct Waiter {
    word: u64,
    /// Not even unmapping and closing it frees the frame while we sleep.
    _memory: Arc<Memory>,
    thread: Arc<Thread>,
    token: WaitToken,
}

static WAITERS: [SpinLock<Vec<Waiter>>; BUCKETS] = [const { SpinLock::new(Vec::new()) }; BUCKETS];

fn bucket(word: u64) -> &'static SpinLock<Vec<Waiter>> {
    &WAITERS[(word >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize >> 56]
}

fn check(address: u64) -> Result<(u64, Arc<Memory>)> {
    if !address.is_multiple_of(4) {
        return Err(Error::Invalid);
    }
    sched::current().domain.space.resolve(address)
}

/// Sleeps while the word has the expected value; `BadState` if it has not.
pub fn wait(address: u64, expected: u32, deadline: Deadline) -> Result<()> {
    let (word, memory) = check(address)?;
    let me = sched::current();
    let token = me.arm();
    {
        let mut waiters = bucket(word).lock();
        // SAFETY: `resolve` returned RAM, which `memory` keeps allocated.
        let value = unsafe { &*physical_to_virtual(word).cast::<AtomicU32>() };
        // Whoever changes the word wakes afterwards and needs this lock.
        if value.load(Ordering::SeqCst) != expected {
            drop(waiters);
            me.disarm(token);
            return Err(Error::BadState);
        }
        if waiters.try_reserve(1).is_err() {
            drop(waiters);
            me.disarm(token);
            return Err(Error::NoMemory);
        }
        waiters.push(Waiter {
            word,
            _memory: memory,
            thread: me.clone(),
            token,
        });
    }
    match me.wait(token, deadline) {
        Wake::Signaled => Ok(()),
        reason => {
            let removed = {
                let mut waiters = bucket(word).lock();
                let found = waiters
                    .iter()
                    .position(|w| w.token == token && Arc::ptr_eq(&w.thread, &me));
                found.map(|at| waiters.remove(at))
            };
            drop(removed);
            Err(reason.error())
        }
    }
}

/// Wakes up to `count` threads in the order they went to sleep.
pub fn wake(address: u64, count: u32) -> Result<u64> {
    let (word, _memory) = check(address)?;
    let mut woken = 0;
    while woken < u64::from(count) {
        let waiter = {
            let mut waiters = bucket(word).lock();
            let Some(at) = waiters.iter().position(|w| w.word == word) else {
                break;
            };
            waiters.remove(at)
        };
        if waiter.thread.wake(waiter.token, Wake::Signaled) {
            woken += 1;
        }
    }
    Ok(woken)
}
