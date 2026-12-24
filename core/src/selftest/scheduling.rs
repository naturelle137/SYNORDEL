//! Clocks, waiting, scheduling.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use synordel_abi::{Class, Error, FOREVER, Packet, Profile, Rights, Syscall, signals};

use super::{Done, NORMAL, Outcome, check, kernel_account, ok, spawn};
use crate::arch::{cpu, percpu, time};
use crate::mm::aspace::{AddressSpace, Placement, Protection};
use crate::mm::memory::{Account, Memory};
use crate::mm::{PAGE, heap};
use crate::object::Handle;
use crate::object::channel::{self, Message};
use crate::object::domain::{Domain, Name};
use crate::object::lease::{Lease, LeaseNode};
use crate::object::port::Port;
use crate::object::timer::Timer;
use crate::sched::budget::Effective;
use crate::sched::timerq;
use crate::sched::wait::Wake;
use crate::sched::{self, Entry, Thread};
use crate::sync::{Mutex, SpinLock};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1000 * MS;
/// The second processor if there is one: the tests' main thread stays off it.
fn quiet_cpu() -> u64 {
    if percpu::count() > 1 { 2 } else { 1 }
}

pub fn timer() -> Outcome {
    let timer = ok!(Timer::new(kernel_account()));
    let owner = Handle::new(timer.clone(), Rights::ALL, None);
    let port = ok!(Port::new(kernel_account()));
    let _port_owner = Handle::new(port.clone(), Rights::ALL, None);
    let mut out = [Packet::default()];
    let mut expect = |after: u64| -> Outcome {
        ok!(port.watch(owner.object(), None, 1, signals::SIGNALED));
        ok!(port.wait(&mut out, time::now() + 2_000 * MS, None));
        check!(time::now() >= after);
        Ok(())
    };
    let start = time::now();
    ok!(timer.set(start + 3 * MS, 0));
    expect(start + 3 * MS)?;
    // In the past: at once. The setting clears the signal.
    ok!(timer.set(1, 0));
    expect(0)?;
    check!(timer.set(0, 10) == Err(Error::Invalid));
    // Periodic, in phase.
    let start = time::now() + MS;
    ok!(timer.set(start, 2 * MS));
    for round in 0..5 {
        expect(start + round * 2 * MS)?;
        timer.header.signals.assign(signals::SIGNALED, 0);
    }
    timer.cancel();
    timer.header.signals.assign(signals::SIGNALED, 0);
    sched::sleep(5 * MS);
    check!(timer.header.signals.bits() & signals::SIGNALED == 0);
    // Goes while armed.
    ok!(timer.set(time::now() + MS, MS));
    Ok(())
}

/// A thread that has looked a timer up may set it after another one has closed
/// the last capability. Nobody can cancel that setting any more.
pub fn timer_closed() -> Outcome {
    let before = heap::held();
    for _ in 0..5000 {
        let timer = ok!(Timer::new(kernel_account()));
        drop(Handle::new(timer.clone(), Rights::ALL, None));
        ok!(timer.set(FOREVER - 1, SECOND));
    }
    check!(heap::held() < before + 64 * PAGE);
    Ok(())
}

/// Many timers at the same moment, or many who watch one: a single interrupt
/// serves a part of them, others the rest.
pub fn timer_batches() -> Outcome {
    let signaled = |timer: &Arc<Timer>| timer.header.signals.bits() & signals::SIGNALED != 0;
    let mut timers = Vec::new();
    for _ in 0..200 {
        timers.push(ok!(Timer::new(kernel_account())));
    }
    let crowded = ok!(Timer::new(kernel_account()));
    let watched = Handle::new(crowded.clone(), Rights::ALL, None);
    let port = ok!(Port::new(kernel_account()));
    let _owner = Handle::new(port.clone(), Rights::ALL, None);
    for key in 0..200 {
        ok!(port.watch(watched.object(), None, key, signals::SIGNALED));
    }
    let mut packets = [Packet::default(); 200];
    // As the interrupt handler does it.
    let interrupts = cpu::interrupts_disable();
    let this = percpu::this();
    let set = timers.iter().try_for_each(|timer| timer.set(1, 0));
    timerq::expire(this);
    let first = timers.iter().filter(|timer| signaled(timer)).count();
    while timers.iter().any(|timer| !signaled(timer)) {
        timerq::expire(this);
    }
    let set = set.and(crowded.set(1, 0));
    timerq::expire(this);
    let told = port.wait(&mut packets, 0, None);
    cpu::interrupts_restore(interrupts);
    ok!(set);
    check!(first > 0 && first <= 64);
    let mut told = ok!(told);
    check!(told > 0 && told <= 64);
    while told < 200 {
        told += ok!(port.wait(&mut packets, time::now() + 5_000 * MS, None));
    }
    Ok(())
}

