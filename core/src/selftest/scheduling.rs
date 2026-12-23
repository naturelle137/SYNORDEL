//! Clocks, waiting, scheduling.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use synordel_abi::{Class, Error, FOREVER, Profile, Rights, signals};

use super::{Done, NORMAL, Outcome, check, ok, spawn};
use crate::arch::{cpu, percpu, time};
use crate::object::Handle;
use crate::object::channel::{self, Message};
use crate::object::port::Port;
use crate::object::timer::Timer;
use crate::sched::budget::Effective;
use crate::sched::wait::Wake;
use crate::sched::{self, Thread};
use crate::sync::{Mutex, SpinLock};

const MS: u64 = 1_000_000;
/// The second processor if there is one: the tests' main thread stays off it.
fn quiet_cpu() -> u64 {
    if percpu::count() > 1 { 2 } else { 1 }
}

pub fn timer() -> Outcome {
    let timer = ok!(Timer::new());
    let owner = Handle::new(timer.clone(), Rights::ALL, None);
    let port = ok!(Port::new());
    let _port_owner = Handle::new(port.clone(), Rights::ALL, None);
    let mut out = [synordel_abi::Packet::default()];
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
    let side = || Side { thread: SpinLock::new(None), turns: AtomicU64::new(0) };
    let shared = Shared { sides: [side(), side()], done: Done::default() };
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

/// Lets the threads compete for `ms` and returns their processor time in
/// parts per thousand of the processor's busy time.
fn compete(profiles: &[Effective], ms: u64) -> Result<Vec<u64>, &'static str> {
    let shared = Spinners::default();
    let bit = quiet_cpu();
    let mut threads = Vec::new();
    for profile in profiles {
        threads.push(spawn(spin, &shared, profile.clone(), bit)?);
    }
    sched::sleep(5 * MS);
    let read = |t: &Arc<Thread>| {
        sched::account_all();
        t.cpu_ns.load(Ordering::Relaxed)
    };
    let before: Vec<u64> = threads.iter().map(read).collect();
    sched::sleep(ms * MS);
    let used: Vec<u64> = threads.iter().zip(&before).map(|(t, b)| read(t) - b).collect();
    shared.stop.store(true, Ordering::Relaxed);
    shared.done.wait(profiles.len() as u32)?;
    let total: u64 = used.iter().sum::<u64>().max(1);
    Ok(used.iter().map(|u| u * 1000 / total).collect())
}

pub fn priority() -> Outcome {
    let level = Effective::level;
    let share = compete(&[level(Class::Normal, 8), level(Class::Normal, 9)], 50)?;
    check!(share[0] == 0 && share[1] == 1000);
    let share = compete(&[level(Class::Background, 15), level(Class::Normal, 0)], 50)?;
    check!(share[0] == 0);
    let share = compete(&[level(Class::Interactive, 0), level(Class::Normal, 15)], 50)?;
    check!(share[1] == 0);
    Ok(())
}

/// Measures shares until they lie in the expected ranges. The host may take
/// the processor away from a virtual machine in the middle of somebody's
/// slice; a scheduler that is wrong fails every attempt.
fn expect_shares(
    name: &str,
    profiles: &[Effective],
    expected: &[core::ops::RangeInclusive<u64>],
) -> Result<bool, &'static str> {
    for _ in 0..8 {
        let share = compete(profiles, 400)?;
        crate::log!("{name}: {share:?} of 1000");
        if share.iter().zip(expected).all(|(s, e)| e.contains(s)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn fairness() -> Outcome {
    let expected = [const { 230..=270 }; 4];
    check!(expect_shares("fairness", &[NORMAL, NORMAL, NORMAL, NORMAL], &expected)?);
    Ok(())
}

fn budgeted(period_ms: u64, budget_ms: u64) -> Result<Effective, Error> {
    let profile = Profile {
        class: Class::Deadline as u32,
        priority: 8,
        period_ns: period_ms * MS,
        budget_ns: budget_ms * MS,
        affinity: 0,
    };
    Effective::from_profile(&profile, true)
}

pub fn deadline() -> Outcome {
    // Alone against a better normal thread: exactly its budget.
    check!(expect_shares(
        "deadline 3/10 ms",
        &[ok!(budgeted(10, 3)), Effective::level(Class::Normal, 15)],
        &[285..=315, 685..=715],
    )?);
    // Two of them, ahead of an interactive thread.
    check!(expect_shares(
        "deadline 2/10 and 8/20 ms",
        &[
            ok!(budgeted(10, 2)),
            ok!(budgeted(20, 8)),
            Effective::level(Class::Interactive, 15),
        ],
        &[185..=215, 385..=415, 385..=415],
    )?);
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
    let unprivileged = Profile {
        class: Class::Interactive as u32,
        priority: 8,
        period_ns: 0,
        budget_ns: 0,
        affinity: 0,
    };
    check!(Effective::from_profile(&unprivileged, false).err() == Some(Error::Denied));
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
            let port = Port::new().expect("memory");
            let _owner = Handle::new(port.clone(), Rights::ALL, None);
            port.watch(shared.server.object(), None, 0, signals::READABLE).expect("watch");
            shared.ready.mark();
            port.wait(&mut [synordel_abi::Packet::default()], FOREVER, None).expect("packet");
            let request = end.read(64, 0).unwrap_or_else(|_| panic!("request"));
            // Some work with the caller's profile.
            time::spin(2 * MS);
            let answer = Message::from_kernel(request.bytes(), Vec::new()).expect("memory");
            end.write(answer).unwrap_or_else(|_| panic!("answer"));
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
    let answer = ok!(end.call(request, start + 500 * MS, None).map_err(|_| ()));
    let elapsed = time::now() - start;
    let level = server.effective().level;
    shared.spinners.stop.store(true, Ordering::Relaxed);
    shared.spinners.done.wait(1)?;
    shared.done.wait(1)?;
    check!(answer.is_ok());
    crate::log!("inheritance: answer after {} us", elapsed / 1000);
    check!(elapsed < 100 * MS);
    // Given back with the answer.
    check!(level == background.level);
    Ok(())
}

/// More work than one processor can do spreads over all of them.
pub fn stealing() -> Outcome {
    let count = percpu::count();
    let shared = Spinners::default();
    let mut threads = Vec::new();
    for _ in 0..count {
        threads.push(spawn(spin, &shared, NORMAL, 0)?);
    }
    sched::sleep(20 * MS);
    sched::account_all();
    let before: Vec<u64> = threads.iter().map(|t| t.cpu_ns.load(Ordering::Relaxed)).collect();
    let start = time::now();
    sched::sleep(100 * MS);
    sched::account_all();
    let elapsed = time::now() - start;
    let used: Vec<u64> = threads
        .iter()
        .zip(&before)
        .map(|(t, b)| (t.cpu_ns.load(Ordering::Relaxed) - b) * 100 / elapsed)
        .collect();
    shared.stop.store(true, Ordering::Relaxed);
    shared.done.wait(count)?;
    crate::log!("work stealing: {used:?} percent on {count} processors");
    check!(used.iter().all(|u| *u > 80));
    Ok(())
}

pub fn affinity() -> Outcome {
    struct Shared {
        wrong: AtomicU32,
        done: Done,
    }
    let shared = Shared { wrong: AtomicU32::new(0), done: Done::default() };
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
