//! Capabilities, signals, clocks, log, statistics.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::boot::BOOT_VERSION;
use synordel_abi::*;

use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

pub fn startup(env: &Env) -> Outcome {
    check!(env.message.version == BOOT_VERSION);
    check!(env.command_line().contains("test"));
    let authority = ok!(info(env.authority));
    check!(authority.object_type == ObjectType::Authority as u32);
    let bundle = ok!(info(env.bundle));
    check!(bundle.object_type == ObjectType::Memory as u32);
    check!(!Rights(bundle.rights).contains(Rights::WRITE));
    check!(Rights(bundle.rights).contains(Rights::EXECUTE | Rights::MAP));
    check!(env.message.pcie_ecam_base != 0 && env.message.pcie_last_bus > 0);
    if env.message.framebuffer.base != 0 {
        let frame = ok!(info(env.framebuffer));
        check!(!Rights(frame.rights).contains(Rights::EXECUTE));
        // Draw one pixel and read it back.
        let size = env.message.framebuffer.size;
        let address = ok!(memory_map(env.domain, env.framebuffer, 0, size, 0, RW));
        // SAFETY: just mapped.
        unsafe {
            let pixel = address as *mut u32;
            let old = pixel.read_volatile();
            pixel.write_volatile(!old);
            check!(pixel.read_volatile() == !old);
            pixel.write_volatile(old);
        }
        ok!(memory_unmap(env.domain, address, size));
    }
    Ok(())
}

/// Everything except rax, rcx, rdx and r11 survives a system call.
pub fn registers(_: &Env) -> Outcome {
    let mut out = [0u64; 11];
    // SAFETY: saves and restores what the compiler does not allow to clobber;
    // `out` has room for all stored registers.
    unsafe {
        asm!(
            "push rbx",
            "push rbp",
            "push {out}",
            "mov rbx, 101",
            "mov rbp, 102",
            "mov r12, 103",
            "mov r13, 104",
            "mov r14, 105",
            "mov r15, 106",
            "mov rdi, 0",
            "mov rsi, 107",
            "mov r8, 108",
            "mov r9, 109",
            "mov r10, 110",
            "mov eax, {number}",
            "syscall",
            "pop rcx",
            "mov [rcx], rbx",
            "mov [rcx + 8], rbp",
            "mov [rcx + 16], r12",
            "mov [rcx + 24], r13",
            "mov [rcx + 32], r14",
            "mov [rcx + 40], r15",
            "mov [rcx + 48], rsi",
            "mov [rcx + 56], r8",
            "mov [rcx + 64], r9",
            "mov [rcx + 72], r10",
            "mov [rcx + 80], rdi",
            "pop rbp",
            "pop rbx",
            out = in(reg) out.as_mut_ptr(),
            number = const Syscall::ClockGet as u32,
            out("rax") _, out("rcx") _, out("rdx") _, out("rsi") _, out("rdi") _,
            out("r8") _, out("r9") _, out("r10") _, out("r11") _,
            out("r12") _, out("r13") _, out("r14") _, out("r15") _,
        );
    }
    for (index, value) in out[..10].iter().enumerate() {
        check!(*value == 101 + index as u64);
    }
    check!(out[10] == 0);
    Ok(())
}

pub fn unknown(_: &Env) -> Outcome {
    for number in [
        0,
        7,
        9,
        15,
        19,
        32,
        49,
        59,
        73,
        86,
        97,
        1000,
        u64::MAX,
        1 << 32 | 1,
    ] {
        check!(raw(number, [0; 6]) == (Error::Unsupported as u64, 0));
    }
    Ok(())
}