/// An expiry does not take much longer because many watch the timer for
/// something else: its time in the interrupt handler is nobody's.
pub fn timer_crowds() -> Outcome {
    let port = ok!(Port::new(kernel_account()));
    let _owner = Handle::new(port.clone(), Rights::ALL, None);
    let mut timers = Vec::new();
    for _ in 0..60 {
        let timer = ok!(Timer::new(kernel_account()));
        timers.push(Handle::new(timer, Rights::ALL, None));
    }
    let expire = || -> Result<u64, &'static str> {
        let mut best = u64::MAX;
        for _ in 0..30 {
            let interrupts = cpu::interrupts_disable();
            let set = timers.iter().try_for_each(|timer| {
                let timer: Arc<Timer> = timer.typed()?;
                timer.set(1, 0)
            });
            let start = time::now();
            timerq::expire(percpu::this());
            best = best.min(time::now() - start);
            cpu::interrupts_restore(interrupts);
            ok!(set);
        }
        Ok(best)
    };
    let alone = expire()?;
    for key in 0..1024 {
        for timer in &timers {
            ok!(port.watch(timer.object(), None, key, signals::USER_MASK));
        }
    }
    let crowded = expire()?;
    crate::log!("bench expire-60-timers {alone} ns, watched {crowded} ns");
    check!(crowded < 16 * alone);
    Ok(())
}

/// Never early; the median lateness is reported and bounded.
pub fn accuracy() -> Outcome {
    let mut late: Vec<u64> = Vec::new();
    for round in 0..200 {
        let deadline = time::now() + 100_000 + round * 1000;
        check!(sched::sleep_until(deadline) == Wake::TimedOut);
        let now = time::now();
        check!(now >= deadline);
        late.push(now - deadline);
    }
    late.sort_unstable();
    crate::log!("bench timer-lateness-median {} ns", late[100]);
    crate::log!("bench timer-lateness-p95 {} ns", late[190]);
    check!(late[100] < 500_000);
    Ok(())
}

pub fn mutex() -> Outcome {
    #[derive(Default)]
    struct Shared {
        done: Done,
        inside: AtomicU32,
    }
    static COUNTER: Mutex<u64> = Mutex::new(0);
    *COUNTER.lock() = 0;
    let shared = Shared::default();
    for _ in 0..8 {
        spawn(
            |shared: &Shared| {
                for round in 0..2000 {
                    let mut counter = COUNTER.lock();
                    assert_eq!(shared.inside.fetch_add(1, Ordering::SeqCst), 0);
                    *counter += 1;
                    if round % 64 == 0 {
                        // Others have to sleep now.
                        sched::yield_now();
                    }
                    shared.inside.fetch_sub(1, Ordering::SeqCst);
                }
                shared.done.mark();
            },
            &shared,
            NORMAL,
            0,
        )?;
    }
    shared.done.wait(8)?;
    check!(*COUNTER.lock() == 16_000);
    Ok(())
}

/// Two threads on different processors wake each other as fast as they can:
/// a lost wake-up would hang.
pub fn wakeup() -> Outcome {
    struct Side {
        thread: SpinLock<Option<(Arc<Thread>, sched::wait::WaitToken)>>,
        turns: AtomicU64,
    }
    struct Shared {
        sides: [Side; 2],
        done: Done,
    }
    fn play(shared: &Shared, me: usize) {
        let (own, other) = (&shared.sides[me], &shared.sides[1 - me]);
        for turn in 1..=5000u64 {
            other.turns.store(turn, Ordering::SeqCst);
            if let Some((thread, token)) = other.thread.lock().take() {
                thread.wake(token, Wake::Signaled);
            }
            loop {
                let this = sched::current();
                let token = this.arm();
                *own.thread.lock() = Some((this.clone(), token));
                if own.turns.load(Ordering::SeqCst) >= turn {
                    *own.thread.lock() = None;
                    this.disarm(token);
                    break;
                }
                this.wait(token, FOREVER);
            }
        }
        shared.done.mark();
    }
    let side = || Side {
        thread: SpinLock::new(None),
        turns: AtomicU64::new(0),
    };
    let shared = Shared {
        sides: [side(), side()],
        done: Done::default(),
    };
    spawn(|s: &Shared| play(s, 0), &shared, NORMAL, 1)?;
    spawn(|s: &Shared| play(s, 1), &shared, NORMAL, quiet_cpu())?;
    shared.done.wait(2)
}

