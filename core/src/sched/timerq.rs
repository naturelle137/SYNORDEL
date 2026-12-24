//! Deadlines of waiting threads and timer objects, one queue per processor.
//! The local timer is programmed only when something is due: no periodic tick.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};

use super::Thread;
use super::wait::{WaitToken, Wake};
use crate::arch::percpu::{self, PerCpu, Pinned};
use crate::arch::{apic, time};
use crate::object::timer::Timer;

pub enum Expiry {
    Thread(Arc<Thread>, WaitToken),
    /// Timer object and the number of its setting.
    Timer(Weak<Timer>, u64),
    /// Timer that has expired and not told all its observers yet.
    Tell(Weak<Timer>),
}

/// How much one interrupt does at most: entries and observers of timers. If
/// more is due the next one follows after `PAUSE`, so that threads and other
/// interrupts get their turn no matter how much somebody has asked for.
const BATCH: usize = 64;
const PAUSE: u64 = 20_000;

pub struct TimerQueue {
    entries: BTreeMap<(u64, u64), Expiry>,
    next: u64,
}

pub struct TimerKey {
    cpu: usize,
    id: (u64, u64),
}

impl TimerQueue {
    pub const fn new() -> Self {
        TimerQueue {
            entries: BTreeMap::new(),
            next: 0,
        }
    }
}

/// Queues an expiry on the calling processor.
pub fn add(deadline: u64, expiry: Expiry) -> TimerKey {
    let pinned = Pinned::new();
    let this = pinned.cpu();
    let mut timers = this.timers.lock();
    let id = (deadline, timers.next);
    timers.next += 1;
    timers.entries.insert(id, expiry);
    drop(timers);
    program(this, deadline);
    TimerKey {
        cpu: this.number(),
        id,
    }
}

/// Removes an entry that may have expired already. The hardware keeps its
/// setting; one superfluous interrupt is cheaper than programming it twice.
pub fn remove(key: TimerKey) {
    let cpu = percpu::get(key.cpu).expect("key names an existing processor");
    let removed = cpu.timers.lock().entries.remove(&key.id);
    drop(removed);
}

/// Makes sure the local timer fires at `deadline` or earlier. Interrupts are
/// off.
pub fn program(this: &PerCpu, deadline: u64) {
    if deadline < this.timer_deadline.get() {
        this.timer_deadline.set(deadline);
        apic::set_timer(deadline);
    }
}

/// Fires what is due and programs the next deadline.
pub fn expire(this: &PerCpu) {
    let mut left = BATCH;
    while left != 0 {
        left -= 1;
        let due = {
            let mut timers = this.timers.lock();
            let Some(entry) = timers.entries.first_entry() else {
                return;
            };
            let deadline = entry.key().0;
            if deadline > time::now() {
                drop(timers);
                program(this, deadline);
                return;
            }
            entry.remove()
        };
        match due {
            Expiry::Thread(thread, token) => {
                thread.wake(token, Wake::TimedOut);
            }
            Expiry::Timer(timer, setting) => {
                if let Some(timer) = timer.upgrade() {
                    timer.expired(setting, &mut left);
                }
            }
            Expiry::Tell(timer) => {
                if let Some(timer) = timer.upgrade() {
                    timer.tell(&mut left);
                }
            }
        }
    }
    // Instead of what was programmed on the way, which may be over by now.
    let next = time::now() + PAUSE;
    this.timer_deadline.set(next);
    apic::set_timer(next);
}
