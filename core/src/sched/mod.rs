//! Scheduling: one run queue per processor, strict ranks, round robin within
//! a rank, budgets for deadline threads, work stealing.
//!
//! The run queue lock is held across a context switch and released by the
//! thread that runs next. Whoever holds the lock of a sleeping thread's home
//! processor therefore knows that its registers are saved.

pub mod budget;
mod queue;
mod thread;
pub mod timerq;
pub mod wait;

use alloc::sync::Arc;
use core::arch::naked_asm;
use core::mem::ManuallyDrop;
use core::ops::Deref;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub use queue::RunQueue;
use queue::{Links, State};
pub use thread::{Body, Entry, Thread};

use crate::arch::cpu::{self, msr};
use crate::arch::percpu::{self, ONLINE, PerCpu, Pinned};
use crate::arch::{apic, syscall, time, trap};
use crate::object::domain::Domain;
use crate::sync::{Once, SpinGuard};
use budget::Effective;
use wait::WaitToken;

/// Time a thread runs while others of its rank wait.
const SLICE: u64 = 4_000_000;
/// Minimum share: a thread of `Normal` or `Interactive` that higher ranks have
/// kept waiting this long gets `SHARE_SLICE` of its processor. One such grant
/// per processor in this time: the starved share it between them.
const SHARE_PERIOD: u64 = 20_000_000;
const SHARE_SLICE: u64 = 2_000_000;
/// How long a woken thread waits for the processor of its waker, which often
/// sleeps soon, before an idle processor is woken for it.
const DEFER: u64 = 50_000;

/// Processors running their idle thread.
static IDLE: AtomicU64 = AtomicU64::new(0);

/// Owner of the idle threads and of kernel threads.
static KERNEL_DOMAIN: Once<Arc<Domain>> = Once::new();

pub fn kernel_domain() -> &'static Arc<Domain> {
    &KERNEL_DOMAIN
}

/// Scheduling state of a thread, protected by the run queue lock of its home
/// processor.
pub struct SchedState {
    state: State,
    effective: Effective,
    affinity: u64,
    /// Rest of the time slice.
    slice: u64,
    /// Runs on its minimum share, ahead of all but deadline threads, until the
    /// slice is used up or it sleeps.
    boosted: bool,
    /// Since when it has been waiting for its turn, 0 = it is not. Being
    /// preempted or moved does not end the wait; sleeping does, and so does
    /// having had `SHARE_SLICE` of processor time.
    waiting_since: u64,
    /// Processor time it had since the wait began.
    ran: u64,
    links: Links,
}

impl SchedState {
    pub fn new(effective: Effective) -> Self {
        SchedState {
            state: State::New,
            effective,
            affinity: u64::MAX,
            slice: SLICE,
            boosted: false,
            waiting_since: 0,
            ran: 0,
            links: Links::new(),
        }
    }

    /// Rank in the run queue.
    fn rank(&self, now: u64) -> u32 {
        if self.boosted {
            budget::LEVELS as u32
        } else {
            self.effective.rank(now)
        }
    }
}

/// The running thread, borrowed from the run queue.
pub struct Current(ManuallyDrop<Arc<Thread>>);

impl Deref for Current {
    type Target = Arc<Thread>;
    #[inline]
    fn deref(&self) -> &Arc<Thread> {
        &self.0
    }
}

/// The calling thread. Valid for as long as it runs, i.e. for the caller.
#[inline]
pub fn current() -> Current {
    let pointer = percpu::current_ptr();
    debug_assert!(!pointer.is_null());
    // SAFETY: the run queue owns a reference to the running thread; this one
    // is not counted and never dropped.
    Current(ManuallyDrop::new(unsafe { Arc::from_raw(pointer) }))
}

pub fn is_running() -> bool {
    !percpu::current_ptr().is_null()
}

// ---- context switch --------------------------------------------------------

