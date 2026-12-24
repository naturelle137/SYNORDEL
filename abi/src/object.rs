//! Typed objects, capabilities (handles + rights), signals and the plain
//! structures used by system calls.

/// Reference to a kernel object in the handle table of one domain. Index and
/// generation are packed so that a stale handle never aliases a new object.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct RawHandle(pub u32);

impl RawHandle {
    pub const INVALID: RawHandle = RawHandle(0);
    pub const fn is_valid(self) -> bool {
        self.0 != 0
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectType {
    /// Protection domain: address space + handle table + budget.
    Domain = 1,
    Thread = 2,
    /// Pageable, shareable memory.
    Memory = 3,
    /// One end of a bidirectional message pipe.
    Channel = 4,
    /// Completion queue: the single place where a component waits.
    Port = 5,
    Event = 6,
    Timer = 7,
    Interrupt = 8,
    /// Range of x86 I/O ports.
    IoPorts = 9,
    /// Explicit permission for privileged creation operations.
    Authority = 10,
    /// Revokes everything derived through it.
    Lease = 11,
}

/// Rights of one capability. Duplicating or transferring can only reduce them.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rights(pub u32);

impl Rights {
    pub const NONE: Rights = Rights(0);
    pub const READ: Rights = Rights(1 << 0);
    pub const WRITE: Rights = Rights(1 << 1);
    pub const EXECUTE: Rights = Rights(1 << 2);
    pub const MAP: Rights = Rights(1 << 3);
    pub const DUPLICATE: Rights = Rights(1 << 4);
    pub const TRANSFER: Rights = Rights(1 << 5);
    pub const WAIT: Rights = Rights(1 << 6);
    pub const SIGNAL: Rights = Rights(1 << 7);
    /// Control the object itself: kill, resize, change profile, revoke.
    pub const MANAGE: Rights = Rights(1 << 8);
    pub const INSPECT: Rights = Rights(1 << 9);
    pub const ALL: Rights = Rights((1 << 10) - 1);
    /// Pass as "keep the rights of the source handle".
    pub const SAME: Rights = Rights(1 << 31);

    pub const fn contains(self, other: Rights) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn union(self, other: Rights) -> Rights {
        Rights(self.0 | other.0)
    }
    pub const fn intersection(self, other: Rights) -> Rights {
        Rights(self.0 & other.0)
    }
}

impl core::ops::BitOr for Rights {
    type Output = Rights;
    fn bitor(self, rhs: Rights) -> Rights {
        self.union(rhs)
    }
}

/// Signal bits. Level state; waits and watches fire while a bit is set.
pub mod signals {
    /// Channel: a message is queued. Port: a packet is queued.
    pub const READABLE: u32 = 1 << 0;
    /// Channel: the peer can take another message.
    pub const WRITABLE: u32 = 1 << 1;
    pub const PEER_CLOSED: u32 = 1 << 2;
    /// Domain or thread has ended.
    pub const TERMINATED: u32 = 1 << 3;
    /// Event set, timer expired, interrupt pending.
    pub const SIGNALED: u32 = 1 << 4;
    /// Lease was revoked.
    pub const REVOKED: u32 = 1 << 5;
    /// Eight bits free for the holders of the object (`object_signal`).
    pub const USER_0: u32 = 1 << 24;
    pub const USER_MASK: u32 = 0xff << 24;
}

/// Kinds of privileged creation an [`ObjectType::Authority`] may permit.
/// There is no root account: whoever lacks the bit cannot do it.
pub mod authority {
    /// Create domains.
    pub const DOMAINS: u32 = 1 << 0;
    /// Map device registers (`memory_create_physical`).
    pub const MMIO: u32 = 1 << 1;
    pub const IO_PORTS: u32 = 1 << 2;
    pub const INTERRUPTS: u32 = 1 << 3;
    /// Physically contiguous memory with a known bus address.
    pub const DMA: u32 = 1 << 4;
    /// Raise scheduling profiles above `Class::Normal` with priority 8.
    pub const SCHEDULING: u32 = 1 << 5;
    /// Read system-wide statistics.
    pub const SYSTEM_INFO: u32 = 1 << 6;
    pub const POWER: u32 = 1 << 7;
    /// Write to the kernel log.
    pub const LOG: u32 = 1 << 8;
    /// Read the kernel log.
    pub const LOG_READ: u32 = 1 << 9;
    /// Set the wall clock.
    pub const CLOCK: u32 = 1 << 10;
    pub const ALL: u32 = (1 << 11) - 1;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HandleInfo {
    pub object_type: u32,
    pub rights: u32,
    /// Unique, never reused identity of the object.
    pub koid: u64,
    /// Channel: koid of the other end. Thread: koid of its domain. Else 0.
    pub related_koid: u64,
}

pub mod memory_flags {
    /// `memory_create`: allocate all pages now instead of on first touch.
    pub const COMMIT: u32 = 1 << 0;
    /// `memory_map`: place exactly at the given address or fail.
    pub const FIXED: u32 = 1 << 8;
    pub const READ: u32 = 1 << 9;
    pub const WRITE: u32 = 1 << 10;
    /// Mutually exclusive with `WRITE` (W^X is enforced by the kernel).
    pub const EXECUTE: u32 = 1 << 11;
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMode {
    WriteBack = 0,
    WriteCombining = 1,
    Uncached = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DomainOptions {
    /// Upper bound of committed memory in bytes, 0 = unlimited.
    pub memory_limit: u64,
    /// Handle table bound, 0 = kernel default.
    pub handle_limit: u32,
    /// [`domain_flags`].
    pub flags: u32,
}

pub mod domain_flags {
    /// Ceiling of the domain: without the authority `SCHEDULING` its threads
    /// cannot leave `Class::Background`, and new ones start there. A domain
    /// created by such a domain is held to it too.
    pub const BACKGROUND: u32 = 1 << 0;
}

/// Scheduling class; lower number is served first. A thread of `Normal` or
/// `Interactive` that is kept waiting by higher ranks still gets a small share
/// of its processor.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Budgeted periodic work (compositor frame, audio). Runs ahead of all
    /// others until its budget for the period is used up.
    Deadline = 0,
    /// Drivers and services directly on the input-to-photon path.
    Interactive = 1,
    Normal = 2,
    /// Runs only on otherwise idle processors.
    Background = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub class: u32,
    /// 0..=15 within the class, higher runs first. Default 8.
    pub priority: u32,
    /// `Class::Deadline` only.
    pub period_ns: u64,
    pub budget_ns: u64,
    /// Bit mask of permitted processors, 0 = any.
    pub affinity: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadInfo {
    pub bytes: u32,
    pub handles: u32,
}

/// Arguments of `channel_call`: write the request, then wait for the message
/// whose first four bytes (the transaction id) equal those of the request.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CallArgs {
    pub request: *const u8,
    pub request_len: u32,
    pub request_handle_count: u32,
    pub request_handles: *const RawHandle,
    pub reply: *mut u8,
    pub reply_capacity: u32,
    pub reply_handle_capacity: u32,
    pub reply_handles: *mut RawHandle,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketKind {
    /// Queued by `port_queue`.
    User = 0,
    /// A watched signal fired; the watch is consumed.
    Signal = 1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Packet {
    pub key: u64,
    pub kind: u32,
    /// Signals observed when the watch fired.
    pub signals: u32,
    pub data: [u64; 2],
}

/// Result of `interrupt_create_msi`: program these into the device.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MsiInfo {
    pub address: u64,
    pub data: u32,
    pub _reserved: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    /// Nanoseconds since boot.
    Monotonic = 0,
    /// Nanoseconds since 1970-01-01 UTC.
    Realtime = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Shutdown = 0,
    Reboot = 1,
}

/// Topics of `object_info`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    /// Domain handle → [`DomainStats`].
    Domain = 0,
    /// Memory handle → `u64` size in bytes.
    MemorySize = 1,
    /// Authority(SYSTEM_INFO) → [`SystemStats`].
    System = 2,
    /// Authority(SYSTEM_INFO) → array of [`DomainStats`].
    AllDomains = 3,
    /// Authority(SYSTEM_INFO) → array of [`CpuStats`].
    Processors = 4,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DomainStats {
    pub koid: u64,
    pub name: [u8; 32],
    /// 0 created, 1 running, 2 exited, 3 killed, 4 faulted.
    pub state: u32,
    pub exit_code: i32,
    pub threads: u32,
    pub handles: u32,
    pub memory_bytes: u64,
    pub memory_limit: u64,
    pub cpu_ns: u64,
    pub ipc_messages: u64,
}

pub mod domain_state {
    pub const CREATED: u32 = 0;
    pub const RUNNING: u32 = 1;
    pub const EXITED: u32 = 2;
    pub const KILLED: u32 = 3;
    pub const FAULTED: u32 = 4;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemStats {
    pub uptime_ns: u64,
    pub memory_total: u64,
    pub memory_free: u64,
    pub kernel_heap: u64,
    pub processors: u32,
    pub domains: u32,
    pub threads: u32,
    pub objects: u32,
    pub context_switches: u64,
    pub ipc_messages: u64,
    pub interrupts: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuStats {
    pub id: u32,
    pub apic_id: u32,
    pub busy_ns: u64,
    pub idle_ns: u64,
}
