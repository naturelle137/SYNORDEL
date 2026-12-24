//! What the tests share: log, statistics, threads, memory, child domains.

use core::fmt;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use synordel_abi::boot::{BOOT_MAGIC, InitMessage, init_handle};
use synordel_abi::bundle::{BundleEntry, BundleHeader};
use synordel_abi::*;

use crate::sys::*;

pub type Outcome = core::result::Result<(), &'static str>;

pub const PAGE: u64 = PAGE_SIZE as u64;
pub const MS: u64 = 1_000_000;
pub const RW: u64 = (memory_flags::READ | memory_flags::WRITE) as u64;
pub const RO: u64 = memory_flags::READ as u64;
pub const RX: u64 = (memory_flags::READ | memory_flags::EXECUTE) as u64;
pub const FIXED: u64 = memory_flags::FIXED as u64;
pub const SAME: u64 = Rights::SAME.0 as u64;

static LAST_ERROR: AtomicU32 = AtomicU32::new(0);
static LOG: AtomicU64 = AtomicU64::new(0);

pub fn remember(error: Error) {
    LAST_ERROR.store(error as u32, Ordering::Relaxed);
}

pub fn last_error() -> Option<Error> {
    Error::from_code(LAST_ERROR.load(Ordering::Relaxed))
}

pub fn panic_log(text: &str) {
    let _ = log_write(LOG.load(Ordering::Relaxed), at(text), text.len() as u64);
}

/// Text without allocation; what does not fit is dropped.
pub struct Buffer<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Buffer<N> {
    pub fn new() -> Self {
        Buffer {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

impl<const N: usize> fmt::Write for Buffer<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let count = text.floor_char_boundary(N - self.len);
        self.bytes[self.len..self.len + count].copy_from_slice(&text.as_bytes()[..count]);
        self.len += count;
        Ok(())
    }
}

/// Everything the kernel gave to the first component.
pub struct Env {
    pub message: InitMessage,
    pub authority: u64,
    pub bundle: u64,
    pub framebuffer: u64,
    /// Our own domain.
    pub domain: u64,
}

impl Env {
    pub fn receive(channel: u64) -> Env {
        let mut message = MaybeUninit::<InitMessage>::uninit();
        let mut handles = [RawHandle::INVALID; 4];
        let mut info = ReadInfo::default();
        let size = size_of::<InitMessage>() as u64;
        channel_read(
            channel,
            at_mut(&mut message),
            size,
            at_mut(&mut handles),
            4,
            at_mut(&mut info),
        )
        .expect("startup message");
        assert!(u64::from(info.bytes) == size && info.handles as usize == init_handle::COUNT);
        // SAFETY: plain integers, all bytes were written.
        let message = unsafe { message.assume_init() };
        assert!(message.magic == BOOT_MAGIC);
        let env = Env {
            message,
            authority: handles[init_handle::AUTHORITY].0.into(),
            bundle: handles[init_handle::BUNDLE].0.into(),
            framebuffer: handles[init_handle::FRAMEBUFFER].0.into(),
            domain: domain_self().expect("own domain"),
        };
        LOG.store(env.authority, Ordering::Relaxed);
        handle_close(channel).expect("startup channel");
        env
    }

    pub fn log(&self, text: &str) {
        let _ = log_write(self.authority, at(text), text.len() as u64);
    }

    pub fn command_line(&self) -> &str {
        let len = self.message.command_line_len as usize;
        core::str::from_utf8(&self.message.command_line[..len]).unwrap_or("")
    }

    pub fn system(&self) -> SystemStats {
        let mut stats = SystemStats::default();
        let size = size_of::<SystemStats>() as u64;
        object_info(
            self.authority,
            Topic::System as u64,
            at_mut(&mut stats),
            size,
        )
        .expect("system statistics");
        stats
    }

    pub fn handles(&self) -> u32 {
        stats(self.domain).expect("own statistics").handles
    }

