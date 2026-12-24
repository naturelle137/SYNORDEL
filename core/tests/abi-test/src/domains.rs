//! Threads, domains, isolation between them.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use synordel_abi::*;

use crate::child::{self, fault};
use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

const TERMINATED: u64 = signals::TERMINATED as u64;

#[derive(Default)]
struct Shared {
    value: AtomicU64,
    failed: AtomicU32,
}

pub fn threads(env: &Env) -> Outcome {
    extern "C" fn plain(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(address) };
        // Compiled code relies on the alignment of the stack.
        let mut aligned = [0u128; 2];
        let place = core::hint::black_box(&mut aligned) as *mut _ as u64;
        if !place.is_multiple_of(16) {
            shared.failed.fetch_add(1, Ordering::SeqCst);
        }
        shared.value.fetch_add(number, Ordering::SeqCst);
        end_thread()
    }
    let state = Shared::default();
    let threads: [Result<Thread>; 8] =
        core::array::from_fn(|index| Thread::spawn(env, plain, &state, index as u64 + 1));
    for thread in threads {
        let thread = ok!(thread);
        check!(ok!(info(thread.handle)).object_type == ObjectType::Thread as u32);
        check!(ok!(info(thread.handle)).related_koid == ok!(info(env.domain)).koid);
        ok!(thread.join());
    }
    check!(state.value.load(Ordering::SeqCst) == 36);
    check!(state.failed.load(Ordering::SeqCst) == 0);

    let me = ok!(thread_self());
    let again = ok!(thread_self());
    check!(ok!(info(me)).koid == ok!(info(again)).koid);
    check!(ok!(info(me)).rights == Rights::ALL.0);
    check!(object_wait(me, TERMINATED, 0) == Err(Error::TimedOut));
    ok!(thread_yield());
    ok!(handle_close(me));
    ok!(handle_close(again));
    let own = ok!(domain_self());
    check!(ok!(info(own)).koid == ok!(info(env.domain)).koid);
    ok!(handle_close(own));
    Ok(())
}

pub fn thread_errors(env: &Env) -> Outcome {
    let name = "x";
    let long = [b'n'; 33];
    check!(thread_create(env.domain, at(&long), 33) == Err(Error::Invalid));
    check!(thread_create(env.domain, 8, 4) == Err(Error::Fault));
    check!(thread_create(env.domain, at(&[0xffu8]), 1) == Err(Error::Invalid));
    check!(thread_create(env.authority, at(name), 1) == Err(Error::WrongType));
    let weak = ok!(handle_duplicate(env.domain, Rights::INSPECT.0.into()));
    check!(thread_create(weak, at(name), 1) == Err(Error::Denied));
    ok!(stats(weak));
    ok!(handle_close(weak));

    // A thread that was never started just goes.
    let thread = ok!(thread_create(env.domain, at(&long), 32));
    let start = |entry, stack| thread_start(thread, entry, stack, 0, 0);
    check!(start(0, 0x20_0000) == Err(Error::Invalid));
    check!(start(1 << 47, 0x20_0000) == Err(Error::Invalid));
    check!(start(u64::MAX, 0x20_0000) == Err(Error::Invalid));
    check!(start(0x20_0000, 0x20_0008) == Err(Error::Invalid));
    check!(start(0x20_0000, 0) == Err(Error::Invalid));
    check!(start(0x20_0000, u64::MAX - 15) == Err(Error::Invalid));
    check!(object_wait(thread, TERMINATED, 0) == Err(Error::TimedOut));
    ok!(handle_close(thread));

    // Twice is once too often.
    extern "C" fn quick(_: u64, _: u64) -> ! {
        end_thread()
    }
    let thread = ok!(Thread::new(env, "twice"));
    ok!(thread.start(quick, 0, 0));
    check!(thread.start(quick, 0, 0) == Err(Error::BadState));
    ok!(object_wait(thread.handle, TERMINATED, FOREVER));
    check!(thread.start(quick, 0, 0) == Err(Error::BadState));
    Ok(())
}

