//! Run queue of one processor.

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use super::budget::{DEADLINE_RANK, LEVELS};
use super::{DEFER, IDLE, SHARE_PERIOD, SHARE_SLICE, Thread, timerq};
use crate::arch::percpu::{self, PerCpu};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    New,
    /// Is `current` of its home processor.
    Running,
    /// Waits in the queue of its home processor.
    Ready,
    Blocked,
    /// Between queues, owned by whoever moves it.
    Moving,
    Dead,
}

/// List index of threads with a deadline budget.
const DEADLINE: usize = LEVELS;
const NOWHERE: u8 = u8::MAX;
/// Lists of `Background`, which runs only on otherwise idle processors and has
/// no minimum share.
const BACKGROUND_LISTS: u64 = 0xffff;
/// Lowest rank with a minimum share.
const FIRST_SHARED: u32 = 17;

/// Place in a list; the list owns one reference to the thread.
pub struct Links {
    next: *const Thread,
    previous: *const Thread,
    list: u8,
}

impl Links {
    pub const fn new() -> Self {
        Links {
            next: core::ptr::null(),
            previous: core::ptr::null(),
            list: NOWHERE,
        }
    }
}

#[derive(Clone, Copy)]
struct List {
    head: *const Thread,
    tail: *const Thread,
}

pub struct RunQueue {
    pub current: Option<Arc<Thread>>,
    idle: Option<Arc<Thread>>,
    /// One list per rank 1..=48, then the deadline list sorted by deadline.
    lists: [List; LEVELS + 1],
    /// Bit per non-empty list.
    occupied: u64,
    ready: u32,
    /// Queued threads whose budget is used up.
    exhausted: u32,
    /// Until when time has been accounted, and what the host had stolen then.
    accounted: u64,
    stolen: u64,
    /// The running thread shares its rank and has a time limit.
    sliced: bool,
    /// From when on idle processors should help, 0 = nothing waits.
    defer_until: u64,
    /// That time has passed: others may take even a single waiting thread.
    offered: bool,
    /// No starved thread is served before this.
    share_at: u64,
    /// The timer will look for starved threads.
    share_armed: bool,
    /// Handed to `finish_switch`.
    pub leaving: Option<Arc<Thread>>,
    pub relocate: bool,
}

// SAFETY: the raw pointers are counted references to threads.
unsafe impl Send for RunQueue {}

impl RunQueue {
    pub const fn new() -> Self {
        const EMPTY: List = List {
            head: core::ptr::null(),
            tail: core::ptr::null(),
        };
        RunQueue {
            current: None,
            idle: None,
            lists: [EMPTY; LEVELS + 1],
            occupied: 0,
            ready: 0,
            exhausted: 0,
            accounted: 0,
            stolen: 0,
            sliced: false,
            defer_until: 0,
            offered: false,
            share_at: 0,
            share_armed: false,
            leaving: None,
            relocate: false,
        }
    }

    pub fn begin(&mut self, this: &PerCpu, idle: Arc<Thread>, now: u64) {
        self.stolen = this.steal.read();
        self.idle = Some(idle.clone());
        self.current = Some(idle);
        self.accounted = now;
    }

    pub fn is_empty(&self) -> bool {
        self.ready == 0
    }

    pub fn is_sliced(&self) -> bool {
        self.sliced
    }

    /// Adds a thread: at the front to continue its slice, else at the end.
    pub fn insert(&mut self, home: &PerCpu, thread: Arc<Thread>, front: bool, now: u64) {
        // SAFETY: this queue's lock protects the thread's state: the caller
        // has made it a thread of this processor.
        let state = unsafe { &mut *thread.state.get() };
        debug_assert_eq!(state.links.list, NOWHERE);
        state.state = State::Ready;
        if state.waiting_since == 0 {
            state.waiting_since = now;
            state.ran = 0;
        }
        let rank = state.rank(now);
        let index = if rank == DEADLINE_RANK {
            DEADLINE
        } else {
            rank as usize - 1
        };
        if index != DEADLINE && state.effective.budget.is_some() {
            self.exhausted += 1;
        }
        // The thread that follows the new one.
        let mut next = if front {
            self.lists[index].head
        } else {
            core::ptr::null()
        };
        if index == DEADLINE {
            let deadline = |t: *const Thread| {
                // SAFETY: threads in the list are alive and protected.
                unsafe { (*(*t).state.get()).effective.budget.as_ref() }
                    .map_or(u64::MAX, |b| b.deadline())
            };
            let own = deadline(Arc::as_ptr(&thread));
            next = self.lists[index].head;
            while !next.is_null() && deadline(next) <= own {
                // SAFETY: as above.
                next = unsafe { (*(*next).state.get()).links.next };
            }
        }
        let pointer = Arc::into_raw(thread);
        let list = &mut self.lists[index];
        let previous = if next.is_null() {
            list.tail
        } else {
            // SAFETY: as above.
            unsafe { (*(*next).state.get()).links.previous }
        };
        state.links = Links {
            next,
            previous,
            list: index as u8,
        };
        // SAFETY: neighbours in the list are alive and protected.
        unsafe {
            if previous.is_null() {
                list.head = pointer;
            } else {
                (*(*previous).state.get()).links.next = pointer;
            }
            if next.is_null() {
                list.tail = pointer;
            } else {
                (*(*next).state.get()).links.previous = pointer;
            }
        }
        self.occupied |= 1 << index;
        self.ready += 1;
        home.ready.store(self.ready, Ordering::Relaxed);
    }