    /// Whether the number of kernel objects returns to `objects`: domains and
    /// threads take a moment to go.
    pub fn settles(&self, objects: u32) -> bool {
        (0..2000).any(|_| {
            let done = self.system().objects <= objects;
            if !done {
                let _ = sleep(now() + MS);
            }
            done
        })
    }
}

pub fn stats(domain: u64) -> Result<DomainStats> {
    let mut stats = MaybeUninit::<DomainStats>::uninit();
    let size = size_of::<DomainStats>() as u64;
    object_info(domain, Topic::Domain as u64, at_mut(&mut stats), size)?;
    // SAFETY: the call has filled the structure, which consists of integers.
    Ok(unsafe { stats.assume_init() })
}

pub fn info(handle: u64) -> Result<HandleInfo> {
    let mut info = HandleInfo::default();
    handle_inspect(handle, at_mut(&mut info))?;
    Ok(info)
}

/// Memory mapped into our own domain, gone when dropped.
pub struct Mapped {
    pub handle: u64,
    pub address: u64,
    size: u64,
    domain: u64,
}

impl Mapped {
    pub fn new(env: &Env, size: u64) -> Result<Mapped> {
        let handle = memory_create(size, 0)?;
        let address = memory_map(env.domain, handle, 0, size, 0, RW)?;
        Ok(Mapped {
            handle,
            address,
            size,
            domain: env.domain,
        })
    }

    /// Our memory as shared words.
    pub fn words(&self) -> &[AtomicU32] {
        // SAFETY: mapped for as long as `self` lives, zeroed or written by
        // tests; atomics allow concurrent use.
        unsafe { core::slice::from_raw_parts(self.address as *const _, self.size as usize / 4) }
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: as above; the tests use this only without other threads.
        unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.size as usize) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        let _ = memory_unmap(self.domain, self.address, self.size);
        let _ = handle_close(self.handle);
    }
}

pub type Entry = extern "C" fn(u64, u64) -> !;

const STACK: u64 = 32 * 1024;

/// A thread of our own domain with its stack.
pub struct Thread {
    pub handle: u64,
    _stack: Mapped,
}

impl Thread {
    pub fn new(env: &Env, name: &str) -> Result<Thread> {
        let handle = thread_create(env.domain, at(name), name.len() as u64)?;
        match Mapped::new(env, STACK) {
            Ok(stack) => Ok(Thread {
                handle,
                _stack: stack,
            }),
            Err(error) => {
                handle_close(handle)?;
                Err(error)
            }
        }
    }

    pub fn start(&self, entry: Entry, arg0: u64, arg1: u64) -> Result<()> {
        let top = self._stack.address + STACK;
        thread_start(self.handle, entry as *const () as u64, top, arg0, arg1).map(|_| ())
    }

    /// Starts a thread that gets a reference and a number.
    pub fn spawn<T: Sync>(env: &Env, entry: Entry, shared: &T, number: u64) -> Result<Thread> {
        let thread = Thread::new(env, "helper")?;
        thread.start(entry, at(shared), number)?;
        Ok(thread)
    }

    /// Restricts the thread to some processors.
    pub fn pin(&self, processors: u64) -> Result<()> {
        pin(self.handle, processors)
    }

    /// Long enough for a host that has other things to do.
    pub fn join(self) -> Result<()> {
        self.join_until(now() + 120_000 * MS)
    }

    pub fn join_until(self, deadline: u64) -> Result<()> {
        let result = object_wait(self.handle, signals::TERMINATED.into(), deadline);
        if result.is_err() {
            // Its stack is still in use.
            core::mem::forget(self);
        }
        result.map(|_| ())
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        let _ = handle_close(self.handle);
    }
}

pub fn profile(class: Class, priority: u32, affinity: u64) -> Profile {
    Profile {
        class: class as u32,
        priority,
        period_ns: 0,
        budget_ns: 0,
        affinity,
    }
}

pub fn pin(thread: u64, processors: u64) -> Result<()> {
    let profile = profile(Class::Normal, 8, processors);
    thread_set_profile(thread, 0, at(&profile)).map(|_| ())
}

/// Pins the calling thread; 0 frees it again.
pub fn pin_self(processors: u64) -> Result<()> {
    let me = thread_self()?;
    let result = pin(me, processors);
    handle_close(me)?;
    result
}

/// Reference passed to a thread or in shared memory.
///
/// # Safety
/// `address` comes from a `&T` (or a mapping) that outlives the use.
pub unsafe fn shared<'a, T>(address: u64) -> &'a T {
    // SAFETY: promise of the caller.
    unsafe { &*(address as *const T) }
}