/// Saves the preserved registers, switches stacks and continues the other
/// thread where it called this function (or at its first instruction).
#[unsafe(naked)]
unsafe extern "C" fn switch_stacks(save: *mut u64, load: u64) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// Stack image that makes `switch_stacks` "return" into `thread_main`.
fn initial_context(top: u64) -> u64 {
    let frame = (top - 64) as *mut u64;
    // SAFETY: the stack is new and at least one page large.
    unsafe {
        for i in 0..6 {
            frame.add(i).write(0);
        }
        frame.add(6).write(thread_main as *const () as u64);
        frame.add(7).write(0);
    }
    frame as u64
}

/// First code of every thread, with the run queue still locked.
extern "C" fn thread_main() -> ! {
    // SAFETY: we have just been switched to.
    unsafe { finish_switch() };
    let me = current();
    match &me.body {
        Body::Idle => idle_loop(),
        Body::Kernel(f, argument) => {
            cpu::interrupts_enable();
            f(*argument);
            exit()
        }
        Body::User(entry) => {
            let entry = entry.lock().take().expect("started threads have an entry");
            before_user();
            // SAFETY: interrupts are off, `switch` has loaded the thread's
            // state, `thread_start` has checked the addresses.
            unsafe {
                syscall::enter_user(
                    entry.address,
                    entry.stack,
                    entry.arguments[0],
                    entry.arguments[1],
                )
            }
        }
    }
}

/// Releases the run queue after a switch and takes care of the thread that
/// ran before.
///
/// # Safety
/// First thing after `switch_stacks`, interrupts off.
unsafe fn finish_switch() {
    // The processor may differ from the one this thread left.
    let this = percpu::this();
    // SAFETY: the lock is held on behalf of this processor.
    let (leaving, relocate) = unsafe {
        let queue = &mut *this.queue.data_ptr();
        let result = (queue.leaving.take(), core::mem::take(&mut queue.relocate));
        this.queue.force_unlock();
        result
    };
    match leaving {
        Some(thread) if relocate => place(thread, State::Moving, true),
        other => drop(other),
    }
}

/// Picks the next thread and runs it.
///
/// # Safety
/// Interrupts are off, the caller holds the lock of `this.queue` without a
/// guard; it is released on return. The running thread's state says why.
unsafe fn switch(this: &'static PerCpu) {
    // SAFETY: the lock is held.
    let queue = unsafe { &mut *this.queue.data_ptr() };
    let now = time::now();
    this.need_resched.store(false, Ordering::Relaxed);
    queue.account(this, now);
    let previous = queue
        .current
        .take()
        .expect("a processor always runs a thread");
    let old = Arc::as_ptr(&previous);
    // SAFETY: the lock protects the states of threads at home here.
    let state = unsafe { &mut *previous.state.get() };
    let mut relocate = false;
    let mut leaving = None;
    match state.state {
        State::Running if !previous.is_idle() => {
            if state.affinity & this.bit() == 0 {
                state.state = State::Moving;
                relocate = true;
                leaving = Some(previous);
            } else {
                let expired = state.slice == 0;
                if expired {
                    state.slice = SLICE;
                    state.boosted = false;
                }
                queue.insert(this, previous, !expired, now);
            }
        }
        _ => leaving = Some(previous),
    }

    let next = queue.choose(this, now);
    // SAFETY: as above; `choose` has made the thread ours.
    let next_state = unsafe { &mut *next.state.get() };
    next_state.state = State::Running;
    this.running_rank
        .store(next_state.rank(now), Ordering::Relaxed);
    // The idle loop looks at `need_resched` before it halts.
    this.polling.store(next.is_idle(), Ordering::Relaxed);
    if next.is_idle() {
        IDLE.fetch_or(this.bit(), Ordering::SeqCst);
    } else {
        IDLE.fetch_and(!this.bit(), Ordering::SeqCst);
    }
    queue.schedule_timer(this, &next, now);

    let new = Arc::as_ptr(&next);
    if new == old {
        queue.current = Some(next);
        drop(leaving);
        // SAFETY: held by us.
        unsafe { this.queue.force_unlock() };
        return;
    }

    this.switches.fetch_add(1, Ordering::Relaxed);
    this.current.store(new.cast_mut(), Ordering::Relaxed);
    this.kernel_rsp.store(next.stack_top(), Ordering::Relaxed);
    this.segments.set_kernel_stack(next.stack_top());
    // SAFETY: `old` is alive: it is queued or in `leaving`, and nobody can
    // run or free it before the lock is released.
    let previous = unsafe { &*old };
    if let Some(fpu) = &previous.fpu {
        fpu.save();
    }
    if let Some(fpu) = &next.fpu {
        if !next.detached.load(Ordering::Relaxed) {
            next.domain.space.activate(this);
        }
        let id = this.id.load(Ordering::Relaxed);
        if this.fpu_owner.get() != new || next.fpu_cpu.load(Ordering::Relaxed) != id {
            fpu.restore();
            this.fpu_owner.set(new);
            next.fpu_cpu.store(id, Ordering::Relaxed);
        }
        // Always: ring 3 can clear the base by loading a selector, which must
        // not leak into another thread.
        // SAFETY: checked to be a ring 3 address when it was set.
        unsafe { cpu::wrmsr(msr::FS_BASE, next.fs_base.load(Ordering::Relaxed)) };
    } else {
        // Keep the address space loaded, but do not take part in its changes.
        this.lazy.store(true, Ordering::SeqCst);
    }
    queue.leaving = leaving;
    queue.relocate = relocate;
    queue.current = Some(next);
    // SAFETY: both contexts belong to threads of this queue; the lock is
    // passed on to the next thread.
    unsafe {
        let load = *(*new).context.get();
        switch_stacks((*old).context.get(), load);
        finish_switch();
    }
}