    /// Takes a queued thread out.
    pub fn remove(&mut self, home: &PerCpu, thread: &Arc<Thread>) -> Arc<Thread> {
        // SAFETY: the caller found the thread in state `Ready` in this queue.
        unsafe { self.unlink(home, Arc::as_ptr(thread)) }
    }

    unsafe fn unlink(&mut self, home: &PerCpu, pointer: *const Thread) -> Arc<Thread> {
        // SAFETY: the thread is linked here; the list owns a reference.
        unsafe {
            let state = &mut *(*pointer).state.get();
            let Links {
                next,
                previous,
                list,
            } = core::mem::replace(&mut state.links, Links::new());
            let index = usize::from(list);
            let list = &mut self.lists[index];
            if previous.is_null() {
                list.head = next;
            } else {
                (*(*previous).state.get()).links.next = next;
            }
            if next.is_null() {
                list.tail = previous;
            } else {
                (*(*next).state.get()).links.previous = previous;
            }
            if list.head.is_null() {
                self.occupied &= !(1 << index);
            }
            if index != DEADLINE && state.effective.budget.is_some() {
                self.exhausted -= 1;
            }
            self.ready -= 1;
            home.ready.store(self.ready, Ordering::Relaxed);
            Arc::from_raw(pointer)
        }
    }

    fn best_rank(&self) -> u32 {
        if self.occupied == 0 {
            0
        } else {
            self.occupied.ilog2() + 1
        }
    }

    /// Finds the first queued thread, best rank first, that satisfies `f`.
    fn find(&self, f: impl Fn(&Thread) -> bool) -> *const Thread {
        let mut left = self.occupied;
        while left != 0 {
            let index = left.ilog2() as usize;
            left &= !(1 << index);
            let mut at = self.lists[index].head;
            while !at.is_null() {
                // SAFETY: queued threads are alive and protected.
                unsafe {
                    if f(&*at) {
                        return at;
                    }
                    at = (*(*at).state.get()).links.next;
                }
            }
        }
        core::ptr::null()
    }

    /// Moves threads whose budget was refilled back to the deadline list.
    fn refill(&mut self, home: &PerCpu, now: u64) {
        while self.exhausted > 0 {
            // SAFETY: queued threads are protected by the lock we hold.
            let refilled = self.find(|t| unsafe {
                let state = &*t.state.get();
                usize::from(state.links.list) != DEADLINE
                    && state
                        .effective
                        .budget
                        .as_ref()
                        .is_some_and(|b| b.available(now))
            });
            if refilled.is_null() {
                return;
            }
            // SAFETY: just found in this queue.
            let thread = unsafe { self.unlink(home, refilled) };
            self.insert(home, thread, false, now);
        }
    }

    /// The thread of a rank below `below` that has waited longest and is owed
    /// a share, with the time from which on it is. Threads with a budget have
    /// their guarantee already.
    fn starved(&self, below: u32) -> Option<(*const Thread, u64)> {
        let below = below.min(DEADLINE_RANK);
        if below <= FIRST_SHARED {
            return None;
        }
        let mut left = self.occupied & ((1u64 << (below - 1)) - 1) & !BACKGROUND_LISTS;
        let mut longest: Option<(*const Thread, u64)> = None;
        while left != 0 {
            let index = left.ilog2() as usize;
            left &= !(1 << index);
            let mut at = self.lists[index].head;
            while !at.is_null() {
                // SAFETY: queued threads are alive and protected.
                let state = unsafe { &*(*at).state.get() };
                if state.effective.budget.is_none() {
                    if longest.is_none_or(|(_, since)| state.waiting_since < since) {
                        longest = Some((at, state.waiting_since));
                    }
                    break;
                }
                at = state.links.next;
            }
        }
        longest.map(|(thread, since)| (thread, self.share_at.max(since + SHARE_PERIOD)))
    }

