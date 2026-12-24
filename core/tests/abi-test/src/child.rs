//! Parts that other domains play. They get their orders over the startup
//! channel and own nothing else.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::*;

use crate::support::*;
use crate::sys::*;

/// Sends every message and its handle back; ends with the channel.
pub const ECHO: u64 = 1;
/// Provokes the fault named in the message.
pub const FAULT: u64 = 2;
/// Ends with the exit code in the message.
pub const EXIT: u64 = 3;
/// Gets memory, maps it and reads it until that fails.
pub const READER: u64 = 4;
/// Allocates until the budget is used up, reports the number of pages, then
/// touches one page too many.
pub const HOG: u64 = 5;
/// Sleeps on a word in shared memory.
pub const SLEEPER: u64 = 6;
/// Blocks threads in every kind of wait and waits to be ended.
pub const BLOCKED: u64 = 7;
/// Never enters the kernel again.
pub const SPINNER: u64 = 8;
/// Calls the kernel with random arguments.
pub const RANDOM: u64 = 9;
/// Lets its only thread end instead of the domain.
pub const THREAD_EXIT: u64 = 10;
/// Tries to get more handles than allowed; reports the number.
pub const COLLECTOR: u64 = 11;

/// Lets many threads end in the same moment and ends with the last of them.
pub const CROWD: u64 = 12;

/// Tries to make the kernel spend more on it than its budget allows, without
/// touching any memory.
pub const HOARDER: u64 = 13;
/// Takes every place an event it is given has, reports the number and stays.
pub const CROWDER: u64 = 14;
/// Reports what it may and may not set its own profile to.
pub const CLIMBER: u64 = 15;

pub mod fault {
    pub const NULL_READ: u8 = 0;
    pub const NULL_WRITE: u8 = 1;
    pub const KERNEL_READ: u8 = 2;
    pub const NON_CANONICAL: u8 = 3;
    pub const CODE_WRITE: u8 = 4;
    pub const DATA_EXECUTE: u8 = 5;
    pub const INVALID_OPCODE: u8 = 6;
    pub const DIVIDE: u8 = 7;
    pub const PRIVILEGED: u8 = 8;
    pub const PORT: u8 = 9;
    pub const BREAKPOINT: u8 = 10;
    pub const STACK: u8 = 11;
    pub const SYSCALL_AT_END: u8 = 12;
    pub const SINGLE_STEP: u8 = 13;
    pub const KERNEL_JUMP: u8 = 14;
    pub const MSR: u8 = 15;
    /// Exception number for each of them.
    pub const VECTORS: [i32; 16] = [14, 14, 14, 13, 14, 14, 6, 0, 13, 13, 3, 14, 14, 1, 14, 13];
}

pub fn run(channel: u64, part: u64) -> ! {
    let code = match part {
        ECHO => echo(channel),
        FAULT => provoke(channel),
        EXIT => exit(channel),
        READER => reader(channel),
        HOG => hog(channel),
        SLEEPER => sleeper(channel),
        BLOCKED => blocked(channel),
        SPINNER => loop {
            core::hint::spin_loop();
        },
        RANDOM => random(channel),
        THREAD_EXIT => end_thread(),
        COLLECTOR => collector(channel),
        CROWD => crowd(),
        HOARDER => hoarder(),
        CROWDER => crowder(channel),
        CLIMBER => climber(channel),
        _ => 99,
    };
    let _ = domain_exit(code);
    unreachable!()
}

fn echo(channel: u64) -> u64 {
    let mut buffer = [0u8; 1024];
    loop {
        match receive_blocking(channel, &mut buffer) {
            Ok((len, handle)) => {
                let handles: &[u64] = if handle == 0 { &[] } else { &[handle] };
                if send(channel, &buffer[..len], handles).is_err() {
                    return 1;
                }
            }
            Err(Error::PeerClosed) => return 0,
            Err(_) => return 2,
        }
    }
}

fn order(channel: u64) -> u8 {
    let mut order = [0u8; 8];
    let _ = receive_blocking(channel, &mut order);
    order[0]
}

fn exit(channel: u64) -> u64 {
    // Sign and all bits of the code arrive.
    (order(channel) as i8 as i32) as u32 as u64
}