/// Runs `switch` with the state the closure leaves behind. Returns when the
/// calling thread runs again.
fn reschedule(prepare: impl FnOnce(&mut RunQueue) -> bool) {
    let interrupts = cpu::interrupts_disable();
    let this = percpu::this();
    let mut guard = this.queue.lock();
    if prepare(&mut guard) {
        core::mem::forget(guard);
        // SAFETY: lock held without guard, interrupts off.
        unsafe { switch(this) };
    } else {
        drop(guard);
    }
    cpu::interrupts_restore(interrupts);
}

// ---- operations of the running thread ---------------------------------------

/// Sleeps unless the token was consumed already.
fn block(thread: &Arc<Thread>, token: WaitToken) {
    reschedule(|_| {
        if !thread.is_armed(token) {
            return false;
        }
        // SAFETY: the running thread is at home here, the queue is locked.
        let state = unsafe { &mut *thread.state.get() };
        state.state = State::Blocked;
        state.waiting_since = 0;
        true
    });
}

/// Lets other threads of the same rank run first.
pub fn yield_now() {
    reschedule(|queue| {
        if let Some(current) = &queue.current {
            // SAFETY: the running thread is at home here, the queue is locked.
            unsafe { (*current.state.get()).slice = 0 };
        }
        true
    });
}

/// Ends the calling thread.
pub fn exit() -> ! {
    {
        let me = current();
        me.signal_end();
        me.domain.thread_ended(&me);
    }
    reschedule(|queue| {
        let current = queue
            .current
            .as_ref()
            .expect("a processor always runs a thread");
        // SAFETY: as above.
        unsafe { (*current.state.get()).state = State::Dead };
        true
    });
    unreachable!("dead threads are never chosen")
}

/// Before every return to ring 3: deliver the end of the domain and switch if
/// something better waits. Returns with interrupts off.
#[inline]
pub fn before_user() {
    loop {
        cpu::interrupts_disable();
        if current().killed.load(Ordering::Relaxed) {
            cpu::interrupts_enable();
            exit();
        }
        if !percpu::this().need_resched.load(Ordering::Relaxed) {
            return;
        }
        reschedule(|_| true);
    }
}

