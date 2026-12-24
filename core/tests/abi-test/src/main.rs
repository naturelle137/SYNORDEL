//! Exercises every system call of Synordel Core from ring 3, in the place of
//! `init` (`cargo xtask test abi`). Uses nothing but the binary interface.
//!
//! The program is its own child: other domains run the same image and find
//! their part in the second start argument.
#![no_std]
#![no_main]

mod bench;
mod child;
mod devices;
mod domains;
mod ipc;
mod memory;
mod objects;
mod stress;
mod support;
mod sys;

use core::arch::naked_asm;
use core::fmt::Write;

use support::{Buffer, Env, Outcome};
use sys::*;

/// Fails the test if a condition does not hold.
#[macro_export]
macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            return Err(concat!(file!(), ":", line!(), ": ", stringify!($condition)));
        }
    };
}

/// Unwraps a result or fails the test.
#[macro_export]
macro_rules! ok {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => {
                $crate::support::remember(error);
                return Err(concat!(file!(), ":", line!(), ": ", stringify!($result)));
            }
        }
    };
}

/// The kernel starts a program like a function with the startup channel in
/// rdi and the argument of `domain_start` in rsi.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn _start() -> ! {
    naked_asm!(
        "xor ebp, ebp",
        "and rsp, -16",
        "call {start}",
        "ud2",
        start = sym start,
    )
}

extern "C" fn start(channel: u64, part: u64) -> ! {
    if part != 0 {
        child::run(channel, part);
    }
    let env = Env::receive(channel);
    let failed = run(&env);
    let _ = domain_exit(u64::from(failed != 0));
    unreachable!()
}

type Test = fn(&Env) -> Outcome;

const TESTS: &[(&str, Test)] = &[
    ("startup", objects::startup),
    ("registers", objects::registers),
    ("unknown-calls", objects::unknown),
    ("handles", objects::handles),
    ("authority", objects::authority),
    ("signals", objects::signals),
    ("lease", objects::lease),
    ("clock", objects::clock),
    ("random", objects::random),
    ("log", objects::log),
    ("info", objects::statistics),
    ("memory", memory::object),
    ("memory-map", memory::map),
    ("memory-protect", memory::protect),
    ("memory-slice", memory::slice),
    ("memory-revoked", memory::revoked_while_mapping),
    ("copy-revoked", memory::revoked_while_copying),
    ("memory-large", memory::large),
    ("memory-exhausted", memory::exhausted),
    ("channel", ipc::messages),
    ("channel-handles", ipc::transfers),
    ("channel-faults", ipc::faults),
    ("channel-cycle", ipc::cycle),
    ("channel-moves", ipc::moves),
    ("call", ipc::call),
    ("call-ends", ipc::call_ends),
    ("port", ipc::port),
    ("port-watch", ipc::watch),
    ("timer", ipc::timer),
    ("timer-periodic", ipc::periodic_timer),
    ("lease-operations", ipc::revoked_operations),
    ("futex", ipc::futex),
    ("futex-memory", ipc::futex_memory),
    ("threads", domains::threads),
    ("thread-errors", domains::thread_errors),
    ("profiles", domains::profiles),
    ("thread-local", domains::thread_local),
    ("extended-state", domains::extended_state),
    ("domains", domains::domains),
    ("domain-errors", domains::domain_errors),
    ("domain-limits", domains::limits),
    ("faults", domains::faults),
    ("revocation", domains::revocation),
    ("ceiling", domains::ceiling),
    ("observer-places", domains::observer_places),
    ("shared-futex", domains::shared_futex),
    ("shootdown", domains::shootdown),
    ("io-ports", devices::io_ports),
    ("line-interrupt", devices::line_interrupt),
    ("physical-memory", devices::physical),
    ("dma-message-interrupt", devices::nvme),
    ("power-errors", devices::power_errors),
    ("wakeups", stress::wakeups),
    ("domain-churn", stress::churn),
    ("domain-crowds", stress::crowds),
    ("message-storm", stress::storm),
    ("mapping-storm", stress::mappings),
    ("random-calls", stress::random_calls),
];

fn run(env: &Env) -> usize {
    let mut failed = 0;
    for (name, test) in TESTS {
        if env
            .command_line()
            .split(' ')
            .any(|w| w.starts_with("only=") && w[5..] != **name)
        {
            continue;
        }
        let (objects, handles) = (env.system().objects, env.handles());
        let mut result = test(env);
        if result.is_ok() && env.handles() != handles {
            result = Err("handles leaked");
        }
        if result.is_ok() && !env.settles(objects) {
            result = Err("kernel objects leaked");
        }
        let mut line = Buffer::<400>::new();
        let _ = match result {
            Ok(()) => write!(line, "test abi-{name} ... ok"),
            Err(reason) => {
                failed += 1;
                write!(
                    line,
                    "test abi-{name} ... FAILED: {reason} ({:?})",
                    support::last_error()
                )
            }
        };
        env.log(line.as_str());
    }
    if env.command_line().contains("power-off") {
        let _ = system_power(env.authority, synordel_abi::PowerAction::Shutdown as u64);
    }
    if failed == 0 {
        bench::run(env);
    }
    failed
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    let mut line = Buffer::<400>::new();
    let _ = write!(line, "test abi ... FAILED: {info}");
    support::panic_log(line.as_str());
    let _ = domain_exit(101);
    loop {
        core::hint::spin_loop();
    }
}