#[allow(unconditional_recursion)]
#[inline(never)]
fn overflow(depth: u64) -> u64 {
    let mut frame = [depth; 64];
    core::hint::black_box(&mut frame);
    overflow(depth + 1) + frame[7]
}

fn provoke(channel: u64) -> u64 {
    let kind = order(channel);
    // SAFETY: every branch is meant to end this domain.
    unsafe {
        match kind {
            fault::NULL_READ => _ = core::ptr::without_provenance::<u8>(8).read_volatile(),
            fault::NULL_WRITE => core::ptr::without_provenance_mut::<u8>(8).write_volatile(1),
            fault::KERNEL_READ => _ = (0xffff_ffff_8000_0000 as *const u8).read_volatile(),
            fault::NON_CANONICAL => _ = (0x0000_9000_0000_0000 as *const u8).read_volatile(),
            fault::CODE_WRITE => (provoke as *const () as *mut u8).write_volatile(0),
            fault::DATA_EXECUTE => {
                let code = [0xc3u8; 16];
                asm!("call {}", in(reg) code.as_ptr(), clobber_abi("C"));
            }
            fault::INVALID_OPCODE => asm!("ud2"),
            fault::DIVIDE => asm!("div {0:e}", in(reg) 0, inout("eax") 1 => _, inout("edx") 0 => _),
            fault::PRIVILEGED => asm!("cli"),
            fault::PORT => asm!("in al, dx", out("al") _, in("dx") 0x3f8),
            fault::BREAKPOINT => asm!("int3"),
            fault::STACK => _ = overflow(0),
            fault::SYSCALL_AT_END => syscall_at_end(),
            fault::SINGLE_STEP => {
                // The trap flag set across a system call: the kernel must not
                // trip over it.
                asm!("pushfq", "or qword ptr [rsp], 0x100", "popfq", "syscall", "nop", "nop",
                    inout("rax") Syscall::ThreadYield as u64 => _, out("rcx") _, out("rdx") _, out("r11") _);
            }
            fault::KERNEL_JUMP => {
                asm!("jmp {}", in(reg) 0xffff_ffff_8000_0000u64, options(noreturn));
            }
            fault::MSR => asm!("wrmsr", in("ecx") 0xc000_0101u32, in("eax") 0, in("edx") 0),
            _ => {}
        }
    }
    98
}

/// A system call in the last two bytes a domain can own: the return address
/// is the first one it cannot.
unsafe fn syscall_at_end() {
    let end = USER_END;
    let memory = memory_create(PAGE, 0).expect("memory");
    memory_write(memory, at(&[0x0fu8, 0x05]), PAGE - 2, 2).expect("write");
    let own = domain_self().expect("own domain");
    memory_map(own, memory, 0, PAGE, end - PAGE, RX | FIXED).expect("map");
    // SAFETY: executes the `syscall` written above and then faults.
    unsafe {
        asm!("jmp {}", in(reg) end - 2, in("rax") Syscall::ThreadYield as u64, options(noreturn));
    }
}

fn reader(channel: u64) -> u64 {
    let mut buffer = [0u8; 8];
    let Ok((_, memory)) = receive_blocking(channel, &mut buffer) else {
        return 1;
    };
    let Ok(own) = domain_self() else { return 2 };
    let Ok(address) = memory_map(own, memory, 0, PAGE, 0, RO) else {
        return 3;
    };
    // SAFETY: just mapped; it may vanish, which ends this domain.
    let word = unsafe { &*(address as *const AtomicU32) };
    if send(channel, &word.load(Ordering::SeqCst).to_le_bytes(), &[]).is_err() {
        return 4;
    }
    while word.load(Ordering::SeqCst) != u32::MAX {
        core::hint::spin_loop();
    }
    5
}