pub fn profiles(env: &Env) -> Outcome {
    let me = ok!(thread_self());
    let set = |authority, class, priority, affinity| {
        let profile = profile(class, priority, affinity);
        thread_set_profile(me, authority, at(&profile)).map(|_| ())
    };
    ok!(set(0, Class::Background, 0, 0));
    ok!(set(0, Class::Normal, 8, 0));
    check!(set(0, Class::Normal, 9, 0) == Err(Error::Denied));
    ok!(set(env.authority, Class::Normal, 15, 0));
    check!(set(0, Class::Interactive, 8, 0) == Err(Error::Denied));
    check!(set(0, Class::Normal, 16, 0) == Err(Error::Invalid));
    ok!(set(env.authority, Class::Interactive, 8, 0));
    let powerless = ok!(authority_restrict(env.authority, authority::LOG.into()));
    check!(set(powerless, Class::Interactive, 8, 0) == Err(Error::Denied));
    let mut deadline = profile(Class::Deadline, 8, 0);
    check!(thread_set_profile(me, env.authority, at(&deadline)) == Err(Error::Invalid));
    deadline.period_ns = 10 * MS;
    deadline.budget_ns = 5 * MS;
    ok!(thread_set_profile(me, env.authority, at(&deadline)));
    check!(thread_set_profile(me, 0, at(&deadline)) == Err(Error::Denied));
    deadline.budget_ns = 11 * MS;
    check!(thread_set_profile(me, env.authority, at(&deadline)) == Err(Error::Invalid));
    deadline.class = 4;
    check!(thread_set_profile(me, env.authority, at(&deadline)) == Err(Error::Invalid));
    check!(thread_set_profile(me, env.authority, 8) == Err(Error::Fault));
    // A processor that does not exist.
    if env.system().processors < 64 {
        check!(set(0, Class::Normal, 8, 1 << 63) == Err(Error::Invalid));
    }
    for processor in 0..env.system().processors {
        ok!(set(0, Class::Normal, 8, 1 << processor));
        ok!(thread_yield());
    }
    ok!(set(0, Class::Normal, 8, 0));
    ok!(handle_close(powerless));
    ok!(handle_close(me));
    Ok(())
}

fn fs_word() -> u64 {
    let value;
    // SAFETY: the base points to a readable word.
    unsafe { asm!("mov {}, fs:[0]", out(reg) value, options(nostack, readonly)) };
    value
}

/// Each thread keeps its own FS base over switches, even next to one that
/// clears its own by loading a selector.
pub fn thread_local(env: &Env) -> Outcome {
    extern "C" fn user(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(address) };
        let word = [number; 1];
        let _ = thread_set_tls(at(&word));
        for _ in 0..2000 {
            if fs_word() != number {
                shared.failed.fetch_add(1, Ordering::SeqCst);
            }
            let _ = thread_yield();
        }
        end_thread()
    }
    extern "C" fn clearer(_: u64, _: u64) -> ! {
        for _ in 0..2000 {
            // SAFETY: the flat data segment of ring 3; clears the base.
            unsafe { asm!("mov fs, {:x}", in(reg) 0x1b, options(nostack)) };
            let _ = thread_yield();
        }
        end_thread()
    }
    let state = Shared::default();
    let entries: [Entry; 4] = [user, clearer, user, clearer];
    let threads: [Result<Thread>; 4] = core::array::from_fn(|index| {
        let thread = Thread::new(env, "tls")?;
        thread.pin(1)?;
        thread.start(entries[index], at(&state), index as u64 + 100)?;
        Ok(thread)
    });
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.failed.load(Ordering::SeqCst) == 0);
    check!(thread_set_tls(1 << 47) == Err(Error::Invalid));
    check!(thread_set_tls(u64::MAX) == Err(Error::Invalid));
    Ok(())
}