pub fn end_thread() -> ! {
    let _ = thread_exit();
    unreachable!()
}

pub fn channel() -> Result<[u64; 2]> {
    let mut pair = [RawHandle::INVALID; 2];
    channel_create(at_mut(&mut pair))?;
    Ok(pair.map(|h| h.0.into()))
}

pub fn send(channel: u64, bytes: &[u8], handles: &[u64]) -> Result<()> {
    let mut raws = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
    for (raw, handle) in raws.iter_mut().zip(handles) {
        *raw = RawHandle(*handle as u32);
    }
    channel_write(
        channel,
        at(bytes),
        bytes.len() as u64,
        at(&raws),
        handles.len() as u64,
    )
    .map(|_| ())
}

/// Reads one message with up to one handle.
pub fn receive(channel: u64, bytes: &mut [u8]) -> Result<(usize, u64)> {
    let mut handle = RawHandle::INVALID;
    let mut info = ReadInfo::default();
    let len = bytes.len() as u64;
    channel_read(
        channel,
        at_mut(bytes),
        len,
        at_mut(&mut handle),
        1,
        at_mut(&mut info),
    )?;
    Ok((info.bytes as usize, handle.0.into()))
}

pub fn receive_blocking(channel: u64, bytes: &mut [u8]) -> Result<(usize, u64)> {
    loop {
        match receive(channel, bytes) {
            Err(Error::Empty) => {
                let mask = signals::READABLE | signals::PEER_CLOSED;
                object_wait(channel, mask.into(), now() + 30_000 * MS)?;
            }
            result => return result,
        }
    }
}

/// Request and answer over a channel; the first four bytes are the
/// transaction.
pub fn request(channel: u64, request: &[u8], reply: &mut [u8], deadline: u64) -> Result<usize> {
    let mut handles = [RawHandle::INVALID; 1];
    let mut info = ReadInfo::default();
    let arguments = CallArgs {
        request: request.as_ptr(),
        request_len: request.len() as u32,
        request_handle_count: 0,
        request_handles: core::ptr::null(),
        reply: reply.as_mut_ptr(),
        reply_capacity: reply.len() as u32,
        reply_handle_capacity: 1,
        reply_handles: handles.as_mut_ptr(),
    };
    channel_call(channel, at(&arguments), deadline, at_mut(&mut info))?;
    Ok(info.bytes as usize)
}

/// Another domain that runs this program.
pub struct Child {
    pub domain: u64,
    /// Our end of its startup channel.
    pub channel: u64,
    thread: u64,
}

/// Where children are loaded.
const CHILD_BASE: u64 = 0x20_0000_0000;

impl Child {
    pub fn start(env: &Env, name: &str, part: u64, options: &DomainOptions) -> Result<Child> {
        let domain = domain_create(env.authority, at(name), name.len() as u64, at(options))?;
        let child = Self::load(env, domain, part);
        if child.is_err() {
            handle_close(domain)?;
        }
        child
    }

    /// Program loader in small: code is mapped from the bundle, data copied.
    fn load(env: &Env, domain: u64, part: u64) -> Result<Child> {
        let mut size = 0u64;
        object_info(env.bundle, Topic::MemorySize as u64, at_mut(&mut size), 8)?;
        let bundle = memory_map(env.domain, env.bundle, 0, size, 0, RO)?;
        // SAFETY: mapped above until the end of this function.
        let file = unsafe { program(bundle) };
        let word = |at: u64| -> u64 {
            // SAFETY: headers of our own valid ELF file.
            unsafe { ((file + at) as *const u64).read_unaligned() }
        };
        let entry = word(24);
        let headers = word(32);
        let count = word(56) & 0xffff;
        for index in 0..count {
            let header = headers + index * 56;
            let (kind, flags) = (word(header) as u32, (word(header) >> 32) as u32);
            if kind != 1 {
                continue;
            }
            let (offset, address) = (word(header + 8), word(header + 16));
            let (file_size, size) = (word(header + 32), word(header + 40));
            let start = address & !(PAGE - 1);
            let pages = (address + size).next_multiple_of(PAGE) - start;
            let place = CHILD_BASE + start;
            if flags & 1 != 0 {
                let from = file - bundle + (offset & !(PAGE - 1));
                let slice = memory_slice(env.bundle, from, pages)?;
                memory_map(domain, slice, 0, pages, place, RX | FIXED)?;
                handle_close(slice)?;
            } else {
                let memory = memory_create(pages, 0)?;
                memory_write(memory, file + offset, address - start, file_size)?;
                relocate(memory, &word, headers, count, start, pages)?;
                let protection = if flags & 2 != 0 { RW } else { RO };
                memory_map(domain, memory, 0, pages, place, protection | FIXED)?;
                handle_close(memory)?;
            }
        }
        memory_unmap(env.domain, bundle, size)?;

        let stack = memory_create(2 * STACK, 0)?;
        let bottom = memory_map(domain, stack, 0, 2 * STACK, 0, RW)?;
        handle_close(stack)?;
        let thread = thread_create(domain, at("main"), 4)?;
        let [ours, theirs] = channel()?;
        domain_start(
            domain,
            thread,
            CHILD_BASE + entry,
            bottom + 2 * STACK,
            theirs,
            part,
        )?;
        Ok(Child {
            domain,
            channel: ours,
            thread,
        })
    }