    /// Whether a thread of `rank` queued behind `running` could wait for ever
    /// because no timer is set for its share.
    pub fn lacks_share_timer(&self, rank: u32, running: u32) -> bool {
        !self.share_armed && (FIRST_SHARED..running).contains(&rank)
    }

    /// Takes the thread to run next, from here or from another processor.
    pub fn choose(&mut self, this: &PerCpu, now: u64) -> Arc<Thread> {
        self.refill(this, now);
        let best = self.best_rank();
        // Background work runs only if nobody has anything better waiting.
        if best <= 16
            && let Some(thread) = steal(this, best)
        {
            return thread;
        }
        if best == 0 {
            return self.idle.clone().expect("set by `begin`");
        }
        if best != DEADLINE_RANK
            && let Some((starved, due)) = self.starved(best)
            && now >= due
        {
            // SAFETY: just found in this queue.
            let thread = unsafe { self.unlink(this, starved) };
            // SAFETY: protected by the lock we hold.
            let state = unsafe { &mut *thread.state.get() };
            state.boosted = true;
            state.slice = SHARE_SLICE;
            self.share_at = now + SHARE_PERIOD;
            return thread;
        }
        let head = self.lists[best as usize - 1].head;
        // SAFETY: the head of a non-empty list.
        unsafe { self.unlink(this, head) }
    }

    /// Time the processor has worked since `account`, without what the host
    /// has taken away.
    fn unaccounted(&self, cpu: &PerCpu, now: u64) -> u64 {
        now.saturating_sub(self.accounted)
            .saturating_sub(cpu.steal.read() - self.stolen)
    }

    /// For statistics: the running thread and its time that is not in its
    /// counter yet. While the host has stopped the processor the number may
    /// be too high; it is corrected with the next report.
    pub fn running_time(&self, cpu: &PerCpu, now: u64) -> Option<(&Arc<Thread>, u64)> {
        Some((self.current.as_ref()?, self.unaccounted(cpu, now)))
    }

    /// Charges the time since the last call to the running thread. Only by
    /// the processor itself: the host reports stolen time when it lets the
    /// processor run again.
    pub fn account(&mut self, this: &PerCpu, now: u64) {
        let time = self.unaccounted(this, now);
        self.accounted = self.accounted.max(now);
        self.stolen = this.steal.read();
        let Some(current) = &self.current else { return };
        if current.is_idle() {
            this.idle_ns.fetch_add(time, Ordering::Relaxed);
            return;
        }
        this.busy_ns.fetch_add(time, Ordering::Relaxed);
        current.cpu_ns.fetch_add(time, Ordering::Relaxed);
        current.domain.cpu_ns.fetch_add(time, Ordering::Relaxed);
        // SAFETY: protected by the lock we hold.
        let state = unsafe { &mut *current.state.get() };
        state.slice = state.slice.saturating_sub(time);
        state.ran = state.ran.saturating_add(time);
        if state.ran >= SHARE_SLICE {
            state.waiting_since = 0;
        }
        if let Some(budget) = &state.effective.budget {
            budget.consume(time);
        }
    }

    /// Timer interrupt: does the running thread have to give way?
    pub fn tick(&mut self, this: &PerCpu, now: u64) -> bool {
        self.refill(this, now);
        let Some(current) = &self.current else {
            return false;
        };
        // SAFETY: protected by the lock we hold.
        let state = unsafe { &*current.state.get() };
        let rank = if current.is_idle() {
            0
        } else {
            state.rank(now)
        };
        // The rank changes when a budget runs out or is refilled.
        this.running_rank.store(rank, Ordering::Relaxed);
        let best = self.best_rank();
        best > rank
            || (best == rank && rank != 0 && rank != DEADLINE_RANK && state.slice == 0)
            || state.boosted && state.slice == 0
            || rank != 0
                && rank != DEADLINE_RANK
                && self
                    .starved(rank.max(best))
                    .is_some_and(|(_, due)| now >= due)
    }