/// The upper halves of the AVX registers belong to their thread.
pub fn extended_state(env: &Env) -> Outcome {
    extern "C" fn user(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(address) };
        let pattern = [number.wrapping_mul(0x0101_0101_0101_0101); 4];
        for round in 0..3000u64 {
            let mut out = [[0u64; 4]; 2];
            // SAFETY: loads two registers, enters the kernel and stores them
            // again; both are declared as changed where the target knows them.
            unsafe {
                asm!(
                    "vmovdqu ymm3, [{pattern}]",
                    "vmovdqu ymm15, [{pattern}]",
                    "syscall",
                    "vmovdqu [{out}], ymm3",
                    "vmovdqu [{out} + 32], ymm15",
                    pattern = in(reg) pattern.as_ptr(),
                    out = in(reg) out.as_mut_ptr(),
                    inout("rax") Syscall::ThreadYield as u64 => _,
                    out("rcx") _, out("rdx") _, out("r11") _,
                    clobber_abi("C"),
                    options(nostack)
                );
            }
            if out != [pattern; 2] {
                shared.failed.fetch_add(1, Ordering::SeqCst);
            }
            if round % 64 == 0 {
                // Come back on another processor.
                let _ =
                    pin_self(1 << ((round / 64 + number) % shared.value.load(Ordering::Relaxed)));
            }
        }
        end_thread()
    }
    let state = Shared::default();
    state
        .value
        .store(env.system().processors.into(), Ordering::Relaxed);
    let threads: [Result<Thread>; 6] =
        core::array::from_fn(|index| Thread::spawn(env, user, &state, index as u64 + 1));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.failed.load(Ordering::SeqCst) == 0);
    Ok(())
}

pub fn domains(env: &Env) -> Outcome {
    let options = DomainOptions::default();
    {
        let echo = ok!(Child::start(env, "echo", child::ECHO, &options));
        let mut buffer = [0u8; 64];
        for index in 0..100u8 {
            ok!(send(echo.channel, &[index; 40], &[]));
            check!(ok!(receive_blocking(echo.channel, &mut buffer)) == (40, 0));
            check!(buffer[..40] == [index; 40]);
        }
        // A handle goes there and back; the object is the same.
        let event = ok!(event_create());
        let koid = ok!(info(event)).koid;
        ok!(send(echo.channel, b"event", &[event]));
        let (_, event) = ok!(receive_blocking(echo.channel, &mut buffer));
        check!(ok!(info(event)).koid == koid);
        ok!(handle_close(event));
        let state = ok!(stats(echo.domain));
        check!(state.state == domain_state::RUNNING && state.threads == 1);
        check!(state.name.starts_with(b"echo\0") && state.ipc_messages >= 101);
        check!(state.memory_bytes > 0 && state.cpu_ns > 0);
        check!(state.koid != ok!(stats(env.domain)).koid);
        check!(object_wait(echo.domain, TERMINATED, 0) == Err(Error::TimedOut));
        // It ends with its channel.
        let last = echo.channel;
        ok!(handle_close(last));
        check!(ok!(echo.end()) == (domain_state::EXITED, 0));
        // Everything was given back except for the thread we can still name.
        let after = ok!(stats(echo.domain));
        check!(after.threads == 0 && after.handles == 0 && after.memory_bytes < 64 * 1024);
    }
    let exit = ok!(Child::start(env, "exit", child::EXIT, &options));
    ok!(send(exit.channel, &[0x85], &[]));
    check!(ok!(exit.end()) == (domain_state::EXITED, -123));
    ok!(object_wait(exit.channel, signals::PEER_CLOSED.into(), 0));
    // A second end changes nothing.
    ok!(domain_kill(exit.domain, 5));
    check!(ok!(stats(exit.domain)).state == domain_state::EXITED);

    let quiet = ok!(Child::start(env, "quiet", child::THREAD_EXIT, &options));
    check!(ok!(quiet.end()) == (domain_state::EXITED, 0));

    // Ended from outside: in user code, and with threads in every wait.
    let spinner = ok!(Child::start(env, "spinner", child::SPINNER, &options));
    ok!(sleep(now() + 2 * MS));
    ok!(domain_kill(spinner.domain, 7));
    check!(ok!(spinner.end()) == (domain_state::KILLED, 7));
    let blocked = ok!(Child::start(env, "blocked", child::BLOCKED, &options));
    let mut buffer = [0u8; 16];
    loop {
        // The call of one thread arrives as well.
        let (len, _) = ok!(receive_blocking(blocked.channel, &mut buffer));
        if &buffer[..len] == b"ready" {
            break;
        }
    }
    check!(ok!(stats(blocked.domain)).threads == 7);
    ok!(domain_kill(blocked.domain, 1));
    check!(ok!(blocked.end()) == (domain_state::KILLED, 1));
    Ok(())
}

