//! System call numbers. Arguments are listed in register order; `->` names
//! the value returned in rdx. Pointers are user addresses, lengths in bytes
//! unless noted. Every call validates handles, type and rights first.

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syscall {
    // ---- capabilities -------------------------------------------------
    /// (handle)
    HandleClose = 1,
    /// (handle, rights) -> handle. Needs DUPLICATE; keeps the lease chain.
    HandleDuplicate = 2,
    /// (handle, *mut HandleInfo)
    HandleInspect = 3,
    /// (handle, rights, *mut [RawHandle; 2]) writes [derived, lease]. Needs
    /// DUPLICATE. Everything copied or transferred from `derived` dies with
    /// the lease.
    HandleLease = 4,
    /// (lease). All derived handles return `Revoked`, memory mapped through
    /// them is unmapped in every domain. Closing a lease does NOT revoke.
    LeaseRevoke = 5,
    /// (authority, mask) -> handle with `mask & bits`.
    AuthorityRestrict = 6,

    // ---- waiting and signals ------------------------------------------
    /// (handle, signals, deadline) -> observed signals. Needs WAIT.
    ObjectWait = 10,
    /// (port, handle, key, signals). One-shot: one packet when any signal is
    /// or becomes set. Needs WAIT on handle, WRITE on port. If the capability
    /// is revoked first the packet reports `signals::REVOKED`.
    ObjectWatch = 11,
    /// (port, handle, key). Drops the watch and its undelivered packets.
    ObjectUnwatch = 12,
    /// (handle, clear, set). USER bits on any object; SIGNALED on events;
    /// SIGNALED of a timer can be cleared, which acknowledges a periodic one.
    /// Needs SIGNAL.
    ObjectSignal = 13,
    /// (handle, topic, *mut u8, len) -> bytes available (may exceed len).
    ObjectInfo = 14,

    // ---- domains and threads ------------------------------------------
    /// (authority DOMAINS, *name, name_len, *const DomainOptions) -> domain
    DomainCreate = 20,
    /// (domain, thread, entry, stack_top, startup channel | 0, arg). Moves
    /// the channel into the new domain; it starts with rdi = the handle as
    /// seen by the new domain and rsi = arg.
    DomainStart = 21,
    /// (domain, exit code). Needs MANAGE.
    DomainKill = 22,
    /// (exit code). Ends the calling domain.
    DomainExit = 23,
    /// (domain, *name, name_len) -> thread
    ThreadCreate = 24,
    /// (thread, entry, stack_top, arg0, arg1). `stack_top` is a multiple of 16;
    /// the thread starts like a called function with rsp = stack_top - 8.
    ThreadStart = 25,
    ThreadExit = 26,
    /// (thread, authority SCHEDULING | 0, *const Profile). Without authority
    /// only Background and Normal up to the default priority are allowed.
    ThreadSetProfile = 27,
    ThreadYield = 28,
    /// () -> handle to the calling thread / domain (full rights).
    ThreadSelf = 29,
    DomainSelf = 30,
    /// (base) sets FS.base of the calling thread.
    ThreadSetTls = 31,

    // ---- memory ---------------------------------------------------------
    /// (size, flags) -> memory. Zeroed.
    MemoryCreate = 40,
    /// (authority MMIO, physical address, size, CacheMode) -> memory
    MemoryCreatePhysical = 41,
    /// (authority DMA, size, *mut u64 bus address) -> memory. Contiguous.
    MemoryCreateDma = 42,
    /// (memory, *mut u8, offset, len) / (memory, *const u8, offset, len)
    MemoryRead = 43,
    MemoryWrite = 44,
    /// (domain, memory, offset, len, address hint | 0, flags) -> address
    MemoryMap = 45,
    /// (domain, address, len)
    MemoryUnmap = 46,
    /// (domain, address, len, flags)
    MemoryProtect = 47,
    /// (memory, offset, len) -> memory. Child shares the pages of the range.
    MemorySlice = 48,

    // ---- communication --------------------------------------------------
    /// (*mut [RawHandle; 2])
    ChannelCreate = 60,
    /// (channel, *bytes, len, *handles, count). Handles move (need
    /// TRANSFER); on error nothing moves.
    ChannelWrite = 61,
    /// (channel, *mut bytes, capacity, *mut handles, capacity,
    /// *mut ReadInfo). `TooSmall` leaves the message queued, sizes reported.
    ChannelRead = 62,
    /// (channel, *const CallArgs, deadline, *mut ReadInfo). The server
    /// inherits the caller's scheduling profile until it replies.
    ChannelCall = 63,
    /// () -> port
    PortCreate = 64,
    /// (port, *const Packet)
    PortQueue = 65,
    /// (port, *mut Packet, max count, deadline) -> count
    PortWait = 66,
    /// () -> event
    EventCreate = 67,
    /// () -> timer
    TimerCreate = 68,
    /// (timer, deadline, period ns | 0). Clears SIGNALED; every expiry sets
    /// it, and it stays until this or `object_signal` clears it. `Full` if the
    /// periodic timers of the domain would expire too often together.
    TimerSet = 69,
    TimerCancel = 70,
    /// (*const AtomicU32, expected, deadline). `BadState` if the word differs.
    FutexWait = 71,
    /// (*const AtomicU32, count) -> woken
    FutexWake = 72,

    // ---- devices ----------------------------------------------------------
    /// (authority INTERRUPTS, *mut MsiInfo) -> interrupt (edge, own vector)
    InterruptCreateMsi = 80,
    /// (authority INTERRUPTS, global system interrupt, flags: bit0 level,
    /// bit1 active low) -> interrupt
    InterruptCreateGsi = 81,
    /// (interrupt). Clears SIGNALED and unmasks.
    InterruptAck = 82,
    /// (authority IO_PORTS, base, count) -> io ports
    IoPortsCreate = 83,
    /// (io ports, offset, width 1|2|4) -> value
    IoPortRead = 84,
    /// (io ports, offset, width, value)
    IoPortWrite = 85,

    // ---- system -------------------------------------------------------------
    /// (Clock) -> nanoseconds
    ClockGet = 90,
    /// (authority CLOCK, unix nanoseconds)
    ClockSet = 91,
    /// (deadline)
    Sleep = 92,
    /// (*mut u8, len). Cryptographically secure.
    RandomGet = 93,
    /// (authority LOG, *const u8, len). One line, prefixed with the domain.
    LogWrite = 94,
    /// (authority LOG_READ, *mut u8, len, offset) -> bytes read. The offset
    /// counts bytes since boot; `NotFound` with the oldest available offset as
    /// value if that part was overwritten.
    LogRead = 95,
    /// (authority POWER, PowerAction)
    SystemPower = 96,
}
