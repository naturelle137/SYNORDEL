use core::arch::asm;
use core::mem::MaybeUninit;
use core::sync::atomic::AtomicU32;

use synordel_abi::{
    CacheMode, CallArgs, Clock, Deadline, DomainOptions, Error, HandleInfo, MsiInfo, Packet,
    PowerAction, Profile, RawHandle, ReadInfo, Result, Rights, Syscall, Topic,
};

/// # Safety
/// The arguments must satisfy the contract of `number` in `abi::syscall`:
/// pointers valid for the given length, and no change to memory the program
/// still uses.
#[inline(always)]
unsafe fn syscall(number: Syscall, arguments: [u64; 6]) -> Result<u64> {
    // SAFETY: passed on to the caller.
    unsafe { syscall_with_value(number, arguments) }.map_err(|(error, _)| error)
}

/// Like [`syscall`]; a failed call also returns its value, which a few of
/// them use.
///
/// # Safety
/// As for [`syscall`].
#[inline(always)]
unsafe fn syscall_with_value(
    number: Syscall,
    arguments: [u64; 6],
) -> core::result::Result<u64, (Error, u64)> {
    let status: u64;
    let value: u64;
    // SAFETY: the kernel preserves everything except rax, rdx, rcx and r11;
    // the caller vouches for the arguments.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number as u64 => status,
            in("rdi") arguments[0],
            in("rsi") arguments[1],
            inlateout("rdx") arguments[2] => value,
            in("r10") arguments[3],
            in("r8") arguments[4],
            in("r9") arguments[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    if status == 0 {
        Ok(value)
    } else {
        let error = Error::from_code(status as u32).unwrap_or(Error::Internal);
        Err((error, value))
    }
}

/// Issues a call whose arguments the kernel validates completely or whose
/// pointers come from live references.
macro_rules! call {
    ($name:ident $(, $argument:expr)* $(,)?) => {
        // SAFETY: every pointer passed by the wrappers below is derived from
        // a reference or slice that outlives the call; unsafe wrappers pass
        // the obligation on to their caller.
        unsafe { syscall(Syscall::$name, pad([$($argument as u64),*])) }
    };
}

/// Unused argument registers are zero.
#[inline(always)]
fn pad<const N: usize>(arguments: [u64; N]) -> [u64; 6] {
    let mut all = [0; 6];
    all[..N].copy_from_slice(&arguments);
    all
}

fn handle(value: u64) -> RawHandle {
    RawHandle(value as u32)
}

// ---- capabilities ---------------------------------------------------------

pub fn handle_close(object: RawHandle) -> Result<()> {
    call!(HandleClose, object.0).map(drop)
}

pub fn handle_duplicate(object: RawHandle, rights: Rights) -> Result<RawHandle> {
    call!(HandleDuplicate, object.0, rights.0).map(handle)
}

pub fn handle_inspect(object: RawHandle) -> Result<HandleInfo> {
    let mut info = HandleInfo::default();
    call!(HandleInspect, object.0, &raw mut info)?;
    Ok(info)
}

/// Returns `[derived, lease]`.
pub fn handle_lease(object: RawHandle, rights: Rights) -> Result<[RawHandle; 2]> {
    let mut handles = [RawHandle::INVALID; 2];
    call!(HandleLease, object.0, rights.0, handles.as_mut_ptr())?;
    Ok(handles)
}

pub fn lease_revoke(lease: RawHandle) -> Result<()> {
    call!(LeaseRevoke, lease.0).map(drop)
}

pub fn authority_restrict(authority: RawHandle, mask: u32) -> Result<RawHandle> {
    call!(AuthorityRestrict, authority.0, mask).map(handle)
}

// ---- waiting and signals ----------------------------------------------------

pub fn object_wait(object: RawHandle, signals: u32, deadline: Deadline) -> Result<u32> {
    call!(ObjectWait, object.0, signals, deadline).map(|signals| signals as u32)
}

pub fn object_watch(port: RawHandle, object: RawHandle, key: u64, signals: u32) -> Result<()> {
    call!(ObjectWatch, port.0, object.0, key, signals).map(drop)
}

pub fn object_unwatch(port: RawHandle, object: RawHandle, key: u64) -> Result<()> {
    call!(ObjectUnwatch, port.0, object.0, key).map(drop)
}

pub fn object_signal(object: RawHandle, clear: u32, set: u32) -> Result<()> {
    call!(ObjectSignal, object.0, clear, set).map(drop)
}

/// Returns the bytes available, which may exceed the buffer.
pub fn object_info(object: RawHandle, topic: Topic, buffer: &mut [u8]) -> Result<usize> {
    call!(
        ObjectInfo,
        object.0,
        topic as u32,
        buffer.as_mut_ptr(),
        buffer.len()
    )
    .map(|available| available as usize)
}

// ---- domains and threads ------------------------------------------------------

pub fn domain_create(
    authority: RawHandle,
    name: &str,
    options: &DomainOptions,
) -> Result<RawHandle> {
    call!(
        DomainCreate,
        authority.0,
        name.as_ptr(),
        name.len(),
        &raw const *options
    )
    .map(handle)
}

/// `startup` moves into the domain unless the call fails.
pub fn domain_start(
    domain: RawHandle,
    thread: RawHandle,
    entry: u64,
    stack_top: u64,
    startup: RawHandle,
    argument: u64,
) -> Result<()> {
    call!(
        DomainStart,
        domain.0,
        thread.0,
        entry,
        stack_top,
        startup.0,
        argument
    )
    .map(drop)
}

pub fn domain_kill(domain: RawHandle, code: i32) -> Result<()> {
    call!(DomainKill, domain.0, code).map(drop)
}

pub fn domain_exit(code: i32) -> ! {
    let _ = call!(DomainExit, code);
    // The call returns only if the kernel is broken; stop in a way that is
    // reported as a fault instead of running on.
    // SAFETY: ud2 raises an exception and nothing else.
    unsafe { asm!("ud2", options(noreturn, nomem, nostack)) }
}

pub fn thread_create(domain: RawHandle, name: &str) -> Result<RawHandle> {
    call!(ThreadCreate, domain.0, name.as_ptr(), name.len()).map(handle)
}

/// # Safety
/// `entry` must be a function that never returns and accepts two integer
/// arguments, `stack_top` the end of a stack owned by the new thread alone.
pub unsafe fn thread_start(
    thread: RawHandle,
    entry: u64,
    stack_top: u64,
    argument0: u64,
    argument1: u64,
) -> Result<()> {
    call!(
        ThreadStart,
        thread.0,
        entry,
        stack_top,
        argument0,
        argument1
    )
    .map(drop)
}

/// Unmaps the calling thread's stack and ends the thread.
///
/// # Safety
/// `base..base + len` must be the mapping of the current stack and nothing in
/// it may be used afterwards, by any thread.
pub unsafe fn thread_exit_unmap(domain: RawHandle, base: u64, len: u64) -> ! {
    // SAFETY: system calls run on the kernel's stack and the user stack is not
    // touched between the two instructions, so losing it is harmless.
    unsafe {
        asm!(
            "syscall",
            "mov eax, {exit}",
            "syscall",
            "ud2",
            exit = const Syscall::ThreadExit as u32,
            in("rax") Syscall::MemoryUnmap as u64,
            in("rdi") u64::from(domain.0),
            in("rsi") base,
            in("rdx") len,
            options(noreturn, nostack),
        )
    }
}

pub fn thread_set_profile(
    thread: RawHandle,
    authority: RawHandle,
    profile: &Profile,
) -> Result<()> {
    call!(ThreadSetProfile, thread.0, authority.0, &raw const *profile).map(drop)
}

pub fn thread_yield() {
    let _ = call!(ThreadYield);
}

pub fn thread_self() -> Result<RawHandle> {
    call!(ThreadSelf).map(handle)
}

pub fn domain_self() -> Result<RawHandle> {
    call!(DomainSelf).map(handle)
}

/// # Safety
/// Only [`crate::local`] may call this: it reads its block through FS.
pub unsafe fn thread_set_tls(base: u64) -> Result<()> {
    call!(ThreadSetTls, base).map(drop)
}

// ---- memory ---------------------------------------------------------------------

pub fn memory_create(size: u64, flags: u32) -> Result<RawHandle> {
    call!(MemoryCreate, size, flags).map(handle)
}

pub fn memory_create_physical(
    authority: RawHandle,
    address: u64,
    size: u64,
    mode: CacheMode,
) -> Result<RawHandle> {
    call!(
        MemoryCreatePhysical,
        authority.0,
        address,
        size,
        mode as u32
    )
    .map(handle)
}

/// Returns the memory and its bus address.
pub fn memory_create_dma(authority: RawHandle, size: u64) -> Result<(RawHandle, u64)> {
    let mut address = 0u64;
    let memory = call!(MemoryCreateDma, authority.0, size, &raw mut address)?;
    Ok((handle(memory), address))
}

pub fn memory_read(memory: RawHandle, offset: u64, buffer: &mut [u8]) -> Result<()> {
    call!(
        MemoryRead,
        memory.0,
        buffer.as_mut_ptr(),
        offset,
        buffer.len()
    )
    .map(drop)
}

pub fn memory_write(memory: RawHandle, offset: u64, data: &[u8]) -> Result<()> {
    call!(MemoryWrite, memory.0, data.as_ptr(), offset, data.len()).map(drop)
}

/// The kernel never replaces an existing mapping, so this is safe.
pub fn memory_map(
    domain: RawHandle,
    memory: RawHandle,
    offset: u64,
    len: u64,
    address: u64,
    flags: u32,
) -> Result<u64> {
    call!(MemoryMap, domain.0, memory.0, offset, len, address, flags)
}

/// # Safety
/// If `domain` is the calling domain, nothing may use the range any more.
pub unsafe fn memory_unmap(domain: RawHandle, address: u64, len: u64) -> Result<()> {
    call!(MemoryUnmap, domain.0, address, len).map(drop)
}

/// # Safety
/// If `domain` is the calling domain, later uses of the range must respect
/// the new flags.
pub unsafe fn memory_protect(domain: RawHandle, address: u64, len: u64, flags: u32) -> Result<()> {
    call!(MemoryProtect, domain.0, address, len, flags).map(drop)
}

pub fn memory_slice(memory: RawHandle, offset: u64, len: u64) -> Result<RawHandle> {
    call!(MemorySlice, memory.0, offset, len).map(handle)
}

// ---- communication ----------------------------------------------------------------

pub fn channel_create() -> Result<[RawHandle; 2]> {
    let mut ends = [RawHandle::INVALID; 2];
    call!(ChannelCreate, ends.as_mut_ptr())?;
    Ok(ends)
}

/// On success the handles belong to the message.
pub fn channel_write(channel: RawHandle, bytes: &[u8], handles: &[RawHandle]) -> Result<()> {
    call!(
        ChannelWrite,
        channel.0,
        bytes.as_ptr(),
        bytes.len(),
        handles.as_ptr(),
        handles.len()
    )
    .map(drop)
}

/// On `TooSmall`, `info` holds the needed sizes and the message stays queued.
pub fn channel_read(
    channel: RawHandle,
    bytes: &mut [MaybeUninit<u8>],
    handles: &mut [RawHandle],
    info: &mut ReadInfo,
) -> Result<()> {
    call!(
        ChannelRead,
        channel.0,
        bytes.as_mut_ptr(),
        bytes.len(),
        handles.as_mut_ptr(),
        handles.len(),
        &raw mut *info
    )
    .map(drop)
}

pub fn channel_call(
    channel: RawHandle,
    request: &[u8],
    request_handles: &[RawHandle],
    reply: &mut [MaybeUninit<u8>],
    reply_handles: &mut [RawHandle],
    deadline: Deadline,
    info: &mut ReadInfo,
) -> Result<()> {
    let arguments = CallArgs {
        request: request.as_ptr(),
        request_len: request.len() as u32,
        request_handle_count: request_handles.len() as u32,
        request_handles: request_handles.as_ptr(),
        reply: reply.as_mut_ptr().cast(),
        reply_capacity: reply.len() as u32,
        reply_handle_capacity: reply_handles.len() as u32,
        reply_handles: reply_handles.as_mut_ptr(),
    };
    call!(
        ChannelCall,
        channel.0,
        &raw const arguments,
        deadline,
        &raw mut *info
    )
    .map(drop)
}

pub fn port_create() -> Result<RawHandle> {
    call!(PortCreate).map(handle)
}

pub fn port_queue(port: RawHandle, packet: &Packet) -> Result<()> {
    call!(PortQueue, port.0, &raw const *packet).map(drop)
}

pub fn port_wait(port: RawHandle, packets: &mut [Packet], deadline: Deadline) -> Result<usize> {
    call!(
        PortWait,
        port.0,
        packets.as_mut_ptr(),
        packets.len(),
        deadline
    )
    .map(|count| (count as usize).min(packets.len()))
}

pub fn event_create() -> Result<RawHandle> {
    call!(EventCreate).map(handle)
}

pub fn timer_create() -> Result<RawHandle> {
    call!(TimerCreate).map(handle)
}

pub fn timer_set(timer: RawHandle, deadline: Deadline, period: u64) -> Result<()> {
    call!(TimerSet, timer.0, deadline, period).map(drop)
}

pub fn timer_cancel(timer: RawHandle) -> Result<()> {
    call!(TimerCancel, timer.0).map(drop)
}

/// Returns at once if the value differs; may also return without reason.
pub fn futex_wait(futex: &AtomicU32, expected: u32, deadline: Deadline) -> Result<()> {
    call!(FutexWait, futex.as_ptr(), expected, deadline).map(drop)
}

pub fn futex_wake(futex: &AtomicU32, count: u32) {
    let _ = call!(FutexWake, futex.as_ptr(), count);
}

// ---- devices ------------------------------------------------------------------------

pub fn interrupt_create_msi(authority: RawHandle) -> Result<(RawHandle, MsiInfo)> {
    let mut info = MsiInfo::default();
    let interrupt = call!(InterruptCreateMsi, authority.0, &raw mut info)?;
    Ok((handle(interrupt), info))
}

pub fn interrupt_create_gsi(authority: RawHandle, number: u32, flags: u32) -> Result<RawHandle> {
    call!(InterruptCreateGsi, authority.0, number, flags).map(handle)
}

pub fn interrupt_ack(interrupt: RawHandle) -> Result<()> {
    call!(InterruptAck, interrupt.0).map(drop)
}

pub fn io_ports_create(authority: RawHandle, base: u16, count: u16) -> Result<RawHandle> {
    call!(IoPortsCreate, authority.0, base, count).map(handle)
}

pub fn io_port_read(ports: RawHandle, offset: u16, width: u32) -> Result<u32> {
    call!(IoPortRead, ports.0, offset, width).map(|value| value as u32)
}

pub fn io_port_write(ports: RawHandle, offset: u16, width: u32, value: u32) -> Result<()> {
    call!(IoPortWrite, ports.0, offset, width, value).map(drop)
}

// ---- system ---------------------------------------------------------------------------

pub fn clock_get(clock: Clock) -> u64 {
    call!(ClockGet, clock as u32).unwrap_or(0)
}

pub fn clock_set(authority: RawHandle, unix_ns: u64) -> Result<()> {
    call!(ClockSet, authority.0, unix_ns).map(drop)
}

pub fn sleep(deadline: Deadline) {
    let _ = call!(Sleep, deadline);
}

pub fn random_get(buffer: &mut [u8]) -> Result<()> {
    call!(RandomGet, buffer.as_mut_ptr(), buffer.len()).map(drop)
}

pub fn log_write(authority: RawHandle, line: &[u8]) -> Result<()> {
    call!(LogWrite, authority.0, line.as_ptr(), line.len()).map(drop)
}

/// With `NotFound` comes the oldest offset that is still available.
pub fn log_read(
    authority: RawHandle,
    buffer: &mut [u8],
    offset: u64,
) -> core::result::Result<usize, (Error, u64)> {
    let arguments = [
        u64::from(authority.0),
        buffer.as_mut_ptr() as u64,
        buffer.len() as u64,
        offset,
    ];
    // SAFETY: the kernel writes at most `buffer.len()` bytes to the buffer.
    unsafe { syscall_with_value(Syscall::LogRead, pad(arguments)) }
        .map(|count| (count as usize).min(buffer.len()))
}

pub fn system_power(authority: RawHandle, action: PowerAction) -> Result<()> {
    call!(SystemPower, authority.0, action as u32).map(drop)
}