fn hog(channel: u64) -> u64 {
    let Ok(own) = domain_self() else { return 1 };
    let mut pages = 0u64;
    while memory_create(PAGE, memory_flags::COMMIT.into()).is_ok() {
        pages += 1;
    }
    // Lazy memory can be larger than the budget; using it cannot.
    let Ok(lazy) = memory_create(64 << 20, 0) else {
        return 2;
    };
    if memory_write(lazy, at(&pages), 0, 8) != Err(Error::NoMemory) {
        return 3;
    }
    let mut memory = lazy;
    if let Ok(address) = memory_map(own, lazy, 0, 64 << 20, 0, RW) {
        if send(channel, &pages.to_le_bytes(), &[]).is_err() {
            return 4;
        }
        // SAFETY: just mapped; there is no memory left for it.
        unsafe { (address as *mut u64).write_volatile(1) };
        memory = 0;
    }
    // Not even a table for the mapping fits: report and fault all the same.
    if memory != 0 && send(channel, &pages.to_le_bytes(), &[]).is_ok() {
        // SAFETY: ends this domain.
        unsafe { core::ptr::without_provenance_mut::<u8>(8).write_volatile(1) };
    }
    5
}

fn sleeper(channel: u64) -> u64 {
    let mut buffer = [0u8; 8];
    let Ok((_, memory)) = receive_blocking(channel, &mut buffer) else {
        return 1;
    };
    let Ok(own) = domain_self() else { return 2 };
    let Ok(address) = memory_map(own, memory, 0, PAGE, 0, RW) else {
        return 3;
    };
    // SAFETY: mapped until the end of this domain.
    let words: &[AtomicU32; 2] = unsafe { shared(address) };
    for round in 1..=1000 {
        // Wait for our turn, then give it back.
        while words[0].load(Ordering::SeqCst) != round {
            let seen = words[0].load(Ordering::SeqCst);
            if seen != round {
                let _ = futex_wait(at(&words[0]), seen.into(), FOREVER);
            }
        }
        words[1].store(round, Ordering::SeqCst);
        let _ = futex_wake(at(&words[1]), 1);
    }
    0
}

extern "C" fn blocked_thread(kind: u64, channel: u64) -> ! {
    static WORD: AtomicU32 = AtomicU32::new(0);
    match kind {
        0 => _ = futex_wait(at(&WORD), 0, FOREVER),
        1 => _ = sleep(FOREVER),
        2 => {
            let port = port_create().unwrap_or(0);
            let _ = port_wait(port, at_mut(&mut Packet::default()), 1, FOREVER);
        }
        3 => {
            let event = event_create().unwrap_or(0);
            let _ = object_wait(event, signals::SIGNALED.into(), FOREVER);
        }
        4 => _ = request(channel, &[1, 0, 0, 0], &mut [0; 8], FOREVER),
        _ => loop {
            core::hint::spin_loop();
        },
    }
    // Nobody wakes them; only the end of the domain does.
    let _ = domain_exit(97);
    end_thread()
}

fn blocked(channel: u64) -> u64 {
    let Ok(own) = domain_self() else { return 1 };
    for kind in 0..6u64 {
        let stack = memory_create(4 * PAGE, 0).unwrap_or(0);
        let Ok(bottom) = memory_map(own, stack, 0, 4 * PAGE, 0, RW) else {
            return 2;
        };
        let Ok(thread) = thread_create(own, at("blocked"), 7) else {
            return 3;
        };
        let entry = blocked_thread as *const () as u64;
        if thread_start(thread, entry, bottom + 4 * PAGE, kind, channel).is_err() {
            return 4;
        }
    }
    let _ = sleep(now() + 2 * MS);
    let _ = send(channel, b"ready", &[]);
    let _ = sleep(FOREVER);
    96
}

extern "C" fn leave(address: u64, _: u64) -> ! {
    // SAFETY: a static of this program.
    let go: &AtomicU32 = unsafe { shared(address) };
    while go.load(Ordering::SeqCst) == 0 {
        let _ = futex_wait(address, 0, FOREVER);
    }
    end_thread()
}