pub fn handles(_: &Env) -> Outcome {
    let event = ok!(event_create());
    let first = ok!(info(event));
    check!(first.object_type == ObjectType::Event as u32 && first.rights == Rights::ALL.0);
    let copy = ok!(handle_duplicate(event, SAME));
    check!(copy != event && ok!(info(copy)).koid == first.koid);
    let wait = Rights::WAIT.0.into();
    let weak = ok!(handle_duplicate(event, wait));
    check!(ok!(info(weak)).rights == Rights::WAIT.0);
    check!(handle_duplicate(weak, SAME) == Err(Error::Denied));
    let duplicable = (Rights::WAIT | Rights::DUPLICATE).0.into();
    let limited = ok!(handle_duplicate(event, duplicable));
    check!(handle_duplicate(limited, Rights::SIGNAL.0.into()) == Err(Error::Denied));
    check!(handle_duplicate(event, 1 << 20) == Err(Error::Invalid));
    check!(handle_duplicate(event, 1 << 40) == Err(Error::Invalid));
    check!(handle_inspect(event, 8) == Err(Error::Fault));
    check!(handle_inspect(event, u64::MAX) == Err(Error::Fault));
    check!(handle_inspect(event, 0xffff_ffff_8000_0000) == Err(Error::Fault));
    for handle in [copy, weak, limited] {
        ok!(handle_close(handle));
    }
    check!(handle_close(copy) == Err(Error::BadHandle));
    check!(handle_close(0) == Err(Error::BadHandle));
    check!(handle_close(u64::MAX) == Err(Error::BadHandle));
    // Upper bits are not ignored.
    check!(handle_close(event | 1 << 32) == Err(Error::BadHandle));
    ok!(handle_close(event));
    // The next object in the same place has another value.
    let next = ok!(event_create());
    check!(next != event && handle_inspect(event, 0) == Err(Error::BadHandle));
    check!(ok!(info(next)).koid > first.koid);
    ok!(handle_close(next));
    Ok(())
}