/// Spinning threads that count their share of time.
#[derive(Default)]
struct Spinners {
    stop: AtomicBool,
    done: Done,
}

fn spin(shared: &Spinners) {
    while !shared.stop.load(Ordering::Relaxed) {
        cpu::pause();
    }
    shared.done.mark();
}

/// Computes like `spin`, but sleeps for a moment every 15 ms.
fn spin_and_nap(shared: &Spinners) {
    let mut since = time::now();
    while !shared.stop.load(Ordering::Relaxed) {
        cpu::pause();
        if time::now() >= since + 15 * MS {
            sched::sleep(20_000);
            since = time::now();
        }
    }
    shared.done.mark();
}

/// What competing threads got.
struct Contest {
    /// Processor time of each thread.
    used: Vec<u64>,
    /// Length of the measurement and the part the host left to us.
    elapsed: u64,
    available: u64,
}

impl Contest {
    /// Shares in parts per thousand of what all of them got.
    fn shares(&self) -> Vec<u64> {
        let total = self.used.iter().sum::<u64>().max(1);
        self.used.iter().map(|u| u * 1000 / total).collect()
    }
}

/// Counters of a processor and of threads on it, read by a thread there. Only
/// the processor itself knows what the host has taken from it: read from
/// outside, a stretch in which it is stopped right now would count as time of
/// whoever is running.
struct Reading<'a> {
    cpu: &'static percpu::PerCpu,
    threads: &'a [Arc<Thread>],
    used: SpinLock<Vec<u64>>,
    /// Time the processor had, and the time of day.
    available: AtomicU64,
    now: AtomicU64,
    done: Done,
}

impl Reading<'_> {
    fn take(
        cpu: &'static percpu::PerCpu,
        bit: u64,
        threads: &[Arc<Thread>],
    ) -> Result<(Vec<u64>, u64, u64), &'static str> {
        let reading = Reading {
            cpu,
            threads,
            used: SpinLock::new(Vec::with_capacity(threads.len())),
            available: AtomicU64::new(0),
            now: AtomicU64::new(0),
            done: Done::default(),
        };
        // Before everybody who competes, except for budgets that end soon.
        spawn(
            Reading::read,
            &reading,
            Effective::level(Class::Interactive, 15),
            bit,
        )?;
        // Without a limit, as the thread uses what is on this stack.
        while reading.done.wait(1).is_err() {}
        let used = core::mem::take(&mut *reading.used.lock());
        Ok((
            used,
            reading.available.load(Ordering::Relaxed),
            reading.now.load(Ordering::Relaxed),
        ))
    }

    /// The change to this thread has charged everybody before it.
    fn read(&self) {
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        self.used
            .lock()
            .extend(self.threads.iter().map(|thread| load(&thread.cpu_ns)));
        let available = load(&self.cpu.busy_ns) + load(&self.cpu.idle_ns);
        self.available.store(available, Ordering::Relaxed);
        self.now.store(time::now(), Ordering::Relaxed);
        self.done.mark();
    }
}

/// Lets threads with these profiles compete for one processor until they had
/// about `ms` of it: a busy host may give a virtual machine very little.
fn compete(profiles: &[Effective], ms: u64) -> Result<Contest, &'static str> {
    let threads: Vec<_> = profiles
        .iter()
        .map(|profile| (spin as fn(&Spinners), profile.clone()))
        .collect();
    compete_as(&threads, ms)
}

/// How a thread computes, and its profile.
type Competitor = (fn(&Spinners), Effective);