/// End of an interrupt that arrived in the kernel.
pub fn preempt_from_interrupt() {
    if percpu::this().need_resched.load(Ordering::Relaxed) && is_running() {
        reschedule(|_| true);
    }
}

// ---- waking and placing ------------------------------------------------------

/// Locks the run queue that protects a thread's state.
fn lock_home(thread: &Thread) -> (&'static PerCpu, SpinGuard<'static, RunQueue>) {
    loop {
        let id = thread.cpu.load(Ordering::Acquire);
        let home = percpu::get(id as usize).expect("threads live on started processors");
        let guard = home.queue.lock();
        if thread.cpu.load(Ordering::Acquire) == id {
            return (home, guard);
        }
    }
}

/// Wakes a sleeping thread. If it is still on its way to sleep nothing has to
/// be done: `block` sees the consumed token.
fn unblock(thread: &Arc<Thread>) {
    place(thread.clone(), State::Blocked, false);
}

/// Queues a thread that is in state `from` on the best processor. `spread`:
/// do not speculate on this processor becoming free.
fn place(thread: Arc<Thread>, from: State, spread: bool) {
    let pinned = Pinned::new();
    let this = pinned.cpu();
    let now = time::now();
    let (home, mut queue) = lock_home(&thread);
    // SAFETY: protected by the lock of the home queue, here and below.
    let state = unsafe { &mut *thread.state.get() };
    if state.state != from {
        return;
    }
    state.state = State::Moving;
    state.slice = SLICE;
    state.boosted = false;
    let mut home = home;
    loop {
        // SAFETY: see above.
        let state = unsafe { &*thread.state.get() };
        let rank = state.rank(now);
        let target = select(this, &thread, rank, state.affinity, spread);
        if core::ptr::eq(target, home) {
            return enqueue(this, home, queue, thread, now);
        }
        // Under the lock of the old home: whoever wants to change the profile
        // or affinity is either done already or finds the new home.
        thread
            .cpu
            .store(target.id.load(Ordering::Relaxed), Ordering::Release);
        drop(queue);
        queue = target.queue.lock();
        // SAFETY: see above.
        let affinity = unsafe { &*thread.state.get() }.affinity;
        if affinity & target.bit() != 0 || affinity & ONLINE.load(Ordering::Relaxed) == 0 {
            return enqueue(this, target, queue, thread, now);
        }
        // The affinity has just changed. `select` may have claimed an idle
        // processor that gets nothing now.
        if target.running_rank.load(Ordering::Relaxed) == 0 {
            IDLE.fetch_or(target.bit(), Ordering::SeqCst);
        }
        home = target;
    }
}

/// Puts a thread into the locked queue of its home and tells the processor if
/// that matters to it.
fn enqueue(
    this: &'static PerCpu,
    home: &'static PerCpu,
    mut queue: SpinGuard<'_, RunQueue>,
    thread: Arc<Thread>,
    now: u64,
) {
    // SAFETY: protected by the lock.
    let rank = unsafe { &*thread.state.get() }.rank(now);
    queue.insert(home, thread, false, now);
    let running = home.running_rank.load(Ordering::Relaxed);
    if rank <= running && core::ptr::eq(home, this) {
        queue.schedule_timer_again(this, now);
    } else if rank > running
        || rank == running && !queue.is_sliced()
        || queue.lacks_share_timer(rank, running)
    {
        // In the second case the running thread had no competitor before; its
        // slice starts now. In the third the newcomer may be owed its share.
        drop(queue);
        ask_to_reschedule(this, home);
    }
}

/// Makes a processor choose again. `this` is the calling one, pinned.
fn ask_to_reschedule(this: &PerCpu, target: &PerCpu) {
    // Pairs with the idle loop, which ends polling first and looks at the
    // flag second.
    target.need_resched.store(true, Ordering::SeqCst);
    if !core::ptr::eq(this, target) && !target.polling.load(Ordering::SeqCst) {
        apic::send(target, trap::RESCHEDULE);
    }
}

