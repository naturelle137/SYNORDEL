//! Tests that run inside the kernel (`core-selftest` on the command line).
//! One line per test: `test <name> ... ok`.

mod ipc;
mod memory;
mod scheduling;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::arch::{acpi, syscall};
use crate::mm::memory::Account;
use crate::object;
use crate::random;
use crate::sched::budget::Effective;
use crate::sched::{self, Thread};

/// What went wrong; the place is part of the text.
type Outcome = Result<(), &'static str>;

/// Fails the test if a condition does not hold.
macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            return Err(concat!(file!(), ":", line!(), ": ", stringify!($condition)));
        }
    };
}
use check;

/// Unwraps a result or fails the test.
macro_rules! ok {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(_) => return Err(concat!(file!(), ":", line!(), ": ", stringify!($result))),
        }
    };
}
use ok;

type Test = fn() -> Outcome;

const TESTS: &[(&str, Test)] = &[
    ("acpi-byte-code", || {
        if acpi::self_test() {
            Ok(())
        } else {
            Err("search")
        }
    }),
    ("syscall-return", || {
        if syscall::returns_to_ring_3() {
            Ok(())
        } else {
            Err("privilege bits of the selectors")
        }
    }),
    ("random-vector", || {
        if random::self_test() {
            Ok(())
        } else {
            Err("ChaCha20")
        }
    }),
    ("frames", memory::frames),
    ("frames-contiguous", memory::contiguous),
    ("heap", memory::heap),
    ("heap-parallel", memory::heap_parallel),
    ("memory-object", memory::object),
    ("memory-budget", memory::budget),
    ("mapping", memory::mapping),
    ("mapping-large-pages", memory::large_pages),
    ("mapping-protect", memory::protect_without_memory),
    ("mapping-budget", memory::region_budget),
    ("mapping-empty", memory::empty_mapping),
    ("mapping-random", memory::random_mappings),
    ("handles", ipc::handles),
    ("lease", ipc::lease),
    ("lease-overlap", ipc::overlapping_revocations),
    ("lease-budget", ipc::lease_budget),
    ("lease-operations", ipc::revoked_operations),
    ("lease-batch", memory::revoke_batch),
    ("memory-frame-lists", memory::frame_lists),
    ("emptied-lists", ipc::emptied_lists),
    ("channel", ipc::channel),
    ("channel-cycle", ipc::cycle),
    ("channel-return", ipc::cycle_by_return),
    ("channel-limit", ipc::cycle_limit),
    ("channel-nesting", ipc::nesting),
    ("port", ipc::port),
    ("port-budget", ipc::port_budget),
    ("call", ipc::call),
    ("timer", scheduling::timer),
    ("timer-closed", scheduling::timer_closed),
    ("timer-batches", scheduling::timer_batches),
    ("timer-crowds", scheduling::timer_crowds),
    ("sleep-accuracy", scheduling::accuracy),
    ("mutex", scheduling::mutex),
    ("wakeup", scheduling::wakeup),
    ("priority", scheduling::priority),
    ("minimum-share", scheduling::minimum_share),
    ("revoke-inheritance", scheduling::revoke_inheritance),
    ("ceiling", scheduling::ceiling),
    ("fairness", scheduling::fairness),
    ("deadline-budget", scheduling::deadline),
    ("inheritance", scheduling::inheritance),
    ("work-stealing", scheduling::stealing),
    ("affinity", scheduling::affinity),
    ("exits", scheduling::exits),
];

/// Runs all tests; returns whether all passed.
pub fn run() -> bool {
    let mut failed = 0;
    for (name, test) in TESTS {
        let before = object::count();
        let mut result = test();
        // Threads that have ended are freed by whoever runs next.
        if result.is_ok() && !settles(before) {
            result = Err("objects leaked");
        }
        match result {
            Ok(()) => crate::log!("test core-{name} ... ok"),
            Err(reason) => {
                failed += 1;
                crate::log!("test core-{name} ... FAILED: {reason}");
            }
        }
    }
    crate::log!(
        "{} of {} kernel tests passed",
        TESTS.len() - failed,
        TESTS.len()
    );
    failed == 0
}

/// Fails on purpose, to see what the report looks like: `core-crash=<kind>`.
pub fn crash(kind: &str) {
    #[expect(unconditional_recursion)]
    #[inline(never)]
    fn descend(depth: u64) -> u64 {
        let frame = core::hint::black_box([depth; 32]);
        descend(depth + 1) + frame[5]
    }
    match kind {
        // Runs into the guard area and from there into a double fault.
        "stack" => _ = descend(0),
        // SAFETY: nothing is mapped at the start of the kernel half.
        "read" => _ = unsafe { (0xffff_9000_0000_0000 as *const u64).read_volatile() },
        // SAFETY: the kernel's code is not writable, which is the point.
        "write" => unsafe { (run as *const () as *mut u8).write_volatile(0) },
        _ => panic!("asked for by the command line"),
    }
}

fn settles(objects: u32) -> bool {
    (0..200).any(|_| {
        let done = object::count() <= objects;
        if !done {
            sched::sleep(1_000_000);
        }
        done
    })
}

/// Counts finished helpers.
#[derive(Default)]
struct Done(AtomicU32);

impl Done {
    fn mark(&self) {
        self.0.fetch_add(1, Ordering::Release);
    }

    fn count(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    fn wait(&self, count: u32) -> Outcome {
        for _ in 0..10_000 {
            if self.count() >= count {
                return Ok(());
            }
            sched::sleep(1_000_000);
        }
        Err("helper threads did not finish")
    }
}

const NORMAL: Effective = Effective::DEFAULT;

/// Without a limit.
fn kernel_account() -> &'static Arc<Account> {
    &sched::kernel_domain().account
}

/// Starts a kernel thread. `argument` must stay valid until it is done.
fn spawn<T: Sync>(
    f: fn(&T),
    argument: &T,
    profile: Effective,
    affinity: u64,
) -> Result<Arc<Thread>, &'static str> {
    struct Start<T> {
        f: fn(&T),
        argument: *const T,
    }
    fn run<T>(start: usize) {
        // SAFETY: created by `spawn` for this thread alone.
        let start = unsafe { alloc::boxed::Box::from_raw(start as *mut Start<T>) };
        // SAFETY: promise of the test that called `spawn`.
        (start.f)(unsafe { &*start.argument });
    }
    let start = alloc::boxed::Box::new(Start { f, argument });
    let start = alloc::boxed::Box::into_raw(start) as usize;
    let thread =
        Thread::new_kernel("test", profile.clone(), run::<T>, start).map_err(|_| "new thread")?;
    thread.set_profile(profile, affinity);
    sched::start(thread.clone());
    Ok(thread)
}