fn crowd() -> u64 {
    static GO: AtomicU32 = AtomicU32::new(0);
    let Ok(own) = domain_self() else { return 1 };
    let mut threads = [0; 16];
    for (index, thread) in threads.iter_mut().enumerate() {
        let stack = memory_create(PAGE, 0).unwrap_or(0);
        let Ok(bottom) = memory_map(own, stack, 0, PAGE, 0, RW) else {
            return 2;
        };
        let Ok(new) = thread_create(own, at("crowd"), 5) else {
            return 3;
        };
        // Everybody else comes first, so they are preempted wherever they are.
        // Without a second processor they stay as they are.
        let profile = profile(Class::Background, 0, 1 << (index % 2));
        let _ = thread_set_profile(new, 0, at(&profile));
        let entry = leave as *const () as u64;
        if thread_start(new, entry, bottom + PAGE, at(&GO), 0).is_err() {
            return 4;
        }
        *thread = new;
    }
    GO.store(1, Ordering::SeqCst);
    let _ = futex_wake(at(&GO), u32::MAX.into());
    for thread in threads {
        let _ = object_wait(thread, signals::TERMINATED.into(), FOREVER);
    }
    end_thread()
}

/// Repeats something until the budget is used up; returns how often it worked.
fn until_no_memory(mut f: impl FnMut(u64) -> Result<u64>) -> Option<u64> {
    for count in 0..60_000 {
        match f(count) {
            Ok(_) => {}
            Err(Error::NoMemory) => return Some(count),
            Err(_) => return None,
        }
    }
    None
}

fn hoarder() -> u64 {
    let Ok(own) = domain_self() else { return 1 };
    let memory = memory_create(PAGE, 0).unwrap_or(0);
    let mut range = (u64::MAX, 0);
    let maps = until_no_memory(|_| {
        let address = memory_map(own, memory, 0, PAGE, 0, RO)?;
        range = (range.0.min(address), range.1.max(address + PAGE));
        Ok(address)
    });
    if maps.is_none() || memory_unmap(own, range.0, range.1 - range.0).is_err() {
        return 2;
    }
    // Chains of leases, of which only the far end keeps a handle.
    let Ok(event) = event_create() else { return 8 };
    let mut ends = [0; 1024];
    let mut built = 0;
    let chains = until_no_memory(|number| {
        let mut end = handle_duplicate(event, SAME)?;
        for _ in 0..32 {
            let mut pair = [RawHandle::INVALID; 2];
            let leased = handle_lease(end, SAME, at_mut(&mut pair));
            if let Err(error) = leased {
                handle_close(end)?;
                return Err(error);
            }
            handle_close(end)?;
            handle_close(pair[1].0.into())?;
            end = pair[0].0.into();
        }
        ends[number as usize % ends.len()] = end;
        built += 1;
        Ok(0)
    });
    // 2 MiB hold less than 300 chains of 32 nodes.
    if chains.is_none() || built >= 300 {
        return 9;
    }
    for end in ends.iter().take(built) {
        let _ = handle_close(*end);
    }
    let _ = handle_close(event);
    let Ok(port) = port_create() else { return 3 };
    let events = [(); 60].map(|()| event_create().unwrap_or(0));
    let signaled = signals::SIGNALED.into();
    // An object has a limit of its own.
    let watch = |key| object_watch(port, events[key as usize / 1000], key, signaled);
    if until_no_memory(watch).is_none() {
        return 4;
    }
    let _ = handle_close(port);
    // Ports and the objects in them, in messages that nobody reads.
    let Ok([near, far]) = channel() else {
        return 5;
    };
    let sent = until_no_memory(|_| {
        let ports = [(); MESSAGE_MAX_HANDLES].map(|()| port_create().unwrap_or(0));
        let result = send(near, &[], &ports);
        if result.is_err() {
            for port in ports {
                handle_close(port)?;
            }
        }
        result.map(|()| 0)
    });
    if sent.is_none() {
        return 6;
    }
    let _ = handle_close(near);
    let _ = handle_close(far);
    // All of it comes back.
    if memory_create(1 << 20, memory_flags::COMMIT.into()).is_err() {
        return 7;
    }
    0
}