/// Same with threads that compute in their own way.
fn compete_as(competitors: &[Competitor], ms: u64) -> Result<Contest, &'static str> {
    let shared = Spinners::default();
    let bit = quiet_cpu();
    let cpu = ok!(percpu::get(bit.trailing_zeros() as usize).ok_or(()));
    let mut threads = Vec::new();
    for (body, profile) in competitors {
        threads.push(spawn(*body, &shared, profile.clone(), bit)?);
    }
    sched::sleep(5 * MS);
    let (before, start, since) = Reading::take(cpu, bit, &threads)?;
    let (after, available, elapsed) = loop {
        sched::sleep(ms * MS / 4);
        let (after, available, now) = Reading::take(cpu, bit, &threads)?;
        let (available, elapsed) = (available - start, now - since);
        if available >= ms * MS || elapsed >= 20_000 * MS {
            break (after, available, elapsed);
        }
    };
    shared.stop.store(true, Ordering::Relaxed);
    shared.done.wait(competitors.len() as u32)?;
    Ok(Contest {
        used: after
            .iter()
            .zip(&before)
            .map(|(a, b)| a.saturating_sub(*b))
            .collect(),
        elapsed,
        available,
    })
}

pub fn priority() -> Outcome {
    let level = Effective::level;
    // The higher rank has the processor but for the minimum share.
    let contest = compete(&[level(Class::Normal, 8), level(Class::Normal, 9)], 200)?;
    check!(contest.shares()[0] < 200);
    let contest = compete(&[level(Class::Background, 15), level(Class::Normal, 0)], 50)?;
    check!(contest.used[0] == 0);
    let contest = compete(
        &[level(Class::Interactive, 0), level(Class::Normal, 15)],
        200,
    )?;
    check!(contest.shares()[1] < 200);
    Ok(())
}

/// An interactive thread that computes without end does not keep a normal one
/// from its processor, also when that arrives later. Background gets nothing.
pub fn minimum_share() -> Outcome {
    let level = Effective::level;
    let hog = level(Class::Interactive, 8);
    let mut share = Vec::new();
    // As in `fairness`, a busy host may spoil a measurement.
    for _ in 0..5 {
        share = compete(&[NORMAL, hog.clone()], 400)?.shares();
        crate::log!("minimum share: {share:?} of 1000");
        if (60..=160).contains(&share[0]) {
            break;
        }
    }
    check!((60..=160).contains(&share[0]));
    // Being preempted again and again does not start the wait anew: here the
    // higher rank leaves the processor for a moment before the share is due.
    for _ in 0..5 {
        share = compete_as(&[(spin, NORMAL), (spin_and_nap, hog.clone())], 400)?.shares();
        crate::log!("minimum share beside a napping thread: {share:?} of 1000");
        if (60..=160).contains(&share[0]) {
            break;
        }
    }
    check!((60..=160).contains(&share[0]));
    // Several starved threads share it; background has no part in it.
    let contest = compete(
        &[
            NORMAL,
            level(Class::Normal, 4),
            level(Class::Background, 8),
            hog.clone(),
        ],
        400,
    )?;
    check!(contest.used[0] > 0 && contest.used[1] > 0);
    check!(contest.used[2] == 0);
    check!(contest.shares()[3] > 800);
    // The hog has the processor to itself and no timer set when the other
    // thread is woken for it, from another processor if there is one.
    let bit = quiet_cpu();
    let (first, later) = (Spinners::default(), Spinners::default());
    spawn(|s: &Spinners| spin(s), &first, hog, bit)?;
    sched::sleep(30 * MS);
    let thread = spawn(|s: &Spinners| spin(s), &later, NORMAL, bit)?;
    let start = time::now();
    while thread.cpu_ns.load(Ordering::Relaxed) == 0 && time::now() < start + 2 * SECOND {
        sched::sleep(5 * MS);
    }
    let ran = thread.cpu_ns.load(Ordering::Relaxed) > 0;
    first.stop.store(true, Ordering::Relaxed);
    later.stop.store(true, Ordering::Relaxed);
    first.done.wait(1)?;
    later.done.wait(1)?;
    check!(ran);
    Ok(())
}

