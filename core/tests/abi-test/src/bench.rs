//! Measurements: `bench <name> <number> <unit>`. The best of several series
//! counts, because a busy host only ever makes things slower.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use synordel_abi::*;

use crate::child;
use crate::ipc;
use crate::support::*;
use crate::sys::*;

const SERIES: usize = 20;

fn report(env: &Env, name: &str, value: u64) {
    let mut line = Buffer::<100>::new();
    let _ = write!(line, "bench {name} {value} ns");
    env.log(line.as_str());
}

/// Nanoseconds per call of `f`, best series.
fn measure(calls: u64, mut f: impl FnMut()) -> u64 {
    (0..SERIES)
        .map(|_| {
            let start = now();
            for _ in 0..calls {
                f();
            }
            (now() - start) / calls
        })
        .min()
        .unwrap_or(0)
}

pub fn run(env: &Env) {
    if let Err(error) = measure_all(env) {
        let mut line = Buffer::<100>::new();
        let _ = write!(line, "measurements stopped: {error:?}");
        env.log(line.as_str());
    }
}

fn measure_all(env: &Env) -> Result<()> {
    pin_self(1)?;
    report(env, "syscall-null", measure(2000, || _ = raw(0, [0; 6])));
    report(env, "syscall-clock", measure(2000, || _ = now()));
    let event = event_create()?;
    report(
        env,
        "handle-duplicate-close",
        measure(1000, || {
            if let Ok(copy) = handle_duplicate(event, SAME) {
                let _ = handle_close(copy);
            }
        }),
    );
    object_signal(event, 0, signals::SIGNALED.into())?;
    let port = port_create()?;
    let mut packet = Packet::default();
    report(
        env,
        "watch-and-wait",
        measure(1000, || {
            let _ = object_watch(port, event, 1, signals::SIGNALED.into());
            let _ = port_wait(port, at_mut(&mut packet), 1, FOREVER);
        }),
    );
    let word = AtomicU32::new(0);
    report(
        env,
        "futex-wake-nobody",
        measure(1000, || _ = futex_wake(at(&word), 1)),
    );
    handle_close(port)?;
    handle_close(event)?;

    let [a, b] = channel()?;
    let mut buffer = [0u8; 64];
    report(
        env,
        "channel-write-read-64",
        measure(1000, || {
            let _ = send(a, &[0; 64], &[]);
            let _ = receive(b, &mut buffer);
        }),
    );
    handle_close(a)?;
    handle_close(b)?;

    let two = env.system().processors > 1;
    calls(env, "channel-round-trip-same-cpu", 1)?;
    if two {
        calls(env, "channel-round-trip-cross-cpu", 2)?;
    }
    domain_calls(env, "domain-round-trip-same-cpu", 1)?;
    if two {
        domain_calls(env, "domain-round-trip-cross-cpu", 2)?;
    }
    switches(env)?;

    // The second round gets frames the host has provided already.
    let mut best = u64::MAX;
    for _ in 0..10 {
        let mut memory = Mapped::new(env, 512 * PAGE)?;
        let start = now();
        for page in memory.bytes().chunks_mut(PAGE_SIZE) {
            page[0] = 1;
        }
        best = best.min((now() - start) / 512);
    }
    report(env, "page-first-touch", best);
    let memory = Mapped::new(env, PAGE)?;
    let handle = memory.handle;
    report(
        env,
        "map-unmap-page",
        measure(200, || {
            if let Ok(address) = memory_map(env.domain, handle, 0, PAGE, 0, RW) {
                let _ = memory_unmap(env.domain, address, PAGE);
            }
        }),
    );
    let options = DomainOptions::default();
    report(
        env,
        "domain-start-to-answer",
        measure(2, || {
            if let Ok(echo) = Child::start(env, "echo", child::ECHO, &options) {
                let _ = send(echo.channel, b"x", &[]);
                let _ = receive_blocking(echo.channel, &mut [0; 8]);
            }
        }),
    );
    pin_self(0)
}

/// `channel_call` to a thread of our own domain.
fn calls(env: &Env, name: &str, processors: u64) -> Result<()> {
    let [client, server] = channel()?;
    let thread = Thread::new(env, "server")?;
    thread.pin(processors)?;
    thread.start(ipc::serve, server, 0)?;
    let mut reply = [0u8; 64];
    let mut transaction = 0u32;
    report(
        env,
        name,
        measure(500, || {
            transaction += 1;
            let _ = request(client, &transaction.to_le_bytes(), &mut reply, FOREVER);
        }),
    );
    handle_close(client)?;
    thread.join()
}

/// `channel_call` to another domain.
fn domain_calls(env: &Env, name: &str, processors: u64) -> Result<()> {
    let echo = Child::start(env, "echo", child::ECHO, &DomainOptions::default())?;
    pin(echo.thread(), processors)?;
    let mut reply = [0u8; 64];
    let mut transaction = 0u32;
    report(
        env,
        name,
        measure(500, || {
            transaction += 1;
            let _ = request(
                echo.channel,
                &transaction.to_le_bytes(),
                &mut reply,
                FOREVER,
            );
        }),
    );
    Ok(())
}

/// Two threads on one processor that only yield to each other.
fn switches(env: &Env) -> Result<()> {
    struct Shared {
        stop: AtomicBool,
        turns: AtomicU64,
    }
    extern "C" fn partner(address: u64, _: u64) -> ! {
        // SAFETY: `switches` waits for the end of this thread.
        let state: &Shared = unsafe { shared(address) };
        while !state.stop.load(Ordering::Relaxed) {
            state.turns.fetch_add(1, Ordering::Relaxed);
            let _ = thread_yield();
        }
        end_thread()
    }
    let state = Shared {
        stop: AtomicBool::new(false),
        turns: AtomicU64::new(0),
    };
    let thread = Thread::new(env, "partner")?;
    thread.pin(1)?;
    thread.start(partner, at(&state), 0)?;
    // Every yield switches there, the partner's switches back.
    report(
        env,
        "context-switch",
        measure(1000, || _ = thread_yield()) / 2,
    );
    let expected = state.turns.load(Ordering::Relaxed);
    state.stop.store(true, Ordering::Relaxed);
    thread.join()?;
    assert!(expected >= 15 * 1000, "the partner did not run in between");
    Ok(())
}