/// Random system calls with arguments that are sometimes right: handles that
/// exist, addresses in our memory, small numbers.
fn random(channel: u64) -> u64 {
    let mut buffer = [0u8; 8];
    let Ok((8, _)) = receive_blocking(channel, &mut buffer) else {
        return 1;
    };
    let mut random = Sequence(u64::from_le_bytes(buffer) | 1);
    // Its own mapping, so that long output runs into an unmapped page and
    // not over our stack.
    const PAGES: u64 = 128;
    let Ok(own) = domain_self() else { return 2 };
    let Ok(target) = memory_create(PAGES * PAGE, 0) else {
        return 3;
    };
    let Ok(memory) = memory_map(own, target, 0, PAGES * PAGE, 0, RW) else {
        return 4;
    };
    const NUMBERS: [u8; 57] = [
        1, 2, 3, 4, 5, 6, 10, 11, 12, 13, 14, 20, 21, 22, 24, 25, 27, 28, 29, 30, 31, 40, 41, 42,
        43, 44, 45, 46, 47, 48, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 80, 81, 82, 83,
        84, 85, 90, 91, 92, 93, 94, 95, 96, 32,
    ];
    let start = now();
    for round in 0..60_000u64 {
        if round % 256 == 0 && now() - start > 1000 * MS {
            break;
        }
        let number = u64::from(NUMBERS[random.below(NUMBERS.len() as u64) as usize]);
        let mut arguments = [0; 6];
        for argument in &mut arguments {
            *argument = match random.below(9) {
                0 => 0,
                1 | 2 => 1 << 16 | random.below(64),
                3 => random.below(64),
                4 => memory + random.below(4096),
                5 => random.below(64) * PAGE,
                6 => 1 << random.below(64),
                7 => random.next(),
                _ => (1 + random.below(4)) << 16 | random.below(200),
            };
        }
        // Deadlines come from random words, too; keep waits short.
        let deadline = now() + random.below(20_000);
        match number {
            10 | 63 | 71 => arguments[2] = deadline,
            66 => arguments[3] = deadline,
            92 => arguments[0] = deadline,
            // Not our own memory, stack or threads.
            22 | 46 | 47 => arguments[0] = random.below(32) << 16,
            // Another base would be fine, but this program may use it.
            31 => arguments[0] |= 1 << 63,
            _ => {}
        }
        // Sometimes the input is random as well. The calls may have taken the
        // mapping away, so let the kernel write.
        if round % 16 == 0 {
            let _ = random_get(memory, PAGE);
        }
        let _ = raw(number, arguments);
    }
    // The channel may be gone or closed by now.
    let _ = send(channel, b"done", &[]);
    0
}

fn collector(channel: u64) -> u64 {
    let mut count = 0u32;
    let error = loop {
        match event_create() {
            Ok(_) => count += 1,
            Err(error) => break error,
        }
    };
    if error != Error::Full {
        return 1;
    }
    // Receiving a handle fails as well and does not lose it.
    let mut buffer = [0u8; 8];
    let mask = signals::READABLE | signals::PEER_CLOSED;
    let _ = object_wait(channel, mask.into(), now() + 20_000 * MS);
    if receive(channel, &mut buffer) != Err(Error::Full) {
        return 2;
    }
    let _ = send(channel, &count.to_le_bytes(), &[]);
    0
}

fn crowder(channel: u64) -> u64 {
    let mut buffer = [0u8; 8];
    let Ok((_, event)) = receive_blocking(channel, &mut buffer) else {
        return 1;
    };
    let Ok(port) = port_create() else { return 2 };
    let mut taken = 0u64;
    loop {
        match object_watch(port, event, taken, signals::SIGNALED.into()) {
            Ok(_) => taken += 1,
            Err(Error::Full) => break,
            Err(_) => return 3,
        }
    }
    if send(channel, &taken.to_le_bytes(), &[]).is_err() {
        return 4;
    }
    let _ = receive_blocking(channel, &mut buffer);
    0
}

fn climber(channel: u64) -> u64 {
    let Ok(me) = thread_self() else { return 1 };
    let set = |class, priority| {
        let profile = profile(class, priority, 0);
        thread_set_profile(me, 0, at(&profile)).map(|_| ())
    };
    // One bit per step that went as it must for a background domain.
    let steps = [
        set(Class::Background, 15) == Ok(()),
        set(Class::Normal, 0) == Err(Error::Denied),
        set(Class::Normal, 8) == Err(Error::Denied),
        set(Class::Background, 0) == Ok(()),
    ];
    let passed = steps
        .iter()
        .enumerate()
        .fold(0u8, |all, (step, ok)| all | u8::from(*ok) << step);
    u64::from(send(channel, &[passed], &[]).is_err())
}
