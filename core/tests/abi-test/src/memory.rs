//! Memory objects and mappings.

use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::*;

use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

/// Whether an address can be read or written, found out through the kernel
/// so that the answer is an error instead of the end of this domain.
struct Probe(u64);

impl Probe {
    fn new() -> Result<Probe> {
        memory_create(PAGE, 0).map(Probe)
    }

    fn reads(&self, address: u64) -> bool {
        memory_write(self.0, address, 0, 1).is_ok()
    }

    /// Writes a zero.
    fn writes(&self, address: u64) -> bool {
        memory_read(self.0, address, PAGE - 1, 1).is_ok()
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

pub fn object(env: &Env) -> Outcome {
    check!(memory_create(0, 0) == Err(Error::Invalid));
    check!(memory_create(u64::MAX, 0) == Err(Error::NoMemory));
    check!(memory_create(PAGE, 1 << 9) == Err(Error::Invalid));
    let memory = ok!(memory_create(2 * PAGE + 1, 0));
    let mut size = 0u64;
    let topic = Topic::MemorySize as u64;
    check!(ok!(object_info(memory, topic, at_mut(&mut size), 8)) == 8);
    check!(size == 3 * PAGE);
    let before = ok!(stats(env.domain)).memory_bytes;
    let mut bytes = [9u8; 100];
    ok!(memory_read(memory, at_mut(&mut bytes), 2 * PAGE - 50, 100));
    check!(bytes == [0; 100]);
    // Reading does not allocate, writing does.
    check!(ok!(stats(env.domain)).memory_bytes == before);
    let pattern: [u8; 100] = core::array::from_fn(|i| i as u8);
    ok!(memory_write(memory, at(&pattern), 2 * PAGE - 50, 100));
    // Two pages, and the list of the three frames with the first one.
    check!(ok!(stats(env.domain)).memory_bytes == before + 2 * PAGE + 3 * 8);
    ok!(memory_read(memory, at_mut(&mut bytes), 2 * PAGE - 50, 100));
    check!(bytes == pattern);
    check!(memory_read(memory, at_mut(&mut bytes), 3 * PAGE - 1, 2) == Err(Error::Invalid));
    check!(memory_write(memory, at(&pattern), u64::MAX, 2) == Err(Error::Invalid));
    check!(memory_write(memory, 8, 0, 8) == Err(Error::Fault));
    check!(memory_write(memory, USER_END - 4, 0, 8) == Err(Error::Fault));
    ok!(memory_read(memory, at_mut(&mut bytes), 0, 0));
    ok!(handle_close(memory));
    check!(ok!(stats(env.domain)).memory_bytes <= before);

    let committed = ok!(memory_create(8 * PAGE, memory_flags::COMMIT.into()));
    check!(ok!(stats(env.domain)).memory_bytes >= before + 8 * PAGE - 64);
    ok!(handle_close(committed));
    // More than the machine has.
    let total = env.system().memory_total;
    check!(memory_create(2 * total, memory_flags::COMMIT.into()) == Err(Error::NoMemory));
    Ok(())
}

pub fn map(env: &Env) -> Outcome {
    let probe = ok!(Probe::new());
    let memory = ok!(memory_create(4 * PAGE, 0));
    let map = |offset, len, hint, flags| memory_map(env.domain, memory, offset, len, hint, flags);
    let first = ok!(map(0, 4 * PAGE, 0, RW));
    let second = ok!(map(PAGE, PAGE, 0, RO));
    check!(first.is_multiple_of(PAGE) && second.is_multiple_of(PAGE));
    // SAFETY: just mapped.
    unsafe {
        check!(*((first + 3 * PAGE) as *const u64) == 0);
        ((first + PAGE + 8) as *mut u64).write_volatile(0x1234);
        check!(((second + 8) as *const u64).read_volatile() == 0x1234);
    }
    check!(!probe.writes(second) && probe.reads(second));
    // Unmapped pages on both sides.
    check!(!probe.reads(first - 1) && !probe.reads(first + 4 * PAGE));

    check!(map(0, PAGE, first, RW | FIXED) == Err(Error::Exists));
    check!(map(0, PAGE, 0, RW | FIXED) == Err(Error::Invalid));
    check!(map(0, PAGE, USER_END, RW | FIXED) == Err(Error::Invalid));
    check!(map(0, PAGE, 1 << 63, RW | FIXED) == Err(Error::Invalid));
    check!(map(1, PAGE, 0, RW) == Err(Error::Invalid));
    check!(map(0, 0, 0, RW) == Err(Error::Invalid));
    check!(map(0, 5 * PAGE, 0, RW) == Err(Error::Invalid));
    check!(map(4 * PAGE, PAGE, 0, RW) == Err(Error::Invalid));
    check!(map(0, u64::MAX, 0, RW) == Err(Error::Invalid));
    check!(map(0, PAGE, 0, 1 << 20) == Err(Error::Invalid));
    // W^X, and nothing that is writable but unreadable.
    check!(map(0, PAGE, 0, RW | RX) == Err(Error::Invalid));
    check!(map(0, PAGE, 0, memory_flags::WRITE.into()) == Err(Error::Invalid));
    // A hint is a wish.
    let hint = 0x3_0000_0000;
    check!(ok!(map(0, PAGE, hint, RW)) == hint);
    let other = ok!(map(0, PAGE, hint, RW));
    check!(other != hint);
    // The last page of the ring 3 half.
    let last = USER_END - PAGE;
    check!(ok!(map(0, PAGE, last, RW | FIXED)) == last);
    check!(probe.writes(last + PAGE - 1) && !probe.reads(USER_END));

    // Rights of the handle limit the mapping, now and later.
    let rights = Rights::READ | Rights::MAP;
    let weak = ok!(handle_duplicate(memory, rights.0.into()));
    check!(memory_map(env.domain, weak, 0, PAGE, 0, RW) == Err(Error::Denied));
    let readable = ok!(memory_map(env.domain, weak, 0, PAGE, 0, RO));
    check!(memory_protect(env.domain, readable, PAGE, RW) == Err(Error::Denied));
    let unmappable = ok!(handle_duplicate(memory, Rights::READ.0.into()));
    check!(memory_map(env.domain, unmappable, 0, PAGE, 0, RO) == Err(Error::Denied));
    check!(memory_map(memory, memory, 0, PAGE, 0, RO) == Err(Error::WrongType));
    check!(memory_map(env.domain, env.domain, 0, PAGE, 0, RO) == Err(Error::WrongType));

    // The mapping keeps the memory; unmapping punches holes.
    ok!(handle_close(memory));
    check!(probe.reads(first + PAGE));
    ok!(memory_unmap(env.domain, first + PAGE, 2 * PAGE));
    check!(probe.writes(first) && probe.writes(first + 3 * PAGE));
    check!(!probe.reads(first + PAGE) && !probe.reads(first + 2 * PAGE));
    check!(memory_unmap(env.domain, first + PAGE, 2 * PAGE) == Err(Error::NotFound));
    check!(memory_unmap(env.domain, first + 1, PAGE) == Err(Error::Invalid));
    check!(memory_unmap(env.domain, first, 0) == Err(Error::Invalid));
    check!(memory_unmap(env.domain, 0, PAGE) == Err(Error::Invalid));
    // One call may cover several mappings and holes.
    ok!(memory_unmap(env.domain, first, 4 * PAGE));
    for address in [second, hint, other, last, readable] {
        ok!(memory_unmap(env.domain, address, PAGE));
    }
    ok!(handle_close(weak));
    ok!(handle_close(unmappable));
    Ok(())
}

pub fn protect(env: &Env) -> Outcome {
    let probe = ok!(Probe::new());
    let memory = ok!(Mapped::new(env, 4 * PAGE));
    let protect = |page: u64, count: u64, flags| {
        memory_protect(
            env.domain,
            memory.address + page * PAGE,
            count * PAGE,
            flags,
        )
    };
    // mov eax, 42; ret
    // SAFETY: our own memory.
    unsafe { (memory.address as *mut [u8; 6]).write([0xb8, 42, 0, 0, 0, 0xc3]) };
    ok!(protect(0, 1, RX));
    check!(!probe.writes(memory.address) && probe.reads(memory.address));
    // SAFETY: the function was written above and is executable now.
    let code: extern "C" fn() -> u32 = unsafe { core::mem::transmute(memory.address) };
    check!(code() == 42);
    check!(protect(0, 1, RW | RX) == Err(Error::Invalid));
    // Only the middle.
    ok!(protect(2, 1, RO));
    check!(probe.writes(memory.address + PAGE));
    check!(!probe.writes(memory.address + 2 * PAGE));
    check!(probe.writes(memory.address + 3 * PAGE));
    ok!(protect(2, 1, 0));
    check!(!probe.reads(memory.address + 2 * PAGE));
    ok!(protect(0, 4, RW));
    check!(probe.writes(memory.address + 2 * PAGE) && probe.writes(memory.address));
    check!(protect(3, 2, RW) == Err(Error::NotFound));
    check!(protect(0, 0, RW) == Err(Error::Invalid));
    check!(protect(0, 1, FIXED) == Err(Error::Invalid));
    Ok(())
}

/// A lease is revoked while another thread maps memory through it, which takes
/// a moment as there are many pages: when the call returns nobody can use any
/// of them.
pub fn revoked_while_mapping(env: &Env) -> Outcome {
    const SIZE: u64 = 64 << 20;
    const PLACE: u64 = 0x6_0000_0000;
    struct State {
        domain: u64,
        leased: u64,
        begun: AtomicU32,
    }
    extern "C" fn mapper(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &State = unsafe { shared(address) };
        state.begun.store(1, Ordering::SeqCst);
        // Fails if the lease has ended before; either is fine.
        let _ = memory_map(state.domain, state.leased, 0, SIZE, PLACE, RW | FIXED);
        end_thread()
    }
    let probe = ok!(Probe::new());
    let memory = ok!(memory_create(SIZE, memory_flags::COMMIT.into()));
    for round in 0..32u64 {
        let mut pair = [RawHandle::INVALID; 2];
        ok!(handle_lease(memory, SAME, at_mut(&mut pair)));
        let [leased, lease] = pair.map(|h| u64::from(h.0));
        let state = State {
            domain: env.domain,
            leased,
            begun: AtomicU32::new(0),
        };
        let thread = ok!(Thread::spawn(env, mapper, &state, 0));
        while state.begun.load(Ordering::SeqCst) == 0 {
            ok!(thread_yield());
        }
        let moment = now() + round * 20_000;
        while now() < moment {}
        let revoked = lease_revoke(lease);
        let usable = probe.reads(PLACE) || probe.writes(PLACE);
        ok!(thread.join());
        ok!(revoked);
        check!(!usable && !probe.reads(PLACE + SIZE - PAGE));
        ok!(handle_close(leased));
        ok!(handle_close(lease));
    }
    ok!(handle_close(memory));
    Ok(())
}

/// A lease is revoked while another thread copies through it: when the call
/// returns the copy is over. It writes nothing any more and gets nothing that
/// is written later.
pub fn revoked_while_copying(env: &Env) -> Outcome {
    const SIZE: u64 = 32 << 20;
    const OLD: u64 = 0x1111;
    const NEW: u64 = 0x2222;
    struct State {
        leased: u64,
        /// Our side of the copy.
        buffer: u64,
        write: bool,
        result: AtomicU32,
    }
    extern "C" fn copier(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &State = unsafe { shared(address) };
        let result = if state.write {
            memory_write(state.leased, state.buffer, 0, SIZE)
        } else {
            memory_read(state.leased, state.buffer, 0, SIZE)
        };
        let code = result.map_or_else(|error| error as u32, |_| 0);
        state.result.store(code, Ordering::SeqCst);
        end_thread()
    }
    let first = |memory: u64, page: u64| -> Result<u64> {
        let mut word = 0;
        memory_read(memory, at_mut(&mut word), page * PAGE, 8)?;
        Ok(word)
    };
    let fill = |memory: u64, value: u64, from: u64| -> Result<()> {
        (from..SIZE / PAGE)
            .try_for_each(|page| memory_write(memory, at(&value), page * PAGE, 8).map(|_| ()))
    };
    let mut interrupted = [0; 2];
    for round in 0..12 {
        let write = round % 2 == 0;
        // Copied from `source` to `target`; one of them is behind the lease.
        let (source, target) = (ok!(memory_create(SIZE, 0)), ok!(memory_create(SIZE, 0)));
        ok!(fill(source, OLD, 0));
        let (behind, own) = if write {
            (target, source)
        } else {
            (source, target)
        };
        let mut pair = [RawHandle::INVALID; 2];
        ok!(handle_lease(behind, SAME, at_mut(&mut pair)));
        let [leased, lease] = pair.map(|h| u64::from(h.0));
        let state = State {
            leased,
            buffer: ok!(memory_map(env.domain, own, 0, SIZE, 0, RW)),
            write,
            result: AtomicU32::new(u32::MAX),
        };
        let thread = ok!(Thread::spawn(env, copier, &state, 0));
        while ok!(first(target, 0)) == 0 {}
        let revoked = lease_revoke(lease);
        let reached = (0..SIZE / PAGE)
            .take_while(|page| first(target, *page) == Ok(OLD))
            .count() as u64;
        if !write {
            // What is written now is not for the borrower. A page may be on
            // its way out, read before the end of the lease.
            ok!(fill(source, NEW, 0));
        }
        ok!(thread.join());
        ok!(revoked);
        let complete = state.result.load(Ordering::SeqCst) == 0;
        check!(complete || state.result.load(Ordering::SeqCst) == Error::Revoked as u32);
        interrupted[round % 2] += u32::from(!complete);
        for page in reached..SIZE / PAGE {
            let word = ok!(first(target, page));
            check!(word == 0 || !write && page == reached && word == OLD);
        }
        ok!(memory_unmap(env.domain, state.buffer, SIZE));
        for handle in [source, target, leased, lease] {
            ok!(handle_close(handle));
        }
    }
    // Else this has tested nothing.
    check!(interrupted.iter().all(|count| *count > 0));
    Ok(())
}

pub fn slice(env: &Env) -> Outcome {
    let mut memory = ok!(Mapped::new(env, 4 * PAGE));
    memory.bytes()[PAGE as usize] = 7;
    let slice = ok!(memory_slice(memory.handle, PAGE, 2 * PAGE));
    let mut size = 0u64;
    ok!(object_info(
        slice,
        Topic::MemorySize as u64,
        at_mut(&mut size),
        8
    ));
    check!(size == 2 * PAGE);
    let mut byte = [0u8];
    ok!(memory_read(slice, at_mut(&mut byte), 0, 1));
    check!(byte[0] == 7);
    ok!(memory_write(slice, at(&[8u8]), PAGE, 1));
    check!(memory.bytes()[2 * PAGE as usize] == 8);
    check!(memory_map(env.domain, slice, 0, 3 * PAGE, 0, RO) == Err(Error::Invalid));
    check!(memory_slice(slice, PAGE, 2 * PAGE) == Err(Error::Invalid));
    check!(memory_slice(slice, 1, PAGE) == Err(Error::Invalid));
    check!(memory_slice(slice, 0, 0) == Err(Error::Invalid));
    check!(memory_slice(slice, u64::MAX - PAGE + 1, PAGE) == Err(Error::Invalid));
    let single = ok!(handle_duplicate(slice, Rights::READ.0.into()));
    check!(memory_slice(single, 0, PAGE) == Err(Error::Denied));
    // The slice outlives the memory it came from.
    drop(memory);
    ok!(memory_read(slice, at_mut(&mut byte), PAGE, 1));
    check!(byte[0] == 8);
    ok!(handle_close(slice));
    ok!(handle_close(single));
    Ok(())
}

pub fn large(env: &Env) -> Outcome {
    const SIZE: u64 = 256 << 20;
    let before = ok!(stats(env.domain)).memory_bytes;
    {
        let memory = ok!(Mapped::new(env, SIZE));
        let words = memory.words();
        let mut random = Sequence(42);
        for _ in 0..500 {
            let index = random.below(SIZE / 4) as usize;
            check!(matches!(words[index].load(Ordering::Relaxed), 0 | 1));
            words[index].store(1, Ordering::Relaxed);
        }
        let used = ok!(stats(env.domain)).memory_bytes - before;
        // Touched pages plus tables, not 256 MiB.
        check!(used > 400 * PAGE && used < 1200 * PAGE);
    }
    // Empty page tables are given back in larger groups.
    check!(ok!(stats(env.domain)).memory_bytes <= before + 64 * PAGE);
    Ok(())
}

/// Takes all memory of the machine: calls fail in an orderly way, and after
/// giving it back everything works again. Only in small machines, because the
/// host has to provide what we touch.
pub fn exhausted(env: &Env) -> Outcome {
    if env.system().memory_total > 1 << 30 {
        env.log("machine too large, exhaustion not tested");
        return Ok(());
    }
    let commit = memory_flags::COMMIT.into();
    let free = env.system().memory_free;
    // Large pieces first, then the rest.
    let mut blocks = [0u64; 1100];
    let mut count = 0;
    for size in [1 << 20, 16 * PAGE, PAGE] {
        while count < blocks.len()
            && let Ok(memory) = memory_create(size, commit)
        {
            blocks[count] = memory;
            count += 1;
        }
    }
    check!(memory_create(PAGE, commit) == Err(Error::NoMemory));
    // Messages may use a part of what the kernel keeps for itself.
    let mut channels = [[0u64; 2]; 16];
    let mut last = Ok(());
    for pair in &mut channels {
        *pair = ok!(channel());
        while last.is_ok() {
            last = send(pair[0], &[1; 4000], &[]);
        }
        if last != Err(Error::Full) {
            break;
        }
        last = Ok(());
    }
    check!(last == Err(Error::NoMemory));
    let options = DomainOptions::default();
    check!(Child::start(env, "hopeless", crate::child::ECHO, &options).is_err());
    for handle in channels.iter().flatten().chain(&blocks) {
        if *handle != 0 {
            ok!(handle_close(*handle));
        }
    }
    // Back to normal.
    check!(env.system().memory_free + (4 << 20) > free);
    let child = ok!(Child::start(env, "hopeful", crate::child::ECHO, &options));
    ok!(send(child.channel, b"alive", &[]));
    let mut buffer = [0u8; 8];
    check!(ok!(receive_blocking(child.channel, &mut buffer)) == (5, 0));
    Ok(())
}
