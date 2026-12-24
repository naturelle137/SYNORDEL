use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicUsize, Ordering};

use super::SpinLock;
use crate::arch::{cpu, percpu};
use crate::sched::{self, Thread, wait::WaitToken, wait::Wake};

const FREE: usize = 0;
/// The state is the owner's address with these bits.
const HELD: usize = 1;
/// Somebody sleeps in the queue; the owner has borrowed their profiles.
const CONTENDED: usize = 2;
const FLAGS: usize = HELD | CONTENDED;

type Waiters = VecDeque<(Arc<Thread>, WaitToken)>;

/// Lock for longer operations (page tables). The holder may be preempted,
/// take page faults on other address spaces and wait for TLB shootdowns;
/// others sleep and meanwhile lend the holder their scheduling profile, so
/// that no thread of a middle rank keeps both from running. Not handed on
/// through a second mutex: they are never nested. Never taken in interrupt
/// handlers or under a spin lock.
pub struct Mutex<T: ?Sized> {
    state: AtomicUsize,
    waiters: SpinLock<Waiters>,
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
            state: AtomicUsize::new(FREE),
            waiters: SpinLock::new(VecDeque::new()),
            data: UnsafeCell::new(value),
        }
    }
}

/// State of a mutex held by the calling thread. Before the scheduler runs
/// there is none, and nobody to contend with either.
fn mine() -> usize {
    percpu::current_ptr() as usize | HELD
}

/// The owner named by a state.
///
/// # Safety
/// The caller holds the waiters lock and has seen `CONTENDED` in `state`, or
/// is the owner: an owner cannot leave without that lock then.
unsafe fn owner(state: usize) -> Option<ManuallyDrop<Arc<Thread>>> {
    let pointer = (state & !FLAGS) as *const Thread;
    // SAFETY: a running thread that holds the mutex; not counted here.
    (!pointer.is_null()).then(|| ManuallyDrop::new(unsafe { Arc::from_raw(pointer) }))
}

/// What identifies the profile a waiter lends.
fn key(waiter: &Arc<Thread>) -> usize {
    Arc::as_ptr(waiter) as usize
}

fn lend(holder: &Arc<Thread>, waiter: &Arc<Thread>) {
    let profile = waiter.effective();
    if holder.would_gain(&profile) {
        holder.lend(key(waiter), profile);
    }
}

impl<T: ?Sized> Mutex<T> {
    pub fn lock(&self) -> MutexGuard<'_, T> {
        if !self.try_take(mine()) {
            self.lock_slow();
        }
        MutexGuard(self)
    }

    fn try_take(&self, state: usize) -> bool {
        self.state
            .compare_exchange(FREE, state, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[cold]
    fn lock_slow(&self) {
        debug_assert!(cpu::interrupts_enabled(), "sleeping with interrupts off");
        let mine = mine();
        // The holder is usually done within a microsecond.
        for _ in 0..200 {
            if self.state.load(Ordering::Relaxed) == FREE && self.try_take(mine) {
                return;
            }
            cpu::pause();
        }
        let me = sched::current();
        loop {
            let mut waiters = self.waiters.lock();
            let state = self.state.load(Ordering::Relaxed);
            if state == FREE {
                // Taken over with those who still wait.
                let contended = if waiters.is_empty() { 0 } else { CONTENDED };
                if !self.try_take(mine | contended) {
                    continue;
                }
                for (waiter, _) in waiters.iter() {
                    lend(&me, waiter);
                }
                return;
            }
            if self
                .state
                .compare_exchange(
                    state,
                    state | CONTENDED,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_err()
            {
                continue;
            }
            let token = me.arm_uninterruptible();
            waiters.push_back((me.clone(), token));
            // SAFETY: we hold the waiters lock and have marked the state.
            if let Some(holder) = unsafe { owner(state) } {
                for (waiter, _) in waiters.iter() {
                    lend(&holder, waiter);
                }
            }
            drop(waiters);
            me.wait(token, synordel_abi::FOREVER);
        }
    }

    fn unlock(&self) {
        if self
            .state
            .compare_exchange(mine(), FREE, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.unlock_slow();
        }
    }

    /// Gives back what was borrowed and wakes the waiter of the highest rank.
    #[cold]
    fn unlock_slow(&self) {
        let mut waiters = self.waiters.lock();
        // SAFETY: the calling thread is the owner.
        if let Some(me) = unsafe { owner(self.state.load(Ordering::Relaxed)) } {
            for (waiter, _) in waiters.iter() {
                me.take_back(key(waiter));
            }
        }
        // The first of the highest rank; deadline budgets before all others.
        let mut best = None;
        for (at, (waiter, _)) in waiters.iter().enumerate() {
            let profile = waiter.effective();
            let rank = (profile.budget.is_some(), profile.level);
            if best.is_none_or(|(_, highest)| rank > highest) {
                best = Some((at, rank));
            }
        }
        let next = best.and_then(|(at, _)| waiters.remove(at));
        self.state.store(FREE, Ordering::Release);
        drop(waiters);
        if let Some((thread, token)) = next {
            thread.wake(token, Wake::Signaled);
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