/// A revocation waits for the mappings of a borrower, whose thread of the
/// lowest rank holds them: it runs with the rank of the one that revokes.
pub fn revoke_inheritance() -> Outcome {
    struct Shared {
        space: Arc<AddressSpace>,
        lease: Arc<Lease>,
        held: Done,
        spinners: Spinners,
        revoked: Done,
        done: Done,
    }
    let account = Arc::new(Account::new(0));
    let space = ok!(AddressSpace::new(account.clone()));
    let memory = ok!(Memory::new(PAGE, true, &account));
    let node = ok!(LeaseNode::new(None, &account));
    let anywhere = Placement {
        address: 0,
        fixed: false,
    };
    let read = Protection {
        read: true,
        ..Protection::default()
    };
    let lease = Some(node.clone());
    ok!(space.map(memory, 0, PAGE, anywhere, read, read, lease));
    let shared = Shared {
        space: space.clone(),
        lease: ok!(Lease::new(node)),
        held: Done::default(),
        spinners: Spinners::default(),
        revoked: Done::default(),
        done: Done::default(),
    };
    let bit = quiet_cpu();
    let background = Effective::level(Class::Background, 0);
    let borrower = spawn(
        |shared: &Shared| {
            let held = shared.space.hold();
            shared.held.mark();
            time::spin(5 * MS);
            drop(held);
            shared.done.mark();
        },
        &shared,
        background.clone(),
        bit,
    )?;
    shared.held.wait(1)?;
    spawn(|s: &Shared| spin(&s.spinners), &shared, NORMAL, bit)?;
    sched::sleep(2 * MS);
    spawn(
        |shared: &Shared| {
            shared.lease.revoke();
            shared.revoked.mark();
        },
        &shared,
        Effective::level(Class::Interactive, 8),
        bit,
    )?;
    // Without the loan the holder would never run again.
    let revoked = shared.revoked.wait(1);
    let level = borrower.effective().level;
    shared.spinners.stop.store(true, Ordering::Relaxed);
    shared.spinners.done.wait(1)?;
    shared.done.wait(1)?;
    shared.revoked.wait(1)?;
    revoked?;
    check!(level == background.level);
    space.close();
    Ok(())
}

/// Threads of a background domain start in background and get above it only
/// with the authority.
pub fn ceiling() -> Outcome {
    let ceiling = Effective::ceiling(true);
    let domain = ok!(Domain::new(Name::new("low"), 0, 0, ceiling));
    let thread = ok!(Thread::new_user(Name::new("main"), &domain));
    let _owner = Handle::new(thread.clone(), Rights::ALL, None);
    check!(thread.effective().level == Effective::level(Class::Background, 8).level);
    let profile = |class, priority| Profile {
        class: class as u32,
        priority,
        period_ns: 0,
        budget_ns: 0,
        affinity: 0,
    };
    let top = profile(Class::Background, 15);
    check!(Effective::from_profile(&top, false, ceiling).is_ok());
    for above in [profile(Class::Normal, 0), profile(Class::Normal, 8)] {
        let refused = Effective::from_profile(&above, false, ceiling);
        check!(refused.err() == Some(Error::Denied));
        check!(Effective::from_profile(&above, true, ceiling).is_ok());
    }
    Ok(())
}

pub fn fairness() -> Outcome {
    // The host may take the processor away in the middle of somebody's slice;
    // a scheduler that is wrong fails every attempt.
    for _ in 0..5 {
        let share = compete(&[NORMAL, NORMAL, NORMAL, NORMAL], 400)?.shares();
        crate::log!("fairness: {share:?} of 1000");
        if share.iter().all(|s| (225..=275).contains(s)) {
            return Ok(());
        }
    }
    Err("unequal shares")
}

fn budgeted(period_ms: u64, budget_ms: u64) -> Result<Effective, Error> {
    let profile = Profile {
        class: Class::Deadline as u32,
        priority: 8,
        period_ns: period_ms * MS,
        budget_ns: budget_ms * MS,
        affinity: 0,
    };
    Effective::from_profile(&profile, true, Effective::ceiling(false))
}

/// A host that stops a virtual processor for long without calling it stolen
/// time spoils a measurement; a wrong scheduler spoils every one.
fn expect_budgets(budgets: &[(u64, u64)], rival: Effective) -> Outcome {
    let mut result = Ok(());
    for _ in 0..5 {
        result = measure_budgets(budgets, rival.clone());
        if result.is_ok() {
            break;
        }
    }
    result
}