pub fn authority(env: &Env) -> Outcome {
    let log = ok!(authority_restrict(env.authority, authority::LOG.into()));
    let line = "restricted authority can log";
    ok!(log_write(log, at(line), line.len() as u64));
    check!(memory_create_dma(log, PAGE, at(&0u64)) == Err(Error::Denied));
    check!(domain_create(log, at("x"), 1, 0) == Err(Error::Denied));
    check!(clock_set(log, 0) == Err(Error::Denied));
    check!(io_ports_create(log, 0x3f8, 8) == Err(Error::Denied));
    check!(memory_create_physical(log, 0xfed0_0000, PAGE, 2) == Err(Error::Denied));
    check!(interrupt_create_msi(log, at(&MsiInfo::default())) == Err(Error::Denied));
    check!(interrupt_create_gsi(log, 4, 0) == Err(Error::Denied));
    check!(log_read(log, at(&[0u8; 8]), 8, 0) == Err(Error::Denied));
    check!(object_info(log, Topic::System as u64, 0, 0) == Err(Error::Denied));
    // Only ever fewer bits.
    let both = u64::from(authority::LOG | authority::POWER);
    let same = ok!(authority_restrict(log, both));
    check!(system_power(same, 0) == Err(Error::Denied));
    check!(authority_restrict(env.authority, 1 << 31) == Err(Error::Invalid));
    let event = ok!(event_create());
    check!(authority_restrict(event, 1) == Err(Error::WrongType));
    check!(log_write(event, at(line), 1) == Err(Error::WrongType));
    for handle in [log, same, event] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn signals(_: &Env) -> Outcome {
    let signaled = u64::from(signals::SIGNALED);
    let user = u64::from(signals::USER_0);
    let event = ok!(event_create());
    check!(object_wait(event, signaled, 0) == Err(Error::TimedOut));
    let start = now();
    check!(object_wait(event, signaled, start + 2 * MS) == Err(Error::TimedOut));
    check!(now() >= start + 2 * MS);
    ok!(object_signal(event, 0, signaled | user));
    check!(ok!(object_wait(event, signaled, 0)) == signaled | user);
    ok!(object_signal(event, signaled, 0));
    check!(object_wait(event, signaled, 0) == Err(Error::TimedOut));
    check!(ok!(object_wait(event, user | signaled, 0)) == user);
    check!(object_wait(event, 0, 0) == Err(Error::Invalid));
    check!(object_wait(event, 1 << 23, 0) == Err(Error::Invalid));
    check!(object_signal(event, 0, signals::READABLE.into()) == Err(Error::Invalid));
    // User bits exist on every object, SIGNALED only on events.
    let memory = ok!(memory_create(PAGE, 0));
    ok!(object_signal(memory, 0, user));
    ok!(object_wait(memory, user, FOREVER));
    check!(object_signal(memory, 0, signaled) == Err(Error::Invalid));
    let deaf = ok!(handle_duplicate(event, Rights::SIGNAL.0.into()));
    check!(object_wait(deaf, signaled, 0) == Err(Error::Denied));
    let mute = ok!(handle_duplicate(event, Rights::WAIT.0.into()));
    check!(object_signal(mute, 0, signaled) == Err(Error::Denied));
    for handle in [event, memory, deaf, mute] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn lease(env: &Env) -> Outcome {
    let mut memory = ok!(Mapped::new(env, 2 * PAGE));
    memory.bytes()[0] = 42;
    let mut pair = [RawHandle::INVALID; 2];
    ok!(handle_lease(memory.handle, SAME, at_mut(&mut pair)));
    let [leased, lease] = pair.map(|h| u64::from(h.0));
    check!(ok!(info(lease)).object_type == ObjectType::Lease as u32);
    check!(ok!(info(leased)).koid == ok!(info(memory.handle)).koid);
    let copy = ok!(handle_duplicate(leased, Rights::ALL.0.into()));
    let slice = ok!(memory_slice(copy, 0, PAGE));
    let through_copy = ok!(memory_map(env.domain, copy, 0, 2 * PAGE, 0, RW));
    let through_slice = ok!(memory_map(env.domain, slice, 0, PAGE, 0, RO));
    // SAFETY: just mapped.
    check!(unsafe { *(through_slice as *const u8) } == 42);
    // A lease derived from a leased handle ends with it.
    ok!(handle_lease(copy, Rights::READ.0.into(), at_mut(&mut pair)));
    let [inner, inner_lease] = pair.map(|h| u64::from(h.0));

    ok!(lease_revoke(lease));
    ok!(object_wait(lease, signals::REVOKED.into(), 0));
    for handle in [leased, copy, slice, inner] {
        check!(handle_inspect(handle, at_mut(&mut HandleInfo::default())) == Err(Error::Revoked));
        check!(memory_read(handle, at_mut(&mut [0u8; 1]), 0, 1) == Err(Error::Revoked));
        check!(handle_duplicate(handle, SAME) == Err(Error::Revoked));
    }
    // The mappings are gone: the kernel cannot read through them for us.
    for address in [through_copy, through_copy + PAGE, through_slice] {
        check!(memory_write(memory.handle, address, 0, 1) == Err(Error::Fault));
        check!(memory_unmap(env.domain, address, PAGE) == Err(Error::NotFound));
    }
    // The original is not affected; revoking again changes nothing.
    check!(memory.bytes()[0] == 42);
    ok!(lease_revoke(lease));
    ok!(lease_revoke(inner_lease));
    check!(lease_revoke(memory.handle) == Err(Error::WrongType));
    check!(handle_lease(memory.handle, SAME, 8) == Err(Error::Fault));

    // Whoever waits for the end of a lease gets the signal, not an error.
    struct Watcher {
        lease: u64,
        begun: AtomicU32,
        seen: AtomicU32,
    }
    extern "C" fn watch(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Watcher = unsafe { shared(address) };
        shared.begun.store(1, Ordering::SeqCst);
        let seen = object_wait(shared.lease, signals::REVOKED.into(), FOREVER);
        shared
            .seen
            .store(seen.unwrap_or(0) as u32, Ordering::SeqCst);
        end_thread()
    }
    ok!(handle_lease(memory.handle, SAME, at_mut(&mut pair)));
    let [lent, ending] = pair.map(|h| u64::from(h.0));
    let watcher = Watcher {
        lease: ending,
        begun: AtomicU32::new(0),
        seen: AtomicU32::new(0),
    };
    let thread = ok!(Thread::spawn(env, watch, &watcher, 0));
    while watcher.begun.load(Ordering::SeqCst) == 0 {
        ok!(thread_yield());
    }
    ok!(sleep(now() + 5 * MS));
    ok!(lease_revoke(ending));
    ok!(thread.join());
    check!(watcher.seen.load(Ordering::SeqCst) == signals::REVOKED);
    ok!(handle_close(lent));
    ok!(handle_close(ending));

    // Closing a lease does not revoke.
    ok!(handle_lease(memory.handle, SAME, at_mut(&mut pair)));
    let [kept, dropped] = pair.map(|h| u64::from(h.0));
    ok!(handle_close(dropped));
    let mut byte = [0u8; 1];
    ok!(memory_read(kept, at_mut(&mut byte), 0, 1));
    check!(byte[0] == 42);
    // Revoked handles can be closed.
    for handle in [leased, copy, slice, inner, lease, inner_lease, kept] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn clock(env: &Env) -> Outcome {
    let mut last = 0;
    for _ in 0..10_000 {
        let time = now();
        check!(time >= last);
        last = time;
    }
    let realtime = Clock::Realtime as u64;
    let wall = ok!(clock_get(realtime));
    check!(wall > 1_750_000_000_000_000_000);
    check!(clock_get(2) == Err(Error::Invalid));
    ok!(clock_set(env.authority, 1_000_000_000_000_000_000));
    let set = ok!(clock_get(realtime));
    check!((1_000_000_000_000_000_000..1_000_000_060_000_000_000).contains(&set));
    let elapsed = now() - last;
    ok!(clock_set(env.authority, wall + elapsed));
    check!(ok!(clock_get(realtime)) >= wall);

    let start = now();
    ok!(sleep(start + 3 * MS));
    check!(now() >= start + 3 * MS);
    ok!(sleep(0));
    Ok(())
}

pub fn random(_: &Env) -> Outcome {
    let mut first = [0u8; 1000];
    let mut second = [0u8; 1000];
    ok!(random_get(at_mut(&mut first), 1000));
    ok!(random_get(at_mut(&mut second), 1000));
    check!(first != second);
    // 8000 fair coins: 4000 ± 6 standard deviations.
    let ones: u32 = first.iter().map(|b| b.count_ones()).sum();
    check!((3730..=4270).contains(&ones));
    ok!(random_get(at_mut(&mut first), 0));
    check!(random_get(8, 16) == Err(Error::Fault));
    check!(random_get(at_mut(&mut first), u64::MAX) == Err(Error::Fault));
    Ok(())
}

pub fn log(env: &Env) -> Outcome {
    // Control characters cannot forge another line.
    let line = "marker 4711\x1b[2J\nmarker second";
    ok!(log_write(env.authority, at(line), line.len() as u64));
    let mut found = 0;
    let mut offset = 0;
    let mut buffer = [0u8; 4096];
    loop {
        let count = ok!(log_read(env.authority, at_mut(&mut buffer), 4096, offset)) as usize;
        if count == 0 {
            break;
        }
        let text = &buffer[..count];
        check!(!text.contains(&0x1b));
        found += text.windows(11).filter(|w| *w == b"marker 4711").count();
        // Lines may cross the border of a chunk: step back a little.
        offset += (count as u64).saturating_sub(10).max(1);
    }
    check!(found == 1);
    check!(log_write(env.authority, 8, 4) == Err(Error::Fault));
    check!(log_read(env.authority, 8, 4, 0) == Err(Error::Fault));
    Ok(())
}

pub fn statistics(env: &Env) -> Outcome {
    let system = env.system();
    check!(system.processors >= 1 && system.domains >= 1 && system.threads >= 1);
    check!(system.memory_free < system.memory_total && system.kernel_heap > 0);
    check!(system.uptime_ns <= now() && system.objects > 3);
    let own = ok!(stats(env.domain));
    check!(own.name.starts_with(b"init\0") && own.state == domain_state::RUNNING);
    check!(own.threads == 1 && own.memory_bytes > 0 && own.cpu_ns > 0);
    let topic = Topic::AllDomains as u64;
    let needed = ok!(object_info(env.authority, topic, 0, 0));
    check!(needed == u64::from(system.domains) * size_of::<DomainStats>() as u64);
    let mut processors = [CpuStats::default(); 64];
    let size = size_of_val(&processors) as u64;
    let topic = Topic::Processors as u64;
    let bytes = ok!(object_info(
        env.authority,
        topic,
        at_mut(&mut processors),
        size
    ));
    check!(bytes == u64::from(system.processors) * size_of::<CpuStats>() as u64);
    let busy: u64 = processors.iter().map(|c| c.busy_ns + c.idle_ns).sum();
    check!(busy > 0);
    // Only whole entries fit.
    processors[0].id = 77;
    ok!(object_info(
        env.authority,
        topic,
        at_mut(&mut processors),
        23
    ));
    check!(processors[0].id == 77);
    check!(object_info(env.authority, 99, 0, 0) == Err(Error::Unsupported));
    check!(object_info(env.domain, Topic::System as u64, 0, 0) == Err(Error::WrongType));
    check!(object_info(env.authority, Topic::Domain as u64, 0, 0) == Err(Error::WrongType));
    Ok(())
}
