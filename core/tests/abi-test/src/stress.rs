//! Many threads and domains at once, with fixed seeds.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use synordel_abi::*;

use crate::child;
use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

/// Pairs of threads on different processors hand a turn back and forth, each
/// pair in another way. One lost wake-up and the pair stops.
pub fn wakeups(env: &Env) -> Outcome {
    const TURNS: u64 = 4000;
    struct Pair {
        kind: u64,
        /// Channel ends, ports or events of both sides.
        handles: [u64; 2],
        words: [AtomicU32; 2],
        turns: [AtomicU64; 2],
    }
    extern "C" fn play(address: u64, me: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let pair: &Pair = unsafe { shared(address) };
        let me = me as usize;
        let (own, other) = (pair.handles[me], pair.handles[1 - me]);
        let give = || match pair.kind {
            0 => _ = send(own, b"turn", &[]),
            1 => _ = port_queue(other, at(&Packet::default())),
            2 => _ = object_signal(other, 0, signals::SIGNALED.into()),
            _ => {
                pair.words[1 - me].store(1, Ordering::SeqCst);
                let _ = futex_wake(at(&pair.words[1 - me]), 1);
            }
        };
        let take = || match pair.kind {
            0 => _ = receive_blocking(own, &mut [0; 8]),
            1 => _ = port_wait(own, at_mut(&mut Packet::default()), 1, FOREVER),
            2 => {
                let _ = object_wait(own, signals::SIGNALED.into(), FOREVER);
                let _ = object_signal(own, signals::SIGNALED.into(), 0);
            }
            _ => {
                while pair.words[me].swap(0, Ordering::SeqCst) == 0 {
                    let _ = futex_wait(at(&pair.words[me]), 0, FOREVER);
                }
            }
        };
        for _ in 0..TURNS {
            if me == 0 {
                give();
                take();
            } else {
                take();
                give();
            }
            pair.turns[me].fetch_add(1, Ordering::Relaxed);
        }
        end_thread()
    }
    let processors = u64::from(env.system().processors);
    let pairs: [Pair; 4] = core::array::from_fn(|kind| Pair {
        kind: kind as u64,
        handles: match kind {
            0 => channel().expect("channel"),
            1 => [(); 2].map(|()| port_create().expect("port")),
            _ => [(); 2].map(|()| event_create().expect("event")),
        },
        words: Default::default(),
        turns: Default::default(),
    });
    let threads: [Result<Thread>; 8] = core::array::from_fn(|index| {
        let thread = Thread::new(env, "player")?;
        // The last pair may move freely.
        if index < 6 {
            thread.pin(1 << (index as u64 % processors))?;
        }
        thread.start(play, at(&pairs[index / 2]), index as u64 % 2)?;
        Ok(thread)
    });
    for thread in threads {
        ok!(ok!(thread).join());
    }
    for pair in &pairs {
        check!(
            pair.turns
                .iter()
                .all(|t| t.load(Ordering::Relaxed) == TURNS)
        );
        for handle in pair.handles {
            ok!(handle_close(handle));
        }
    }
    Ok(())
}

/// Several threads start domains, talk to them and end them at different
/// moments.
pub fn churn(env: &Env) -> Outcome {
    struct Shared<'a> {
        env: &'a Env,
        failed: AtomicU32,
    }
    fn round(env: &Env, random: &mut Sequence) -> Result<()> {
        let options = DomainOptions {
            memory_limit: 8 << 20,
            ..DomainOptions::default()
        };
        let part = [child::ECHO, child::BLOCKED, child::SPINNER][random.below(3) as usize];
        let child = Child::start(env, "churn", part, &options)?;
        let mut buffer = [0u8; 16];
        match part {
            child::ECHO => {
                for index in 0..random.below(20) {
                    send(child.channel, &index.to_le_bytes(), &[])?;
                }
            }
            child::BLOCKED if random.below(2) == 0 => {
                receive_blocking(child.channel, &mut buffer)?;
            }
            _ => sleep(now() + random.below(500_000)).map(|_| ())?,
        }
        domain_kill(child.domain, 9)?;
        assert!(child.end()? == (domain_state::KILLED, 9));
        Ok(())
    }
    extern "C" fn starter(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &Shared = unsafe { shared(address) };
        let mut random = Sequence(number + 1000);
        for _ in 0..30 {
            if let Err(error) = round(state.env, &mut random) {
                remember(error);
                state.failed.fetch_add(1, Ordering::SeqCst);
            }
        }
        end_thread()
    }
    let state = Shared {
        env,
        failed: AtomicU32::new(0),
    };
    let free = env.system().memory_free;
    let threads: [Result<Thread>; 4] =
        core::array::from_fn(|index| Thread::spawn(env, starter, &state, index as u64));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.failed.load(Ordering::SeqCst) == 0);
    ok!(sleep(now() + 5 * MS));
    // Kernel stacks and slabs stay for reuse.
    check!(env.system().memory_free + (8 << 20) > free);
    Ok(())
}

