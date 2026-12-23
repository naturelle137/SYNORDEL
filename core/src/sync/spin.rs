use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::cpu;

/// Spin lock that keeps interrupts off while held.
///
/// "Holding a spin lock" therefore implies "cannot be interrupted, preempted
/// or migrated", which makes the same locks usable from interrupt handlers
/// and lets every interrupt that does arrive reschedule. Held only for short,
/// bounded work; never across a user copy, a sleep or a TLB shootdown.
pub struct SpinLock<T: ?Sized> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: the lock hands out exclusive access to `T`.
unsafe impl<T: ?Sized + Send> Sync for SpinLock<T> {}
// SAFETY: moving the lock moves the value.
unsafe impl<T: ?Sized + Send> Send for SpinLock<T> {}

pub struct SpinGuard<'a, T: ?Sized> {
    lock: &'a SpinLock<T>,
    interrupts: bool,
    /// Interrupt state belongs to the processor: not `Send`.
    _local: PhantomData<*const ()>,
}

/// A lock that stays taken this long is a kernel bug, not contention.
const STUCK_TICKS: u64 = 1 << 37;

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        SpinLock {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }
}

impl<T: ?Sized> SpinLock<T> {
    #[inline]
    pub fn lock(&self) -> SpinGuard<'_, T> {
        let interrupts = cpu::interrupts_disable();
        if self.locked.swap(true, Ordering::Acquire) {
            self.contended();
        }
        SpinGuard {
            lock: self,
            interrupts,
            _local: PhantomData,
        }
    }

    #[cold]
    fn contended(&self) {
        let start = cpu::rdtsc();
        loop {
            while self.locked.load(Ordering::Relaxed) {
                cpu::pause();
                if cpu::rdtsc().wrapping_sub(start) > STUCK_TICKS {
                    panic!("spin lock stuck");
                }
            }
            if !self.locked.swap(true, Ordering::Acquire) {
                return;
            }
        }
    }

    #[inline]
    pub fn try_lock(&self) -> Option<SpinGuard<'_, T>> {
        let interrupts = cpu::interrupts_disable();
        if self.locked.swap(true, Ordering::Acquire) {
            cpu::interrupts_restore(interrupts);
            return None;
        }
        Some(SpinGuard {
            lock: self,
            interrupts,
            _local: PhantomData,
        })
    }

    /// Raw access for the scheduler, whose lock is released by another thread
    /// than the one that took it.
    pub fn data_ptr(&self) -> *mut T {
        self.data.get()
    }

    /// # Safety
    /// The caller holds the lock and has given up its guard with `forget`.
    /// Interrupts stay as they are.
    #[inline]
    pub unsafe fn force_unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }
}

impl<T: ?Sized> Deref for SpinGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        // SAFETY: the guard proves exclusive access.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T: ?Sized> DerefMut for SpinGuard<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: the guard proves exclusive access.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T: ?Sized> Drop for SpinGuard<'_, T> {
    #[inline]
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        cpu::interrupts_restore(self.interrupts);
    }
}