pub fn domain_errors(env: &Env) -> Outcome {
    let create = |name: &[u8], options: u64| {
        domain_create(env.authority, at(name), name.len() as u64, options)
    };
    check!(create(&[b'n'; 33], 0) == Err(Error::Invalid));
    check!(create(b"a\nb", 0) == Err(Error::Invalid));
    check!(create(b"x", 8) == Err(Error::Fault));
    let odd = DomainOptions {
        flags: 1 << 31,
        ..DomainOptions::default()
    };
    check!(create(b"x", at(&odd)) == Err(Error::Invalid));
    check!(domain_create(env.domain, at("x"), 1, 0) == Err(Error::WrongType));

    let domain = ok!(create(b"unused", 0));
    check!(ok!(stats(domain)).state == domain_state::CREATED);
    let thread = ok!(thread_create(domain, at("main"), 4));
    let foreign = ok!(thread_create(env.domain, at("main"), 4));
    let event = ok!(event_create());
    let start = |thread, channel| domain_start(domain, thread, 0x20_0000, 0x30_0000, channel, 0);
    check!(start(foreign, 0) == Err(Error::Invalid));
    check!(start(thread, event) == Err(Error::WrongType));
    check!(start(thread, 4711) == Err(Error::BadHandle));
    check!(domain_start(domain, thread, 0, 0x30_0000, 0, 0) == Err(Error::Invalid));
    // Its threads wait until the domain runs.
    check!(thread_start(thread, 0x20_0000, 0x30_0000, 0, 0) == Err(Error::BadState));
    ok!(info(event));
    // Mapped memory of a domain that never ran is freed with it.
    let memory = ok!(memory_create(64 * PAGE, memory_flags::COMMIT.into()));
    ok!(memory_map(domain, memory, 0, 64 * PAGE, 0, RW));
    let doomed = ok!(create(b"doomed", 0));
    ok!(memory_map(doomed, memory, 0, 64 * PAGE, 0, RW));
    ok!(handle_close(memory));
    ok!(domain_kill(doomed, 3));
    ok!(object_wait(doomed, TERMINATED, 0));
    check!(ok!(stats(doomed)).state == domain_state::KILLED);
    check!(thread_create(doomed, at("late"), 4) == Err(Error::BadState));
    check!(memory_map(doomed, env.bundle, 0, PAGE, 0, RO) == Err(Error::BadState));
    check!(memory_unmap(doomed, 0x30_0000, PAGE) == Err(Error::BadState));
    for handle in [domain, thread, foreign, event, doomed] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn limits(env: &Env) -> Outcome {
    let options = DomainOptions {
        memory_limit: 2 << 20,
        ..DomainOptions::default()
    };
    let free = env.system().memory_free;
    {
        let hog = ok!(Child::start(env, "hog", child::HOG, &options));
        let mut buffer = [0u8; 8];
        ok!(receive_blocking(hog.channel, &mut buffer));
        let pages = u64::from_le_bytes(buffer);
        // 512 pages minus program, stacks and tables.
        check!((300..512).contains(&pages));
        check!(ok!(hog.end()) == (domain_state::FAULTED, 14));
        let end = ok!(stats(hog.domain));
        check!(end.memory_limit == 2 << 20 && end.memory_bytes < 64 * 1024);
    }
    let hoarder = ok!(Child::start(env, "hoarder", child::HOARDER, &options));
    check!(ok!(hoarder.end()) == (domain_state::EXITED, 0));
    drop(hoarder);
    let options = DomainOptions {
        handle_limit: 50,
        ..DomainOptions::default()
    };
    let collector = ok!(Child::start(env, "collector", child::COLLECTOR, &options));
    let event = ok!(event_create());
    ok!(send(collector.channel, b"one more", &[event]));
    let mut buffer = [0u8; 8];
    ok!(receive_blocking(collector.channel, &mut buffer));
    // The startup channel is the fiftieth.
    check!(buffer[..4] == 49u32.to_le_bytes());
    check!(ok!(collector.end()) == (domain_state::EXITED, 0));
    drop(collector);
    ok!(sleep(now() + 5 * MS));
    check!(env.system().memory_free + (1 << 20) > free);
    Ok(())
}

/// Every fault ends its domain, with the right report, and nothing else.
pub fn faults(env: &Env) -> Outcome {
    let options = DomainOptions::default();
    for (kind, vector) in fault::VECTORS.iter().enumerate() {
        let child = ok!(Child::start(env, "faulty", child::FAULT, &options));
        ok!(send(child.channel, &[kind as u8], &[]));
        let end = ok!(child.end());
        if end != (domain_state::FAULTED, *vector) {
            crate::support::report_fault(env, kind, end);
            return Err("wrong end of a faulting domain");
        }
    }
    Ok(())
}

/// Revoking a lease takes memory away from another domain while it reads.
pub fn revocation(env: &Env) -> Outcome {
    let memory = ok!(Mapped::new(env, PAGE));
    memory.words()[0].store(77, Ordering::SeqCst);
    let mut pair = [RawHandle::INVALID; 2];
    ok!(handle_lease(memory.handle, SAME, at_mut(&mut pair)));
    let [leased, lease] = pair.map(|h| u64::from(h.0));
    let copy = ok!(handle_duplicate(leased, SAME));
    let start = |handle| -> Result<Child> {
        let child = Child::start(env, "reader", child::READER, &DomainOptions::default())?;
        send(child.channel, &[], &[handle])?;
        let mut buffer = [0u8; 4];
        receive_blocking(child.channel, &mut buffer)?;
        assert!(buffer == 77u32.to_le_bytes());
        Ok(child)
    };
    let first = ok!(start(leased));
    let second = ok!(start(copy));
    let own = ok!(start(ok!(handle_duplicate(memory.handle, SAME))));
    ok!(sleep(now() + MS));
    check!(ok!(stats(first.domain)).state == domain_state::RUNNING);
    ok!(lease_revoke(lease));
    check!(ok!(first.end()) == (domain_state::FAULTED, 14));
    check!(ok!(second.end()) == (domain_state::FAULTED, 14));
    // Without the lease it goes on until we say so.
    ok!(sleep(now() + MS));
    check!(ok!(stats(own.domain)).state == domain_state::RUNNING);
    memory.words()[0].store(u32::MAX, Ordering::SeqCst);
    check!(ok!(own.end()) == (domain_state::EXITED, 5));
    ok!(handle_close(lease));
    Ok(())
}

/// Two domains take turns on two words of shared memory.
pub fn shared_futex(env: &Env) -> Outcome {
    let memory = ok!(Mapped::new(env, PAGE));
    let child = ok!(Child::start(
        env,
        "sleeper",
        child::SLEEPER,
        &DomainOptions::default()
    ));
    ok!(send(
        child.channel,
        &[],
        &[ok!(handle_duplicate(memory.handle, SAME))]
    ));
    let words = memory.words();
    for round in 1..=1000 {
        words[0].store(round, Ordering::SeqCst);
        ok!(futex_wake(at(&words[0]), 1));
        loop {
            let seen = words[1].load(Ordering::SeqCst);
            if seen == round {
                break;
            }
            match futex_wait(at(&words[1]), seen.into(), now() + 20_000 * MS) {
                Ok(_) | Err(Error::BadState) => {}
                Err(_) => return Err("the other domain does not answer"),
            }
        }
    }
    check!(ok!(child.end()) == (domain_state::EXITED, 0));
    Ok(())
}

/// Threads on all processors read a page whose mapping is replaced again and
/// again: after `memory_unmap` returns nobody may see the old one.
pub fn shootdown(env: &Env) -> Outcome {
    struct State {
        /// Address to read, 0 = pause, 1 = end.
        address: AtomicU64,
        paused: AtomicU32,
        wrong: AtomicU32,
        expected: AtomicU32,
    }
    extern "C" fn reader(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &State = unsafe { shared(address) };
        loop {
            match state.address.load(Ordering::SeqCst) {
                0 => {
                    state.paused.fetch_add(1, Ordering::SeqCst);
                    while state.address.load(Ordering::SeqCst) == 0 {
                        let _ = thread_yield();
                    }
                    state.paused.fetch_sub(1, Ordering::SeqCst);
                }
                1 => end_thread(),
                place => {
                    // SAFETY: mapped while the address is published.
                    let value = unsafe { (place as *const u32).read_volatile() };
                    if value != state.expected.load(Ordering::SeqCst) {
                        state.wrong.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        }
    }
    let count = env.system().processors.clamp(2, 8);
    let state = State {
        address: AtomicU64::new(0),
        paused: AtomicU32::new(0),
        wrong: AtomicU32::new(0),
        expected: AtomicU32::new(0),
    };
    let threads: [Option<Result<Thread>>; 8] = core::array::from_fn(|index| {
        (index < count as usize).then(|| Thread::spawn(env, reader, &state, 0))
    });
    let place = 0x5_0000_0000;
    for round in 0..100u32 {
        while state.paused.load(Ordering::SeqCst) < count {
            ok!(thread_yield());
        }
        let memory = ok!(memory_create(PAGE, 0));
        ok!(memory_write(memory, at(&round), 0, 4));
        ok!(memory_map(env.domain, memory, 0, PAGE, place, RO | FIXED));
        ok!(handle_close(memory));
        state.expected.store(round, Ordering::SeqCst);
        state.address.store(place, Ordering::SeqCst);
        while state.paused.load(Ordering::SeqCst) != 0 {
            ok!(thread_yield());
        }
        state.address.store(0, Ordering::SeqCst);
        while state.paused.load(Ordering::SeqCst) < count {
            ok!(thread_yield());
        }
        ok!(memory_unmap(env.domain, place, PAGE));
    }
    state.address.store(1, Ordering::SeqCst);
    for thread in threads.into_iter().flatten() {
        ok!(ok!(thread).join());
    }
    check!(state.wrong.load(Ordering::SeqCst) == 0);
    Ok(())
}

/// A domain created for background work cannot raise itself above it, and
/// what it creates could not either.
pub fn ceiling(env: &Env) -> Outcome {
    let options = DomainOptions {
        flags: domain_flags::BACKGROUND,
        ..DomainOptions::default()
    };
    let climber = ok!(Child::start(env, "climber", child::CLIMBER, &options));
    let mut buffer = [0u8; 1];
    ok!(receive_blocking(climber.channel, &mut buffer));
    check!(buffer[0] == 0b1111);
    check!(ok!(climber.end()) == (domain_state::EXITED, 0));
    let unknown = DomainOptions {
        flags: 2,
        ..DomainOptions::default()
    };
    let name = "x";
    check!(domain_create(env.authority, at(name), 1, at(&unknown)) == Err(Error::Invalid));
    Ok(())
}

/// Whoever shares an object can take only so many places at it: its owner
/// still waits for it.
pub fn observer_places(env: &Env) -> Outcome {
    let event = ok!(event_create());
    let options = DomainOptions::default();
    let crowder = ok!(Child::start(env, "crowder", child::CROWDER, &options));
    let shared = ok!(handle_duplicate(event, SAME));
    ok!(send(crowder.channel, &[], &[shared]));
    let mut buffer = [0u8; 8];
    ok!(receive_blocking(crowder.channel, &mut buffer));
    check!(u64::from_le_bytes(buffer) == 1024);
    let signaled = u64::from(signals::SIGNALED);
    check!(object_wait(event, signaled, now() + MS) == Err(Error::TimedOut));
    let port = ok!(port_create());
    // Sixteen places are the owner's whatever others have taken.
    for key in 0..16 {
        ok!(object_watch(port, event, key, signaled));
    }
    check!(object_watch(port, event, 16, signaled) == Err(Error::Full));
    ok!(handle_close(port));
    ok!(handle_close(event));
    Ok(())
}