    /// Programs the timer for the next decision after `next` starts to run.
    pub fn schedule_timer(&mut self, this: &PerCpu, next: &Arc<Thread>, now: u64) {
        let mut at = u64::MAX;
        self.sliced = false;
        self.share_armed = false;
        if self.ready == 0 {
            self.defer_until = 0;
            self.offered = false;
        }
        if !next.is_idle() {
            // SAFETY: protected by the lock we hold.
            let state = unsafe { &*next.state.get() };
            let rank = state.rank(now);
            if rank == DEADLINE_RANK {
                if let Some(budget) = &state.effective.budget {
                    at = now + budget.left();
                }
                // Looked at again when the budget is used up.
                self.share_armed = true;
            } else {
                if let Some(budget) = &state.effective.budget {
                    at = budget.deadline();
                }
                if self.occupied & 1 << (rank - 1) != 0 {
                    self.sliced = true;
                    at = at.min(now + state.slice);
                }
                if state.boosted {
                    at = at.min(now + state.slice);
                }
                if let Some((_, due)) = self.starved(rank.max(self.best_rank())) {
                    self.share_armed = true;
                    at = at.min(due);
                }
            }
            if self.ready != 0 {
                if self.defer_until == 0 && self.stealable(IDLE.load(Ordering::SeqCst)).is_some() {
                    self.defer_until = now + DEFER;
                }
                if self.defer_until != 0 {
                    at = at.min(self.defer_until);
                }
            }
        }
        if self.exhausted > 0 {
            at = at.min(self.next_refill());
        }
        if at != u64::MAX {
            timerq::program(this, at);
        }
    }

    /// Same after a change of the queue while the running thread stays.
    pub fn schedule_timer_again(&mut self, this: &PerCpu, now: u64) {
        if let Some(current) = self.current.take() {
            self.schedule_timer(this, &current, now);
            self.current = Some(current);
        }
    }

    fn next_refill(&self) -> u64 {
        let first = core::cell::Cell::new(u64::MAX);
        self.find(|t| {
            // SAFETY: protected by the lock we hold.
            let state = unsafe { &*t.state.get() };
            if usize::from(state.links.list) != DEADLINE
                && let Some(budget) = &state.effective.budget
            {
                first.set(first.get().min(budget.deadline()));
            }
            false
        });
        first.get()
    }

    /// An idle processor that may run one of the queued threads.
    fn stealable(&self, idle: u64) -> Option<u32> {
        if idle == 0 {
            return None;
        }
        // SAFETY: protected by the lock we hold.
        let allowed = |t: &Thread| unsafe { (*t.state.get()).affinity } & idle;
        let thread = self.find(|t| allowed(t) != 0);
        // SAFETY: found in this queue.
        (!thread.is_null()).then(|| allowed(unsafe { &*thread }).trailing_zeros())
    }

    /// Whether queued work has waited long enough, and who could take it.
    pub fn overdue(&mut self, now: u64, idle: u64) -> Option<u32> {
        if self.defer_until == 0 || now < self.defer_until {
            return None;
        }
        self.defer_until = 0;
        self.offered = true;
        self.stealable(idle)
    }
}

/// Takes a thread better than `rank` from another processor. Our own queue is
/// locked, so the others are only tried: two processors may do this to each
/// other.
fn steal(this: &PerCpu, rank: u32) -> Option<Arc<Thread>> {
    const ATTEMPTS: usize = 200;
    let bit = this.bit();
    let start = this.number() + 1;
    for offset in 0..percpu::MAX_CPUS - 1 {
        let Some(victim) = percpu::get((start + offset) % percpu::MAX_CPUS) else {
            continue;
        };
        if !victim.online.load(Ordering::Acquire) || core::ptr::eq(victim, this) {
            continue;
        }
        if victim.ready.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let Some(mut queue) = (0..ATTEMPTS).find_map(|_| {
            crate::arch::cpu::pause();
            victim.queue.try_lock()
        }) else {
            continue;
        };
        // A single waiting thread is probably about to run there.
        if queue.ready == 1 && queue.defer_until != 0 && !queue.offered {
            continue;
        }
        // SAFETY: protected by the victim's lock.
        let found = queue.find(|t| unsafe {
            let state = &*t.state.get();
            u32::from(state.links.list) + 1 > rank && state.affinity & bit != 0
        });
        if !found.is_null() {
            // SAFETY: found in the victim's queue.
            let thread = unsafe { queue.unlink(victim, found) };
            thread
                .cpu
                .store(this.id.load(Ordering::Relaxed), Ordering::Release);
            // More where that came from: pass the call on instead of leaving
            // it to the timer of the busy processor.
            let next = queue.stealable(IDLE.load(Ordering::SeqCst) & !bit);
            drop(queue);
            if let Some(next) = next {
                super::wake_idle(this, next);
            }
            return Some(thread);
        }
    }
    None
}
