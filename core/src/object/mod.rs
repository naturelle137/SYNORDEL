//! Kernel objects and the capabilities that refer to them.

pub mod authority;
pub mod channel;
pub mod domain;
pub mod event;
pub mod futex;
pub mod handle;
pub mod interrupt;
pub mod io_ports;
pub mod lease;
pub mod port;
pub mod signal;
pub mod table;
pub mod timer;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use synordel_abi::ObjectType;

pub use handle::Handle;
use signal::Signals;

use crate::mm::memory::Memory;
use crate::sched::Thread;

/// Next identity. Never reused: at a billion objects per second 64 bit last
/// for centuries.
static NEXT_KOID: AtomicU64 = AtomicU64::new(1);
/// Live objects, for statistics and leak tests.
static OBJECTS: AtomicU32 = AtomicU32::new(0);

pub fn new_koid() -> u64 {
    NEXT_KOID.fetch_add(1, Ordering::Relaxed)
}

pub fn count() -> u32 {
    OBJECTS.load(Ordering::Relaxed)
}

/// Part of every object.
pub struct Header {
    pub koid: u64,
    /// Capabilities that refer to the object, in tables and in transit. At
    /// zero nobody can use it any more, although operations in progress may
    /// still hold references.
    pub(super) handles: AtomicU32,
    pub signals: Signals,
}

impl Header {
    pub fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        Header {
            koid: new_koid(),
            handles: AtomicU32::new(0),
            signals: Signals::new(),
        }
    }

    pub fn has_handles(&self) -> bool {
        self.handles.load(Ordering::Acquire) != 0
    }
}

impl Drop for Header {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Counted reference to an object of any type.
#[derive(Clone)]
pub enum Object {
    Domain(Arc<domain::Domain>),
    Thread(Arc<Thread>),
    Memory(Arc<Memory>),
    Channel(channel::End),
    Port(Arc<port::Port>),
    Event(Arc<event::Event>),
    Timer(Arc<timer::Timer>),
    Interrupt(Arc<interrupt::Interrupt>),
    IoPorts(Arc<io_ports::IoPorts>),
    Authority(Arc<authority::Authority>),
    Lease(Arc<lease::Lease>),
}

impl Object {
    pub fn header(&self) -> &Header {
        match self {
            Object::Domain(o) => &o.header,
            Object::Thread(o) => &o.header,
            Object::Memory(o) => &o.header,
            Object::Channel(o) => o.header(),
            Object::Port(o) => &o.header,
            Object::Event(o) => &o.header,
            Object::Timer(o) => &o.header,
            Object::Interrupt(o) => &o.header,
            Object::IoPorts(o) => &o.header,
            Object::Authority(o) => &o.header,
            Object::Lease(o) => &o.header,
        }
    }

    pub fn object_type(&self) -> ObjectType {
        match self {
            Object::Domain(_) => ObjectType::Domain,
            Object::Thread(_) => ObjectType::Thread,
            Object::Memory(_) => ObjectType::Memory,
            Object::Channel(_) => ObjectType::Channel,
            Object::Port(_) => ObjectType::Port,
            Object::Event(_) => ObjectType::Event,
            Object::Timer(_) => ObjectType::Timer,
            Object::Interrupt(_) => ObjectType::Interrupt,
            Object::IoPorts(_) => ObjectType::IoPorts,
            Object::Authority(_) => ObjectType::Authority,
            Object::Lease(_) => ObjectType::Lease,
        }
    }

    /// `HandleInfo::related_koid`.
    pub fn related_koid(&self) -> u64 {
        match self {
            Object::Channel(end) => end.peer().header().koid,
            Object::Thread(thread) => thread.domain.header.koid,
            _ => 0,
        }
    }
}

/// Typed access to an [`Object`].
pub trait Typed: Sized {
    fn from_object(object: Object) -> Option<Self>;
}

macro_rules! typed {
    ($($variant:ident($ty:ty)),* $(,)?) => {
        $(
            impl Typed for $ty {
                fn from_object(object: Object) -> Option<Self> {
                    match object {
                        Object::$variant(o) => Some(o),
                        _ => None,
                    }
                }
            }
            impl From<$ty> for Object {
                fn from(object: $ty) -> Object {
                    Object::$variant(object)
                }
            }
        )*
    };
}
typed!(
    Domain(Arc<domain::Domain>),
    Thread(Arc<Thread>),
    Memory(Arc<Memory>),
    Channel(channel::End),
    Port(Arc<port::Port>),
    Event(Arc<event::Event>),
    Timer(Arc<timer::Timer>),
    Interrupt(Arc<interrupt::Interrupt>),
    IoPorts(Arc<io_ports::IoPorts>),
    Authority(Arc<authority::Authority>),
    Lease(Arc<lease::Lease>),
);

impl Typed for Object {
    fn from_object(object: Object) -> Option<Self> {
        Some(object)
    }
}