/// Deadline threads (period and budget in ms) against a better normal or
/// interactive thread: each gets its budget in every period and not more.
fn measure_budgets(budgets: &[(u64, u64)], rival: Effective) -> Outcome {
    let mut profiles = Vec::new();
    for &(period, budget) in budgets {
        profiles.push(ok!(budgeted(period, budget)));
    }
    profiles.push(rival);
    let contest = compete(&profiles, 400)?;
    crate::log!(
        "deadline {budgets:?} ms: {:?} us in {} us, {} us available",
        contest.used.iter().map(|u| u / 1000).collect::<Vec<_>>(),
        contest.elapsed / 1000,
        contest.available / 1000
    );
    let (mut least, mut most_together) = (0, 0);
    for (&(period, budget), &used) in budgets.iter().zip(&contest.used) {
        // Periods at both ends are cut.
        let most = contest.elapsed * budget / period + 2 * budget * MS;
        check!(used <= most);
        most_together += most;
        // Whenever the host lets us run, they come first; periods it leaves
        // out completely are lost.
        least += contest.available * budget / period;
    }
    let used: u64 = contest.used[..budgets.len()].iter().sum();
    let budget: u64 = budgets.iter().map(|(_, budget)| budget * MS).sum();
    check!(used + 2 * budget >= least * 9 / 10);
    // The rest goes to the rival.
    let rest = contest.available.saturating_sub(most_together);
    check!(contest.used[budgets.len()] >= rest * 9 / 10);
    Ok(())
}

pub fn deadline() -> Outcome {
    expect_budgets(&[(10, 3)], Effective::level(Class::Normal, 15))?;
    // Below the thread that measures, which may share the processor.
    expect_budgets(&[(10, 2), (20, 8)], Effective::level(Class::Interactive, 7))?;
    // Admission.
    let mut held = Vec::new();
    while let Ok(profile) = budgeted(10, 5) {
        held.push(profile);
        check!(held.len() <= 128);
    }
    check!(held.len() as u32 == percpu::count() * 800 / 500);
    drop(held);
    check!(budgeted(10, 5).is_ok());
    check!(budgeted(10, 11).is_err());
    let ceiling = Effective::ceiling(false);
    let unprivileged = Profile {
        class: Class::Interactive as u32,
        priority: 8,
        period_ns: 0,
        budget_ns: 0,
        affinity: 0,
    };
    check!(Effective::from_profile(&unprivileged, false, ceiling).err() == Some(Error::Denied));
    for (priority, allowed) in [(8, true), (9, false), (15, false)] {
        let normal = Profile {
            class: Class::Normal as u32,
            priority,
            ..unprivileged
        };
        check!(Effective::from_profile(&normal, false, ceiling).is_ok() == allowed);
        check!(Effective::from_profile(&normal, true, ceiling).is_ok());
    }
    Ok(())
}

/// A background server is held up by a normal thread until an interactive
/// client calls it.
pub fn inheritance() -> Outcome {
    struct Shared {
        server: Handle,
        spinners: Spinners,
        ready: Done,
        done: Done,
    }
    let bit = quiet_cpu();
    let ends = ok!(channel::create()).map(|e| Handle::new(e, Rights::ALL, None));
    let [client, server] = ends;
    let shared = Shared {
        server,
        spinners: Spinners::default(),
        ready: Done::default(),
        done: Done::default(),
    };
    let background = Effective::level(Class::Background, 0);
    let server = spawn(
        |shared: &Shared| {
            let end: channel::End = shared.server.typed().expect("a channel");
            let port = Port::new(kernel_account()).expect("memory");
            let _owner = Handle::new(port.clone(), Rights::ALL, None);
            port.watch(shared.server.object(), None, 0, signals::READABLE)
                .expect("watch");
            shared.ready.mark();
            port.wait(&mut [Packet::default()], FOREVER, None)
                .expect("packet");
            let request = end.read(64, 0).unwrap_or_else(|_| panic!("request"));
            // Some work with the caller's profile.
            time::spin(2 * MS);
            let answer = Message::from_kernel(request.bytes(), Vec::new()).expect("memory");
            end.write(answer, None).unwrap_or_else(|_| panic!("answer"));
            shared.done.mark();
        },
        &shared,
        background.clone(),
        bit,
    )?;
    shared.ready.wait(1)?;
    sched::sleep(MS);
    spawn(|s: &Shared| spin(&s.spinners), &shared, NORMAL, bit)?;
    sched::sleep(2 * MS);
    let end: channel::End = ok!(client.typed());
    let request = ok!(Message::from_kernel(&[1; 8], Vec::new()));
    let start = time::now();
    let answer = ok!(end.call(request, start + 5_000 * MS, None).map_err(|_| ()));
    let elapsed = time::now() - start;
    let level = server.effective().level;
    shared.spinners.stop.store(true, Ordering::Relaxed);
    shared.spinners.done.wait(1)?;
    shared.done.wait(1)?;
    check!(answer.is_ok());
    crate::log!("inheritance: answer after {} us", elapsed / 1000);
    // Given back with the answer.
    check!(level == background.level);
    Ok(())
}

