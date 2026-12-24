//! Signal bits of an object and those who wait for them.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::{Error, Result};

use super::Object;
use super::lease::Registration;
use super::port::Port;
use crate::mm::compact_queue;
use crate::sched::wait::{WaitToken, Wake};
use crate::sched::{self, Thread};
use crate::sync::{Once, SpinLock};

/// Those who wait for one object, together. They are searched with interrupts
/// off.
const OBSERVER_LIMIT: usize = 1024;
/// Places each domain has beyond that: others who share an object cannot keep
/// its owner from waiting for it. Domains need an authority to be created, so
/// the list stays bounded.
pub const OBSERVER_RESERVE: usize = 16;

/// Somebody interested in signals of one object.
pub struct Observer {
    /// Any of these fires.
    pub mask: u32,
    /// Bits seen when it fired, 0 before that.
    pub seen: AtomicU32,
    pub target: Target,
    /// Ends the observation when the capability used for it is revoked.
    pub lease: Once<Registration>,
}

pub enum Target {
    /// `object_wait`: the thread sleeps.
    Thread(Arc<Thread>, WaitToken),
    /// `object_watch`: one packet with this key. The reference to the object
    /// is circular until the observer fires or the last capability of the
    /// port or the object goes.
    Port {
        port: Weak<Port>,
        object: Object,
        key: u64,
    },
}

impl Observer {
    /// Object and key of a watch.
    pub fn watch_id(&self) -> Option<(u64, u64)> {
        match &self.target {
            Target::Port { object, key, .. } => Some((object.header().koid, *key)),
            Target::Thread(..) => None,
        }
    }

    /// Stops a watch at its object.
    pub fn detach(self: &Arc<Self>) {
        if let Target::Port { object, .. } = &self.target {
            object.header().signals.forget(self);
        }
    }

    /// Delivers `bits`, at most once. Called without locks of the object.
    pub fn fire(self: &Arc<Self>, bits: u32) {
        if self
            .seen
            .compare_exchange(0, bits, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        match &self.target {
            // Also for REVOKED, which is the signal of a lease. If the
            // capability itself is revoked, `Dependent::Wait` ends the wait.
            Target::Thread(thread, token) => {
                thread.wake(*token, Wake::Signaled);
            }
            Target::Port { port, .. } => {
                if let Some(port) = port.upgrade() {
                    port.deliver(self, bits);
                }
            }
        }
    }
}

pub struct Signals {
    bits: AtomicU32,
    /// With a copy of their masks: every change of the bits searches the whole
    /// list, for timers in the interrupt handler, and must not have to look
    /// at a thousand observers all over the heap for that.
    observers: SpinLock<VecDeque<Entry>>,
}

struct Entry {
    mask: u32,
    /// Koid of the domain that observes.
    domain: u64,
    observer: Arc<Observer>,
}

impl Signals {
    pub fn new() -> Self {
        Signals {
            bits: AtomicU32::new(0),
            observers: SpinLock::new(VecDeque::new()),
        }
    }

    pub fn bits(&self) -> u32 {
        self.bits.load(Ordering::Acquire)
    }

    /// Changes bits without telling anyone yet. Objects call this under their
    /// own lock, so the bits always match their state, and [`Self::notify`]
    /// after releasing it.
    pub fn assign(&self, clear: u32, set: u32) {
        let mut old = self.bits.load(Ordering::Relaxed);
        while let Err(now) = self.bits.compare_exchange_weak(
            old,
            old & !clear | set,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            old = now;
        }
    }

    /// Fires observers of the current bits. Signals are levels: a bit that
    /// was cleared again in between is not reported.
    pub fn notify(&self) {
        let mut all = usize::MAX;
        self.notify_some(&mut all);
    }

    /// Fires up to `left` observers and counts them off; returns whether
    /// that were all.
    pub fn notify_some(&self, left: &mut usize) -> bool {
        loop {
            let (observer, bits) = {
                let mut observers = self.observers.lock();
                let bits = self.bits();
                let Some(at) = observers.iter().position(|e| e.mask & bits != 0) else {
                    return true;
                };
                if *left == 0 {
                    return false;
                }
                let observer = observers.remove(at).expect("just found").observer;
                compact_queue(&mut observers);
                (observer, bits)
            };
            *left -= 1;
            observer.fire(bits);
        }
    }

    /// Both steps for objects whose only state are the bits.
    pub fn update(&self, clear: u32, set: u32) {
        self.assign(clear, set);
        if set != 0 {
            self.notify();
        }
    }

    /// Registers an observer; fires at once if a bit is set already.
    pub fn observe(&self, observer: &Arc<Observer>) -> Result<()> {
        let domain = sched::current().domain.header.koid;
        let bits = {
            let mut observers = self.observers.lock();
            // The setter changes the bits first and takes this lock second,
            // so either it finds the observer or we find the bits.
            let bits = self.bits();
            if observer.mask & bits == 0 {
                if observers.len() >= OBSERVER_LIMIT
                    && observers.iter().filter(|e| e.domain == domain).count() >= OBSERVER_RESERVE
                {
                    return Err(Error::Full);
                }
                observers.try_reserve(1).map_err(|_| Error::NoMemory)?;
                observers.push_back(Entry {
                    mask: observer.mask,
                    domain,
                    observer: observer.clone(),
                });
                return Ok(());
            }
            bits
        };
        observer.fire(bits);
        Ok(())
    }

    /// Removes an observer that has not fired.
    pub fn forget(&self, observer: &Arc<Observer>) {
        let mut observers = self.observers.lock();
        let found = observers
            .iter()
            .position(|e| Arc::ptr_eq(&e.observer, observer));
        // Drop outside of the lock.
        let removed = found.and_then(|at| observers.swap_remove_back(at));
        compact_queue(&mut observers);
        drop(observers);
        drop(removed);
    }

    /// Observers the list has room for, for the self-test.
    pub fn capacity(&self) -> usize {
        self.observers.lock().capacity()
    }

    /// The last capability is gone: threads stop waiting, watches vanish.
    pub fn cancel(&self) {
        let observers = core::mem::take(&mut *self.observers.lock());
        for Entry { observer, .. } in &observers {
            match &observer.target {
                Target::Thread(thread, token) => {
                    thread.wake(*token, Wake::Cancelled);
                }
                Target::Port { port, .. } => {
                    if let Some(port) = port.upgrade() {
                        port.forget(observer);
                    }
                }
            }
        }
    }
}