fn select(
    this: &'static PerCpu,
    thread: &Thread,
    rank: u32,
    affinity: u64,
    spread: bool,
) -> &'static PerCpu {
    let online = ONLINE.load(Ordering::Acquire);
    let allowed = match affinity & online {
        0 => online,
        some => some,
    };
    if allowed & this.bit() != 0 && !spread {
        let running = this.running_rank.load(Ordering::Relaxed);
        if rank > running {
            return this;
        }
        // The common case of one component calling another: stay here, where
        // the caches are warm, and let the waker finish.
        if this.ready.load(Ordering::Relaxed) == 0 && !this.in_interrupt.get() {
            return this;
        }
    }
    let home = thread.cpu.load(Ordering::Relaxed);
    loop {
        let idle = IDLE.load(Ordering::SeqCst) & allowed;
        if idle == 0 {
            break;
        }
        let id = if idle & 1 << home != 0 {
            home
        } else {
            idle.trailing_zeros()
        };
        // Claim it, so that the next wake-up picks another one.
        if IDLE.fetch_and(!(1 << id), Ordering::SeqCst) & 1 << id != 0 {
            return percpu::get(id as usize).expect("online");
        }
    }
    let candidates = || percpu::all().filter(|c| allowed & c.bit() != 0);
    let weakest = candidates()
        .min_by_key(|c| {
            (
                c.running_rank.load(Ordering::Relaxed),
                c.ready.load(Ordering::Relaxed),
            )
        })
        .expect("at least one processor is allowed");
    if rank > weakest.running_rank.load(Ordering::Relaxed) {
        return weakest;
    }
    if allowed & 1 << home != 0 {
        let home = percpu::get(home as usize).expect("online");
        let shortest = candidates()
            .min_by_key(|c| c.ready.load(Ordering::Relaxed))
            .expect("at least one processor is allowed");
        // Moving costs cache contents; only a clear difference is worth it.
        if home.ready.load(Ordering::Relaxed) <= shortest.ready.load(Ordering::Relaxed) + 1 {
            return home;
        }
        return shortest;
    }
    weakest
}

/// Makes a new thread runnable.
pub fn start(thread: Arc<Thread>) {
    // SAFETY: nobody else schedules a new thread.
    unsafe { (*thread.state.get()).state = State::Moving };
    place(thread, State::Moving, true);
}

/// Interrupts the processor on which the thread runs, so that it passes
/// `before_user`.
fn kick_running(thread: &Arc<Thread>) {
    let (home, guard) = lock_home(thread);
    let runs = guard
        .current
        .as_ref()
        .is_some_and(|c| Arc::ptr_eq(c, thread));
    drop(guard);
    let pinned = Pinned::new();
    if runs && !core::ptr::eq(home, pinned.cpu()) {
        apic::send(home, trap::RESCHEDULE);
    }
}

/// Applies a changed profile wherever the thread is.
fn set_effective(thread: &Arc<Thread>, effective: Effective) {
    let now = time::now();
    let (home, mut queue) = lock_home(thread);
    // SAFETY: protected by the lock.
    let state = unsafe { &mut *thread.state.get() };
    if effective.budget.is_none()
        && state.effective.budget.is_none()
        && effective.level == state.effective.level
    {
        return;
    }
    let queued = (state.state == State::Ready).then(|| queue.remove(home, thread));
    let old = core::mem::replace(&mut state.effective, effective);
    let rank = state.rank(now);
    let running = state.state == State::Running;
    if let Some(thread) = queued {
        queue.insert(home, thread, false, now);
    }
    // A running thread reconsiders its place and its timers.
    let react = running
        || queued_beats(&queue, rank, home)
        || state.state == State::Ready
            && queue.lacks_share_timer(rank, home.running_rank.load(Ordering::Relaxed));
    drop(queue);
    drop(old);
    if react {
        ask_to_reschedule(Pinned::new().cpu(), home);
    }
}