/// As many busy threads as processors: none may stay idle, although all of
/// them start on one.
pub fn stealing() -> Outcome {
    let count = percpu::count();
    let shared = Spinners::default();
    for _ in 0..count {
        let thread = spawn(spin, &shared, NORMAL, 1)?;
        thread.set_profile(NORMAL, 0);
    }
    sched::sleep(50 * MS);
    let idle = || -> u64 { percpu::all().map(|c| sched::processor_time(c).1).sum() };
    let (before, start) = (idle(), time::now());
    sched::sleep(100 * MS);
    let unused = (idle() - before) * 100 / (time::now() - start);
    shared.stop.store(true, Ordering::Relaxed);
    shared.done.wait(count)?;
    crate::log!("work stealing: {unused} percent of one of {count} processors unused");
    check!(unused <= 5);
    Ok(())
}

pub fn affinity() -> Outcome {
    struct Shared {
        wrong: AtomicU32,
        done: Done,
    }
    let shared = Shared {
        wrong: AtomicU32::new(0),
        done: Done::default(),
    };
    let count = percpu::count();
    for index in 0..count {
        spawn(
            |shared: &Shared| {
                let me = sched::current();
                for round in 0..200u32 {
                    let bit = 1 << (round % percpu::count());
                    me.set_profile(NORMAL, bit);
                    sched::yield_now();
                    if percpu::Pinned::new().cpu().bit() != bit {
                        shared.wrong.fetch_add(1, Ordering::Relaxed);
                    }
                }
                shared.done.mark();
            },
            &shared,
            NORMAL,
            1 << index,
        )?;
    }
    shared.done.wait(count)?;
    check!(shared.wrong.load(Ordering::Relaxed) == 0);
    Ok(())
}

/// Threads of ring 3 that have ended must not load the tables of their domain
/// again: they may be preempted on their way out while the last one of them
/// frees these tables.
pub fn exits() -> Outcome {
    /// `1: pause; cmp dword ptr [rdi], 0; je 1b; mov eax, 26; syscall`: waits
    /// for the word at rdi, then ends the thread.
    const CODE: &[u8] = b"\xf3\x90\x83\x3f\x00\x74\xf9\xb8\x1a\x00\x00\x00\x0f\x05";
    const _: () = assert!(Syscall::ThreadExit as u32 == 26);
    let read = Protection {
        read: true,
        ..Protection::default()
    };
    let execute = Protection {
        execute: true,
        ..read
    };
    let domain = ok!(Domain::new(
        Name::new("exits"),
        0,
        0,
        Effective::ceiling(false)
    ));
    let memory = ok!(Memory::new(2 * PAGE, false, &domain.account));
    ok!(memory.write(0, CODE));
    let map = |page: u64, protection| {
        let placement = Placement {
            address: 0,
            fixed: false,
        };
        let memory = memory.clone();
        let space = &domain.space;
        space.map(
            memory,
            page * PAGE,
            PAGE,
            placement,
            protection,
            protection,
            None,
        )
    };
    let (code, word) = (ok!(map(0, execute)), ok!(map(1, read)));
    let entry = Entry {
        address: code,
        stack: code,
        arguments: [word, 0],
    };
    let mut threads = Vec::new();
    for _ in 0..4 {
        threads.push(ok!(Thread::new_user(Name::new("exits"), &domain)));
    }
    ok!(domain.start(&threads[0], entry, None).map_err(|_| ()));
    for thread in &threads[1..] {
        ok!(domain.start_thread(thread, entry));
    }
    ok!(memory.write(PAGE, &[1]));
    let port = ok!(Port::new(kernel_account()));
    let _owner = Handle::new(port.clone(), Rights::ALL, None);
    let ended = Handle::new(domain.clone(), Rights::ALL, None);
    ok!(port.watch(ended.object(), None, 0, signals::TERMINATED));
    ok!(port.wait(&mut [Packet::default()], time::now() + 20_000 * MS, None));
    check!(threads.iter().all(|t| t.detached.load(Ordering::Acquire)));
    // Nor is there anything to unmap: the tables may be somebody else's now.
    check!(domain.space.unmap(code, PAGE) == Err(Error::BadState));
    Ok(())
}
