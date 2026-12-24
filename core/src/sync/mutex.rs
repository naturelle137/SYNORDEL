use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, Ordering};

use super::SpinLock;
use crate::arch::cpu;
use crate::sched::{self, Thread, wait::WaitToken};

const FREE: u32 = 0;
const HELD: u32 = 1;
/// Held, and somebody sleeps in the queue.
const CONTENDED: u32 = 2;

/// Lock for longer operations (page tables). The holder may be preempted,
/// take page faults on other address spaces and wait for TLB shootdowns;
/// others sleep. Never taken in interrupt handlers or under a spin lock.
pub struct Mutex<T: ?Sized> {
    state: AtomicU32,
    waiters: SpinLock<VecDeque<(Arc<Thread>, WaitToken)>>,
    data: UnsafeCell<T>,
}

// SAFETY: the mutex hands out exclusive access to `T`.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}
// SAFETY: moving the mutex moves the value.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}

pub struct MutexGuard<'a, T: ?Sized>(&'a Mutex<T>);

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Mutex {
            state: AtomicU32::new(FREE),
            waiters: SpinLock::new(VecDeque::new()),
            data: UnsafeCell::new(value),
        }
    }
}

impl<T: ?Sized> Mutex<T> {
    pub fn lock(&self) -> MutexGuard<'_, T> {
        if self
            .state
            .compare_exchange(FREE, HELD, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            self.lock_slow();
        }
        MutexGuard(self)
    }

    #[cold]
    fn lock_slow(&self) {
        debug_assert!(cpu::interrupts_enabled(), "sleeping with interrupts off");
        // The holder is usually done within a microsecond.
        for _ in 0..200 {
            if self.state.load(Ordering::Relaxed) == FREE
                && self
                    .state
                    .compare_exchange(FREE, HELD, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                return;
            }
            cpu::pause();
        }
        let me = sched::current();
        loop {
            let mut waiters = self.waiters.lock();
            // Taking the lock in state CONTENDED keeps the wake-up of
            // whoever is still queued.
            if self.state.swap(CONTENDED, Ordering::Acquire) == FREE {
                return;
            }
            let token = me.arm_uninterruptible();
            waiters.push_back((me.clone(), token));
            drop(waiters);
            me.wait(token, synordel_abi::FOREVER);
        }
    }

    fn unlock(&self) {
        if self.state.swap(FREE, Ordering::Release) == CONTENDED {
            let next = self.waiters.lock().pop_front();
            if let Some((thread, token)) = next {
                thread.wake(token, sched::wait::Wake::Signaled);
            }
        }
    }
}

impl<T: ?Sized> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard proves exclusive access.
        unsafe { &*self.0.data.get() }
    }
}

impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard proves exclusive access.
        unsafe { &mut *self.0.data.get() }
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}