/// Domains whose threads end all at once, with threads around them that keep
/// interrupting: a thread that is preempted on its way out goes on after the
/// last one has given back the address space.
pub fn crowds(env: &Env) -> Outcome {
    extern "C" fn pester(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let stop: &AtomicU32 = unsafe { shared(address) };
        while stop.load(Ordering::SeqCst) == 0 {
            let _ = sleep(now() + 40_000);
            let end = now() + 40_000;
            while now() < end {}
        }
        end_thread()
    }
    let stop = AtomicU32::new(0);
    // One for each processor of the crowds: they leave half of it to them.
    let processors = env.system().processors.min(2) as usize;
    let threads: [Option<Result<Thread>>; 2] = core::array::from_fn(|index| {
        (index < processors).then(|| {
            let thread = Thread::new(env, "pester")?;
            thread.pin(1 << index)?;
            thread.start(pester, at(&stop), 0)?;
            Ok(thread)
        })
    });
    let options = DomainOptions::default();
    let mut result = Ok(());
    for _ in 0..300 {
        let crowds: [Result<Child>; 4] =
            core::array::from_fn(|_| Child::start(env, "crowd", child::CROWD, &options));
        for crowd in crowds {
            let end = crowd.and_then(|crowd| crowd.end());
            if end != Ok((domain_state::EXITED, 0)) {
                result = Err("a crowd did not end in an orderly way");
            }
        }
    }
    stop.store(1, Ordering::SeqCst);
    for thread in threads.into_iter().flatten() {
        ok!(ok!(thread).join());
    }
    result
}

/// Producers and consumers around four channels, with capabilities on board.
pub fn storm(env: &Env) -> Outcome {
    const MESSAGES: u64 = 5000;
    struct Shared {
        channels: [[u64; 2]; 4],
        sent: AtomicU64,
        received: AtomicU64,
        left: AtomicU64,
        failed: AtomicU32,
    }
    extern "C" fn producer(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &Shared = unsafe { shared(address) };
        let mut random = Sequence(number + 5);
        for _ in 0..MESSAGES {
            let value = random.below(1 << 20);
            let to = state.channels[random.below(4) as usize][0];
            let extra = if random.below(8) == 0 {
                event_create().ok()
            } else {
                None
            };
            let list = [extra.unwrap_or(0)];
            let handles = if extra.is_some() { &list[..] } else { &[] };
            let mut bytes = [0u8; 600];
            bytes[..8].copy_from_slice(&value.to_le_bytes());
            let len = 8 + random.below(590) as usize;
            loop {
                match send(to, &bytes[..len], handles) {
                    Ok(()) => break,
                    Err(Error::Full) => {
                        let writable = signals::WRITABLE.into();
                        let _ = object_wait(to, writable, FOREVER);
                    }
                    Err(error) => {
                        remember(error);
                        state.failed.fetch_add(1, Ordering::SeqCst);
                        break;
                    }
                }
            }
            state.sent.fetch_add(value, Ordering::SeqCst);
        }
        end_thread()
    }
    extern "C" fn consumer(address: u64, _: u64) -> ! {
        // SAFETY: as above.
        let state: &Shared = unsafe { shared(address) };
        let port = port_create().expect("port");
        let readable = u64::from(signals::READABLE | signals::PEER_CLOSED);
        for (key, [_, end]) in state.channels.iter().enumerate() {
            object_watch(port, *end, key as u64, readable).expect("watch");
        }
        let mut packets = [Packet::default(); 4];
        let mut buffer = [0u8; 600];
        while state.left.load(Ordering::SeqCst) != 0 {
            let count = port_wait(port, at_mut(&mut packets), 4, now() + 5 * MS).unwrap_or(0);
            for packet in &packets[..count as usize] {
                let end = state.channels[packet.key as usize][1];
                while let Ok((_, handle)) = receive(end, &mut buffer) {
                    if handle != 0 && handle_close(handle).is_err() {
                        state.failed.fetch_add(1, Ordering::SeqCst);
                    }
                    let mut value = [0u8; 8];
                    value.copy_from_slice(&buffer[..8]);
                    state
                        .received
                        .fetch_add(u64::from_le_bytes(value), Ordering::SeqCst);
                    state.left.fetch_sub(1, Ordering::SeqCst);
                }
                object_watch(port, end, packet.key, readable).expect("watch");
            }
        }
        let _ = handle_close(port);
        end_thread()
    }
    let state = Shared {
        channels: [(); 4].map(|()| channel().expect("channel")),
        sent: AtomicU64::new(0),
        received: AtomicU64::new(0),
        left: AtomicU64::new(4 * MESSAGES),
        failed: AtomicU32::new(0),
    };
    let threads: [Result<Thread>; 7] = core::array::from_fn(|index| {
        Thread::spawn(
            env,
            if index < 4 { producer } else { consumer },
            &state,
            index as u64,
        )
    });
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.failed.load(Ordering::SeqCst) == 0);
    check!(state.sent.load(Ordering::SeqCst) == state.received.load(Ordering::SeqCst));
    for handle in state.channels.iter().flatten() {
        ok!(handle_close(*handle));
    }
    Ok(())
}