    /// Waits for the end; returns state and exit code.
    pub fn end(&self) -> Result<(u32, i32)> {
        object_wait(self.domain, signals::TERMINATED.into(), now() + 30_000 * MS)?;
        let stats = stats(self.domain)?;
        Ok((stats.state, stats.exit_code))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = domain_kill(self.domain, 0);
        for handle in [self.domain, self.channel, self.thread] {
            let _ = handle_close(handle);
        }
    }
}

/// Address of our own ELF file inside the mapped bundle.
///
/// # Safety
/// `bundle` is the mapped system bundle.
unsafe fn program(bundle: u64) -> u64 {
    // SAFETY: the kernel has found this program there, so header and entries
    // are valid.
    unsafe {
        let header = &*(bundle as *const BundleHeader);
        let entries = (bundle as usize + size_of::<BundleHeader>()) as *const BundleEntry;
        (0..header.count as usize)
            .map(|index| &*entries.add(index))
            .find(|entry| entry.name.starts_with(b"component/init\0"))
            .map(|entry| bundle + entry.offset)
            .expect("we are in the bundle")
    }
}

/// Applies the relative relocations that lie in `start..start + pages`.
fn relocate(
    memory: u64,
    word: &impl Fn(u64) -> u64,
    headers: u64,
    count: u64,
    start: u64,
    pages: u64,
) -> Result<()> {
    // Virtual address → offset in the file.
    let locate = |address: u64| {
        (0..count)
            .map(|index| headers + index * 56)
            .filter(|h| word(*h) as u32 == 1)
            .find(|h| (word(h + 16)..word(h + 16) + word(h + 32)).contains(&address))
            .map(|h| address - word(h + 16) + word(h + 8))
    };
    let Some(dynamic) = (0..count)
        .map(|index| headers + index * 56)
        .find(|h| word(*h) as u32 == 2)
    else {
        return Ok(());
    };
    let (mut table, mut size) = (0, 0);
    for index in 0..word(dynamic + 40) / 16 {
        let entry = word(dynamic + 8) + index * 16;
        match word(entry) {
            0 => break,
            7 => table = locate(word(entry + 8)).ok_or(Error::Invalid)?,
            8 => size = word(entry + 8),
            _ => {}
        }
    }
    for index in 0..size / 24 {
        let entry = table + index * 24;
        let (target, addend) = (word(entry), word(entry + 16));
        if (start..start + pages).contains(&target) {
            let value = CHILD_BASE + addend;
            memory_write(memory, at(&value), target - start, 8)?;
        }
    }
    Ok(())
}

/// Small deterministic generator for stress loops.
pub struct Sequence(pub u64);

impl Sequence {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

pub fn report_fault(env: &Env, kind: usize, end: (u32, i32)) {
    use core::fmt::Write;
    let mut line = Buffer::<100>::new();
    let _ = write!(
        line,
        "fault {kind} ended with state {} code {}",
        end.0, end.1
    );
    env.log(line.as_str());
}

impl Child {
    pub fn thread(&self) -> u64 {
        self.thread
    }
}