fn queued_beats(queue: &RunQueue, rank: u32, home: &PerCpu) -> bool {
    !queue.is_empty() && rank > home.running_rank.load(Ordering::Relaxed)
}

fn set_affinity(thread: &Arc<Thread>, affinity: u64) {
    let (home, mut queue) = lock_home(thread);
    // SAFETY: protected by the lock.
    let state = unsafe { &mut *thread.state.get() };
    state.affinity = if affinity == 0 { u64::MAX } else { affinity };
    if state.affinity & home.bit() != 0 {
        return;
    }
    match state.state {
        State::Running => {
            drop(queue);
            ask_to_reschedule(Pinned::new().cpu(), home);
        }
        State::Ready => {
            let thread = queue.remove(home, thread);
            state.state = State::Moving;
            drop(queue);
            place(thread, State::Moving, true);
        }
        // The next placement respects it.
        _ => {}
    }
}

/// Hands a changed profile on along a chain of calls: a thread that waits for
/// a server lends it what it has inherited itself.
pub fn profile_changed(thread: &Arc<Thread>) {
    const DEPTH: usize = 8;
    let mut thread = thread.clone();
    for _ in 0..DEPTH {
        let Some(server) = thread.blocked_call().and_then(|call| call.renew()) else {
            return;
        };
        thread = server;
    }
}

/// Processor time of threads that run right now and is not in their counters
/// yet, for those that satisfy `f`.
pub fn running_time(f: impl Fn(&Thread) -> bool) -> u64 {
    percpu::all()
        .filter_map(|cpu| {
            let queue = cpu.queue.lock();
            let (thread, time) = queue.running_time(cpu, time::now())?;
            f(thread).then_some(time)
        })
        .sum()
}

/// Busy and idle time of a processor up to now.
pub fn processor_time(cpu: &PerCpu) -> (u64, u64) {
    let queue = cpu.queue.lock();
    let mut busy = cpu.busy_ns.load(Ordering::Relaxed);
    let mut idle = cpu.idle_ns.load(Ordering::Relaxed);
    if let Some((thread, time)) = queue.running_time(cpu, time::now()) {
        *(if thread.is_idle() {
            &mut idle
        } else {
            &mut busy
        }) += time;
    }
    (busy, idle)
}

// ---- interrupts ----------------------------------------------------------------

/// Local timer interrupt.
pub fn timer_interrupt(this: &'static PerCpu) {
    this.timer_deadline.set(u64::MAX);
    timerq::expire(this);
    if is_running() {
        let now = time::now();
        let mut queue = this.queue.lock();
        queue.account(this, now);
        if queue.tick(this, now) {
            this.need_resched.store(true, Ordering::Relaxed);
        }
        // Work that waited long enough for this processor goes to an idle one.
        let helper = queue.overdue(now, IDLE.load(Ordering::SeqCst));
        queue.schedule_timer_again(this, now);
        drop(queue);
        if let Some(helper) = helper {
            wake_idle(this, helper);
        }
    }
}

/// Wakes an idle processor to look for work.
fn wake_idle(this: &PerCpu, id: u32) {
    if IDLE.fetch_and(!(1 << id), Ordering::SeqCst) & 1 << id != 0 {
        let helper = percpu::get(id as usize).expect("idle processors are online");
        ask_to_reschedule(this, helper);
    }
}

// ---- idle and start of the scheduler ---------------------------------------------

/// Whether idle processors can wait with `mwait` (not in virtual machines,
/// where only `hlt` gives the processor back).
static MWAIT: AtomicBool = AtomicBool::new(false);

fn idle_loop() -> ! {
    let mwait = MWAIT.load(Ordering::Relaxed);
    loop {
        cpu::interrupts_disable();
        let this = percpu::this();
        if this.need_resched.load(Ordering::Acquire) {
            reschedule(|_| true);
            continue;
        }
        if mwait {
            cpu::monitor_and_wait(this.need_resched.as_ptr().cast(), || {
                !this.need_resched.load(Ordering::Acquire)
            });
            continue;
        }
        let start = time::now();
        if !poll(this, start) {
            cpu::enable_and_halt();
            cpu::interrupts_disable();
        }
        adapt_polling(this, time::now() - start);
    }
}