/// Threads change the address space at the same time, each with its own
/// memory, and check what they see.
pub fn mappings(env: &Env) -> Outcome {
    struct Shared {
        domain: u64,
        failed: AtomicU32,
    }
    fn work(domain: u64, number: u64) -> Result<bool> {
        let mut random = Sequence(number * 77 + 1);
        for round in 0..600u64 {
            let pages = 1 + random.below(20);
            let memory = memory_create(pages * PAGE, 0)?;
            let address = memory_map(domain, memory, 0, pages * PAGE, 0, RW)?;
            let word = |page: u64| (address + page * PAGE) as *mut u64;
            for page in 0..pages {
                // SAFETY: just mapped, known only to this thread.
                unsafe {
                    if word(page).read_volatile() != 0 {
                        return Ok(false);
                    }
                    word(page).write_volatile(round << 8 | page);
                }
            }
            let cut = random.below(pages);
            memory_protect(domain, address + cut * PAGE, PAGE, RO)?;
            let mut seen = 0u64;
            memory_read(memory, at_mut(&mut seen), cut * PAGE, 8)?;
            // SAFETY: as above.
            if seen != round << 8 | cut || unsafe { word(cut).read_volatile() } != seen {
                return Ok(false);
            }
            memory_unmap(domain, address + cut * PAGE, PAGE)?;
            for page in (0..pages).filter(|p| *p != cut) {
                // SAFETY: as above.
                if unsafe { word(page).read_volatile() } != round << 8 | page {
                    return Ok(false);
                }
            }
            if pages > 1 {
                memory_unmap(domain, address, pages * PAGE)?;
            }
            handle_close(memory)?;
        }
        Ok(true)
    }
    extern "C" fn mapper(address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &Shared = unsafe { shared(address) };
        match work(state.domain, number) {
            Ok(true) => {}
            Ok(false) => _ = state.failed.fetch_add(1, Ordering::SeqCst),
            Err(error) => {
                remember(error);
                state.failed.fetch_add(1, Ordering::SeqCst);
            }
        }
        end_thread()
    }
    let state = Shared {
        domain: env.domain,
        failed: AtomicU32::new(0),
    };
    let threads: [Result<Thread>; 6] =
        core::array::from_fn(|index| Thread::spawn(env, mapper, &state, index as u64 + 1));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.failed.load(Ordering::SeqCst) == 0);
    Ok(())
}

/// Domains that call the kernel with nonsense. They may end themselves by
/// accident; the kernel must not care.
pub fn random_calls(env: &Env) -> Outcome {
    let options = DomainOptions {
        memory_limit: 16 << 20,
        handle_limit: 200,
        flags: 0,
    };
    let free = env.system().memory_free;
    let mut finished = 0;
    for wave in 0..6u64 {
        let children: [Result<Child>; 4] = core::array::from_fn(|index| {
            let child = Child::start(env, "random", child::RANDOM, &options)?;
            let seed = 0x1234_5678_9abc_def1u64.wrapping_mul(wave * 4 + index as u64 + 1);
            send(child.channel, &seed.to_le_bytes(), &[])?;
            Ok(child)
        });
        for child in children {
            let (state, _) = ok!(ok!(child).end());
            check!(state >= domain_state::EXITED);
            finished += u32::from(state == domain_state::EXITED);
        }
    }
    check!(finished > 0);
    ok!(sleep(now() + 5 * MS));
    check!(env.system().memory_free + (8 << 20) > free);
    Ok(())
}