/// Waking a halted virtual processor takes tens of microseconds. Threads that
/// work for each other on two processors often need the next one within a
/// few, so look for a moment before halting. Returns whether work arrived.
fn poll(this: &PerCpu, start: u64) -> bool {
    let end = start + this.poll_time.get();
    if end != start {
        this.polling.store(true, Ordering::Relaxed);
        cpu::interrupts_enable();
        // An interrupt may run another thread in between. No `pause`: the host
        // takes a loop of them for a waste of time and stops the processor
        // for ten times as long as the work we wait for takes.
        #[expect(clippy::missing_spin_loop, reason = "see above")]
        while !this.need_resched.load(Ordering::Relaxed) && time::now() < end {}
        cpu::interrupts_disable();
    }
    // From here on others have to send an interrupt, which ends the halt.
    this.polling.store(false, Ordering::SeqCst);
    this.need_resched.load(Ordering::SeqCst)
}

/// Polls only while pauses are short: a longer one ends it at once.
fn adapt_polling(this: &PerCpu, pause: u64) {
    const SHORT: u64 = 200_000;
    const FIRST: u64 = 10_000;
    const MOST: u64 = 50_000;
    let time = this.poll_time.get();
    this.poll_time.set(if pause > SHORT {
        0
    } else if time == 0 {
        FIRST
    } else if pause > time {
        (time * 2).min(MOST)
    } else {
        time
    });
}

/// Creates the kernel's own domain; before any thread exists.
pub fn init() {
    MWAIT.store(cpu::has_mwait() && !cpu::is_virtual(), Ordering::Relaxed);
    KERNEL_DOMAIN.set(Domain::new_kernel());
}

/// Queues the first thread before the scheduler runs.
pub fn start_first(this: &'static PerCpu, thread: Arc<Thread>) {
    this.queue.lock().insert(this, thread, false, time::now());
}

/// Turns the caller into the idle thread of its processor and schedules from
/// then on. `own_stack`: the caller's stack is given up.
pub fn run(this: &'static PerCpu, idle: Arc<Thread>) -> ! {
    cpu::interrupts_disable();
    idle.cpu
        .store(this.id.load(Ordering::Relaxed), Ordering::Relaxed);
    this.current
        .store(Arc::as_ptr(&idle).cast_mut(), Ordering::Relaxed);
    {
        let mut queue = this.queue.lock();
        // SAFETY: the idle thread is not visible to anyone else yet.
        unsafe { (*idle.state.get()).state = State::Running };
        queue.begin(this, idle, time::now());
    }
    this.online.store(true, Ordering::Release);
    ONLINE.fetch_or(this.bit(), Ordering::SeqCst);
    IDLE.fetch_or(this.bit(), Ordering::SeqCst);
    this.need_resched.store(true, Ordering::Relaxed);
    idle_loop()
}

/// Idle thread for the boot processor, which gives up its boot stack.
pub fn boot_idle() -> Arc<Thread> {
    Thread::new_idle(false)
}

/// Creates the idle thread of another processor; returns the stack on which
/// that processor starts.
pub fn prepare_idle(this: &PerCpu) -> u64 {
    let idle = Thread::new_idle(true);
    let top = idle.stack_top();
    *this.idle.lock() = Some(idle);
    top
}

pub fn take_idle(this: &PerCpu) -> Arc<Thread> {
    this.idle
        .lock()
        .take()
        .expect("prepared before the processor was started")
}

/// Sleeps in a kernel thread.
pub fn sleep(ns: u64) {
    sleep_until(time::now().saturating_add(ns));
}

/// Sleeps until a point in time; returns why it ended.
pub fn sleep_until(deadline: synordel_abi::Deadline) -> wait::Wake {
    let me = current();
    let token = me.arm();
    me.wait(token, deadline)
}
