//! In-process stand-in for Synordel Core with the semantics of `abi`:
//! handles with rights, leases, channels, ports, events, timers, interrupts
//! and shared memory. All handles of a test process live in one table.
//!
//! One global lock and one condition variable keep it obviously correct;
//! speed does not matter here.

use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use synordel_abi::{
    CHANNEL_QUEUE_LIMIT, Deadline, Error, FOREVER, MESSAGE_MAX_BYTES, MESSAGE_MAX_HANDLES,
    ObjectType, PAGE_SIZE, Packet, PacketKind, RawHandle, Result, Rights, signals,
};

struct Region {
    base: *mut u8,
    layout: Layout,
}

// SAFETY: the region is plain memory; access to it is coordinated by the
// tests exactly as between domains sharing a memory object.
unsafe impl Send for Region {}
// SAFETY: as above.
unsafe impl Sync for Region {}

impl Region {
    fn new(size: usize) -> Result<Region> {
        let layout = Layout::from_size_align(size, PAGE_SIZE).map_err(|_| Error::Invalid)?;
        // SAFETY: callers pass a size above zero.
        let base = unsafe { alloc_zeroed(layout) };
        if base.is_null() {
            return Err(Error::NoMemory);
        }
        Ok(Region { base, layout })
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` with the same layout.
        unsafe { dealloc(self.base, self.layout) }
    }
}

struct Letter {
    bytes: Vec<u8>,
    capabilities: Vec<Capability>,
}

enum Data {
    Channel {
        peer: Weak<Object>,
        queue: VecDeque<Letter>,
    },
    Port(VecDeque<Packet>),
    Event,
    Timer {
        deadline: Deadline,
        period: u64,
    },
    Interrupt,
    Memory {
        region: Arc<Region>,
        offset: usize,
        len: usize,
    },
    Authority(u32),
    Lease(Arc<Mutex<bool>>),
    Domain,
    Thread,
}

struct Watch {
    port: Weak<Object>,
    key: u64,
    signals: u32,
}

struct State {
    data: Data,
    signals: u32,
    watches: Vec<Watch>,
}

struct Object {
    koid: u64,
    state: Mutex<State>,
}

impl Object {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn object_type(&self) -> ObjectType {
        match self.state().data {
            Data::Channel { .. } => ObjectType::Channel,
            Data::Port(_) => ObjectType::Port,
            Data::Event => ObjectType::Event,
            Data::Timer { .. } => ObjectType::Timer,
            Data::Interrupt => ObjectType::Interrupt,
            Data::Memory { .. } => ObjectType::Memory,
            Data::Authority(_) => ObjectType::Authority,
            Data::Lease(_) => ObjectType::Lease,
            Data::Domain => ObjectType::Domain,
            Data::Thread => ObjectType::Thread,
        }
    }
}

#[derive(Clone)]
struct Capability {
    object: Arc<Object>,
    rights: Rights,
    /// Set by the revocation of any lease this was derived through.
    revoked: Vec<Arc<Mutex<bool>>>,
}

#[derive(Default)]
struct Kernel {
    table: BTreeMap<u32, Capability>,
    last_handle: u32,
    last_koid: u64,
    timers: Vec<Weak<Object>>,
    /// Mapped address → what keeps it alive, once per mapping.
    mappings: BTreeMap<u64, Vec<Arc<Region>>>,
    futex_epoch: u64,
}

static KERNEL: OnceLock<Mutex<Kernel>> = OnceLock::new();
static CHANGED: Condvar = Condvar::new();

fn kernel() -> MutexGuard<'static, Kernel> {
    KERNEL.get_or_init(Mutex::default).lock().unwrap()
}

/// Core refuses signals that do not exist, so the emulation does, too.
fn check_signals(mask: u32) -> Result<()> {
    let known = signals::USER_MASK | ((signals::REVOKED << 1) - 1);
    if mask == 0 || mask & !known != 0 {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    // Not zero, so that a deadline of 0 is always in the past.
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

impl Kernel {
    fn insert(&mut self, capability: Capability) -> RawHandle {
        self.last_handle += 1;
        self.table.insert(self.last_handle, capability);
        RawHandle(self.last_handle)
    }

    fn create(&mut self, data: Data, signals: u32) -> RawHandle {
        self.last_koid += 1;
        let object = Arc::new(Object {
            koid: self.last_koid,
            state: Mutex::new(State {
                data,
                signals,
                watches: Vec::new(),
            }),
        });
        self.insert(Capability {
            object,
            rights: Rights::ALL,
            revoked: Vec::new(),
        })
    }

    fn capability(&self, handle: RawHandle, rights: Rights) -> Result<Capability> {
        let capability = self.table.get(&handle.0).ok_or(Error::BadHandle)?;
        if capability.revoked.iter().any(|flag| *flag.lock().unwrap()) {
            return Err(Error::Revoked);
        }
        if !capability.rights.contains(rights) {
            return Err(Error::Denied);
        }
        Ok(capability.clone())
    }

    fn object(
        &self,
        handle: RawHandle,
        expected: ObjectType,
        rights: Rights,
    ) -> Result<Arc<Object>> {
        let object = self.capability(handle, Rights::NONE)?.object;
        if object.object_type() != expected {
            return Err(Error::WrongType);
        }
        self.capability(handle, rights)?;
        Ok(object)
    }

    fn authority(&self, handle: RawHandle, bit: u32) -> Result<()> {
        let object = self.object(handle, ObjectType::Authority, Rights::NONE)?;
        match object.state().data {
            Data::Authority(mask) if mask & bit == bit => Ok(()),
            _ => Err(Error::Denied),
        }
    }

    fn change_signals(object: &Object, clear: u32, set: u32) {
        let mut state = object.state();
        state.signals = state.signals & !clear | set;
        let observed = state.signals;
        let (fired, waiting) = core::mem::take(&mut state.watches)
            .into_iter()
            .partition(|watch| watch.signals & observed != 0);
        state.watches = waiting;
        drop(state);
        let fired: Vec<Watch> = fired;
        for watch in fired {
            if let Some(port) = watch.port.upgrade() {
                Self::queue_packet(
                    &port,
                    Packet {
                        key: watch.key,
                        kind: PacketKind::Signal as u32,
                        signals: observed,
                        data: [0; 2],
                    },
                );
            }
        }
        CHANGED.notify_all();
    }

    fn queue_packet(port: &Object, packet: Packet) {
        if let Data::Port(queue) = &mut port.state().data {
            queue.push_back(packet);
        }
        Self::change_signals(port, 0, signals::READABLE);
    }

    /// Drops one reference; the last one closes the object.
    fn release(capability: Capability) {
        let Some(object) = Arc::into_inner(capability.object) else {
            return;
        };
        if let Data::Channel { peer, queue } = object.state.into_inner().unwrap().data {
            if let Some(peer) = peer.upgrade() {
                Self::change_signals(&peer, signals::WRITABLE, signals::PEER_CLOSED);
            }
            for letter in queue {
                letter.capabilities.into_iter().for_each(Self::release);
            }
        }
    }

    /// Fires expired timers and returns the next expiry.
    fn run_timers(&mut self) -> Deadline {
        let now = now();
        let mut next = FOREVER;
        self.timers.retain(|timer| {
            let Some(object) = timer.upgrade() else {
                return false;
            };
            let mut state = object.state();
            let Data::Timer { deadline, period } = &mut state.data else {
                return false;
            };
            let expired = *deadline <= now;
            if expired {
                // Without a period there is no next time.
                *deadline = (now - *deadline)
                    .checked_div(*period)
                    .map_or(FOREVER, |missed| *deadline + (missed + 1) * *period);
            }
            next = next.min(*deadline);
            let armed = *deadline != FOREVER;
            drop(state);
            if expired {
                Self::change_signals(&object, 0, signals::SIGNALED);
            }
            armed
        });
        next
    }

    fn write(&mut self, channel: RawHandle, bytes: &[u8], handles: &[RawHandle]) -> Result<()> {
        if bytes.len() > MESSAGE_MAX_BYTES || handles.len() > MESSAGE_MAX_HANDLES {
            return Err(Error::Invalid);
        }
        let object = self.object(channel, ObjectType::Channel, Rights::WRITE)?;
        let mut seen = Vec::new();
        for handle in handles {
            self.capability(*handle, Rights::TRANSFER)?;
            if *handle == channel || seen.contains(handle) {
                return Err(Error::Invalid);
            }
            seen.push(*handle);
        }
        let peer = match &object.state().data {
            Data::Channel { peer, .. } => peer.upgrade().ok_or(Error::PeerClosed)?,
            _ => return Err(Error::WrongType),
        };
        let full = {
            let mut state = peer.state();
            let Data::Channel { queue, .. } = &mut state.data else {
                return Err(Error::WrongType);
            };
            if queue.len() >= CHANNEL_QUEUE_LIMIT {
                return Err(Error::Full);
            }
            queue.push_back(Letter {
                bytes: bytes.to_vec(),
                capabilities: handles
                    .iter()
                    .filter_map(|handle| self.table.remove(&handle.0))
                    .collect(),
            });
            queue.len() == CHANNEL_QUEUE_LIMIT
        };
        if full {
            Self::change_signals(&object, signals::WRITABLE, 0);
        }
        Self::change_signals(&peer, 0, signals::READABLE);
        Ok(())
    }

    /// Takes the first message `accept` agrees to, if it fits.
    fn take_letter(
        &mut self,
        channel: RawHandle,
        accept: impl Fn(&[u8]) -> bool,
        capacity: (usize, usize),
        info: &mut synordel_abi::ReadInfo,
    ) -> Result<Letter> {
        let object = self.object(channel, ObjectType::Channel, Rights::READ)?;
        let mut state = object.state();
        let closed = state.signals & signals::PEER_CLOSED != 0;
        let Data::Channel { peer, queue } = &mut state.data else {
            return Err(Error::WrongType);
        };
        let Some(index) = queue.iter().position(|letter| accept(&letter.bytes)) else {
            return Err(if closed {
                Error::PeerClosed
            } else {
                Error::Empty
            });
        };
        let letter = &queue[index];
        info.bytes = letter.bytes.len() as u32;
        info.handles = letter.capabilities.len() as u32;
        if letter.bytes.len() > capacity.0 || letter.capabilities.len() > capacity.1 {
            return Err(Error::TooSmall);
        }
        let letter = queue.remove(index).ok_or(Error::Empty)?;
        let (empty, peer) = (queue.is_empty(), peer.upgrade());
        drop(state);
        if empty {
            Self::change_signals(&object, signals::READABLE, 0);
        }
        if let Some(peer) = peer {
            Self::change_signals(&peer, 0, signals::WRITABLE);
        }
        Ok(letter)
    }
}

/// Repeats `attempt` until it stops returning `retry` or time is up.
fn blocking<T>(
    deadline: Deadline,
    retry: Error,
    mut attempt: impl FnMut(&mut Kernel) -> Result<T>,
) -> Result<T> {
    let mut kernel = kernel();
    loop {
        let next_timer = kernel.run_timers();
        match attempt(&mut kernel) {
            Err(error) if error == retry => {}
            result => return result,
        }
        let now = now();
        if deadline <= now {
            return Err(Error::TimedOut);
        }
        let until = deadline.min(next_timer);
        kernel = if until == FOREVER {
            CHANGED.wait(kernel).unwrap()
        } else {
            let duration = Duration::from_nanos(until.saturating_sub(now));
            CHANGED.wait_timeout(kernel, duration).unwrap().0
        };
    }
}

/// Creates an authority out of nothing, which only tests can do.
pub fn create_authority(mask: u32) -> RawHandle {
    kernel().create(Data::Authority(mask), 0)
}

/// Plays the device: raises the interrupt behind `handle`.
pub fn raise_interrupt(handle: RawHandle) -> Result<()> {
    let object = kernel().object(handle, ObjectType::Interrupt, Rights::NONE)?;
    Kernel::change_signals(&object, 0, signals::SIGNALED);
    Ok(())
}

/// Handles currently open in this process; lets tests prove that nothing
/// leaks.
pub fn open_handles() -> usize {
    kernel().table.len()
}

/// The functions exported as [`crate::raw`].
pub mod calls {
    use core::mem::MaybeUninit;
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::io::Read;

    use synordel_abi::{
        CacheMode, Clock, DomainOptions, HandleInfo, MsiInfo, PowerAction, Profile, ReadInfo,
        Topic, authority,
    };

    use super::*;

    pub fn handle_close(object: RawHandle) -> Result<()> {
        let mut kernel = kernel();
        let capability = kernel.table.remove(&object.0).ok_or(Error::BadHandle)?;
        Kernel::release(capability);
        Ok(())
    }

    fn derive(kernel: &Kernel, object: RawHandle, rights: Rights) -> Result<Capability> {
        let mut capability = kernel.capability(object, Rights::DUPLICATE)?;
        if rights != Rights::SAME {
            if !capability.rights.contains(rights) {
                return Err(Error::Denied);
            }
            capability.rights = rights;
        }
        Ok(capability)
    }

    pub fn handle_duplicate(object: RawHandle, rights: Rights) -> Result<RawHandle> {
        let mut kernel = kernel();
        let capability = derive(&kernel, object, rights)?;
        Ok(kernel.insert(capability))
    }

    pub fn handle_inspect(object: RawHandle) -> Result<HandleInfo> {
        // Held to the end: a stray reference would hide the last close.
        let kernel = kernel();
        let capability = kernel.capability(object, Rights::NONE)?;
        let related_koid = match &capability.object.state().data {
            Data::Channel { peer, .. } => peer.upgrade().map_or(0, |peer| peer.koid),
            _ => 0,
        };
        Ok(HandleInfo {
            object_type: capability.object.object_type() as u32,
            rights: capability.rights.0,
            koid: capability.object.koid,
            related_koid,
        })
    }

    pub fn handle_lease(object: RawHandle, rights: Rights) -> Result<[RawHandle; 2]> {
        let mut kernel = kernel();
        let mut capability = derive(&kernel, object, rights)?;
        let flag = Arc::new(Mutex::new(false));
        capability.revoked.push(flag.clone());
        let derived = kernel.insert(capability);
        Ok([derived, kernel.create(Data::Lease(flag), 0)])
    }

    pub fn lease_revoke(lease: RawHandle) -> Result<()> {
        let kernel = kernel();
        let object = kernel.object(lease, ObjectType::Lease, Rights::MANAGE)?;
        if let Data::Lease(flag) = &object.state().data {
            *flag.lock().unwrap() = true;
        }
        Kernel::change_signals(&object, 0, signals::REVOKED);
        Ok(())
    }

    pub fn authority_restrict(authority: RawHandle, mask: u32) -> Result<RawHandle> {
        let mut kernel = kernel();
        let object = kernel.object(authority, ObjectType::Authority, Rights::DUPLICATE)?;
        let bits = match object.state().data {
            Data::Authority(bits) => bits,
            _ => 0,
        };
        Ok(kernel.create(Data::Authority(bits & mask), 0))
    }

    pub fn object_wait(object: RawHandle, signals: u32, deadline: Deadline) -> Result<u32> {
        check_signals(signals)?;
        blocking(deadline, Error::Empty, |kernel| {
            let observed = kernel
                .capability(object, Rights::WAIT)?
                .object
                .state()
                .signals;
            if observed & signals != 0 {
                Ok(observed)
            } else {
                Err(Error::Empty)
            }
        })
    }

    pub fn object_watch(port: RawHandle, object: RawHandle, key: u64, signals: u32) -> Result<()> {
        check_signals(signals)?;
        let kernel = kernel();
        let port = kernel.object(port, ObjectType::Port, Rights::WRITE)?;
        let object = kernel.capability(object, Rights::WAIT)?.object;
        object.state().watches.push(Watch {
            port: Arc::downgrade(&port),
            key,
            signals,
        });
        // Fires at once if a signal is already set.
        Kernel::change_signals(&object, 0, 0);
        Ok(())
    }

    pub fn object_unwatch(port: RawHandle, object: RawHandle, key: u64) -> Result<()> {
        let kernel = kernel();
        let port = kernel.object(port, ObjectType::Port, Rights::WRITE)?;
        let object = kernel.capability(object, Rights::WAIT)?.object;
        object
            .state()
            .watches
            .retain(|watch| watch.key != key || !watch.port.ptr_eq(&Arc::downgrade(&port)));
        let mut state = port.state();
        if let Data::Port(queue) = &mut state.data {
            queue.retain(|packet| packet.kind != PacketKind::Signal as u32 || packet.key != key);
            if queue.is_empty() {
                state.signals &= !signals::READABLE;
            }
        }
        Ok(())
    }

    pub fn object_signal(object: RawHandle, clear: u32, set: u32) -> Result<()> {
        let kernel = kernel();
        let object = kernel.capability(object, Rights::SIGNAL)?.object;
        let (mut clearable, mut settable) = (signals::USER_MASK, signals::USER_MASK);
        if object.object_type() == ObjectType::Event {
            settable |= signals::SIGNALED;
        }
        if matches!(object.object_type(), ObjectType::Event | ObjectType::Timer) {
            clearable |= signals::SIGNALED;
        }
        if clear & !clearable != 0 || set & !settable != 0 {
            return Err(Error::Invalid);
        }
        Kernel::change_signals(&object, clear, set);
        Ok(())
    }

    pub fn object_info(object: RawHandle, topic: Topic, buffer: &mut [u8]) -> Result<usize> {
        let object = kernel().capability(object, Rights::NONE)?.object;
        match (&object.state().data, topic) {
            (Data::Memory { len, .. }, Topic::MemorySize) => {
                let size = (*len as u64).to_le_bytes();
                let count = buffer.len().min(size.len());
                buffer[..count].copy_from_slice(&size[..count]);
                Ok(size.len())
            }
            (_, Topic::MemorySize) => Err(Error::WrongType),
            _ => Err(Error::Unsupported),
        }
    }

    pub fn domain_create(_: RawHandle, _: &str, _: &DomainOptions) -> Result<RawHandle> {
        Err(Error::Unsupported)
    }

    pub fn domain_start(
        _: RawHandle,
        _: RawHandle,
        _: u64,
        _: u64,
        _: RawHandle,
        _: u64,
    ) -> Result<()> {
        Err(Error::Unsupported)
    }

    pub fn domain_kill(_: RawHandle, _: i32) -> Result<()> {
        Err(Error::Unsupported)
    }

    pub fn domain_exit(code: i32) -> ! {
        std::process::exit(code)
    }

    pub fn thread_create(_: RawHandle, _: &str) -> Result<RawHandle> {
        Err(Error::Unsupported)
    }

    pub fn thread_set_profile(_: RawHandle, _: RawHandle, _: &Profile) -> Result<()> {
        Ok(())
    }

    pub fn thread_yield() {
        std::thread::yield_now();
    }

    pub fn thread_self() -> Result<RawHandle> {
        Ok(kernel().create(Data::Thread, 0))
    }

    pub fn domain_self() -> Result<RawHandle> {
        Ok(kernel().create(Data::Domain, 0))
    }

    /// Marks an emulated thread object as ended.
    pub(crate) fn thread_ended(thread: RawHandle) {
        if let Ok(capability) = kernel().capability(thread, Rights::NONE) {
            Kernel::change_signals(&capability.object, 0, signals::TERMINATED);
        }
    }

    fn create_region(size: u64) -> Result<Data> {
        let len = usize::try_from(size).map_err(|_| Error::Invalid)?;
        if len == 0 || len > isize::MAX as usize - PAGE_SIZE {
            return Err(Error::Invalid);
        }
        let len = len.next_multiple_of(PAGE_SIZE);
        Ok(Data::Memory {
            region: Arc::new(Region::new(len)?),
            offset: 0,
            len,
        })
    }

    pub fn memory_create(size: u64, _flags: u32) -> Result<RawHandle> {
        let data = create_region(size)?;
        Ok(kernel().create(data, 0))
    }

    pub fn memory_create_physical(_: RawHandle, _: u64, _: u64, _: CacheMode) -> Result<RawHandle> {
        Err(Error::Unsupported)
    }

    /// The "bus address" is the host address, so a simulated device can use
    /// it.
    pub fn memory_create_dma(authority: RawHandle, size: u64) -> Result<(RawHandle, u64)> {
        let mut kernel = kernel();
        kernel.authority(authority, authority::DMA)?;
        let data = create_region(size)?;
        let address = match &data {
            Data::Memory { region, .. } => region.base as u64,
            _ => 0,
        };
        Ok((kernel.create(data, 0), address))
    }

    /// The part `offset..offset + len` of a memory object.
    fn memory_range(
        memory: RawHandle,
        rights: Rights,
        offset: u64,
        len: usize,
    ) -> Result<(Arc<Region>, usize)> {
        let object = kernel().object(memory, ObjectType::Memory, rights)?;
        let state = object.state();
        let Data::Memory {
            region,
            offset: start,
            len: size,
        } = &state.data
        else {
            return Err(Error::WrongType);
        };
        let offset = usize::try_from(offset).map_err(|_| Error::Invalid)?;
        if offset.checked_add(len).is_none_or(|end| end > *size) {
            return Err(Error::Invalid);
        }
        Ok((region.clone(), start + offset))
    }

    pub fn memory_read(memory: RawHandle, offset: u64, buffer: &mut [u8]) -> Result<()> {
        let (region, start) = memory_range(memory, Rights::READ, offset, buffer.len())?;
        // SAFETY: `memory_range` checked the bounds; the region is alive.
        unsafe {
            core::ptr::copy(region.base.add(start), buffer.as_mut_ptr(), buffer.len());
        }
        Ok(())
    }

    pub fn memory_write(memory: RawHandle, offset: u64, data: &[u8]) -> Result<()> {
        let (region, start) = memory_range(memory, Rights::WRITE, offset, data.len())?;
        // SAFETY: `memory_range` checked the bounds; the region is alive.
        unsafe { core::ptr::copy(data.as_ptr(), region.base.add(start), data.len()) };
        Ok(())
    }

    pub fn memory_map(
        _domain: RawHandle,
        memory: RawHandle,
        offset: u64,
        len: u64,
        _address: u64,
        flags: u32,
    ) -> Result<u64> {
        use synordel_abi::memory_flags;
        let page = PAGE_SIZE as u64;
        if len == 0 || !offset.is_multiple_of(page) || !len.is_multiple_of(page) {
            return Err(Error::Invalid);
        }
        let mut rights = Rights::MAP;
        if flags & memory_flags::READ != 0 {
            rights = rights | Rights::READ;
        }
        if flags & memory_flags::WRITE != 0 {
            rights = rights | Rights::WRITE;
        }
        let (region, start) = memory_range(memory, rights, offset, len as usize)?;
        let address = region.base as u64 + start as u64;
        kernel().mappings.entry(address).or_default().push(region);
        Ok(address)
    }

    /// # Safety
    /// As on Synordel: nothing may use the range any more.
    pub unsafe fn memory_unmap(_domain: RawHandle, address: u64, _len: u64) -> Result<()> {
        let mut kernel = kernel();
        let regions = kernel.mappings.get_mut(&address).ok_or(Error::NotFound)?;
        regions.pop();
        if regions.is_empty() {
            kernel.mappings.remove(&address);
        }
        Ok(())
    }

    /// Access rights of single pages are not emulated.
    ///
    /// # Safety
    /// None here; unsafe like its counterpart on Synordel.
    pub unsafe fn memory_protect(_: RawHandle, _: u64, _: u64, _flags: u32) -> Result<()> {
        Ok(())
    }

    pub fn memory_slice(memory: RawHandle, offset: u64, len: u64) -> Result<RawHandle> {
        if len == 0 || !offset.is_multiple_of(PAGE_SIZE as u64) {
            return Err(Error::Invalid);
        }
        let len = (len as usize).next_multiple_of(PAGE_SIZE);
        let (region, offset) = memory_range(memory, Rights::DUPLICATE, offset, len)?;
        let data = Data::Memory {
            region,
            offset,
            len,
        };
        Ok(kernel().create(data, 0))
    }

    pub fn channel_create() -> Result<[RawHandle; 2]> {
        let mut kernel = kernel();
        let end = |peer| Data::Channel {
            peer,
            queue: VecDeque::new(),
        };
        let first = kernel.create(end(Weak::new()), signals::WRITABLE);
        let first_object = kernel.table[&first.0].object.clone();
        let second = kernel.create(end(Arc::downgrade(&first_object)), signals::WRITABLE);
        let second_object = Arc::downgrade(&kernel.table[&second.0].object);
        if let Data::Channel { peer, .. } = &mut first_object.state().data {
            *peer = second_object;
        }
        Ok([first, second])
    }

    pub fn channel_write(channel: RawHandle, bytes: &[u8], handles: &[RawHandle]) -> Result<()> {
        kernel().write(channel, bytes, handles)
    }

    fn deliver(
        kernel: &mut Kernel,
        letter: Letter,
        bytes: &mut [MaybeUninit<u8>],
        handles: &mut [RawHandle],
    ) {
        bytes[..letter.bytes.len()].write_copy_of_slice(&letter.bytes);
        for (slot, capability) in handles.iter_mut().zip(letter.capabilities) {
            *slot = kernel.insert(capability);
        }
    }

    pub fn channel_read(
        channel: RawHandle,
        bytes: &mut [MaybeUninit<u8>],
        handles: &mut [RawHandle],
        info: &mut ReadInfo,
    ) -> Result<()> {
        let mut kernel = kernel();
        let capacity = (bytes.len(), handles.len());
        let letter = kernel.take_letter(channel, |_| true, capacity, info)?;
        deliver(&mut kernel, letter, bytes, handles);
        Ok(())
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
        let transaction = request.get(..4).ok_or(Error::Invalid)?;
        kernel().write(channel, request, request_handles)?;
        blocking(deadline, Error::Empty, |kernel| {
            let capacity = (reply.len(), reply_handles.len());
            let matches = |bytes: &[u8]| bytes.get(..4) == Some(transaction);
            let letter = kernel.take_letter(channel, matches, capacity, info)?;
            deliver(kernel, letter, reply, reply_handles);
            Ok(())
        })
    }

    pub fn port_create() -> Result<RawHandle> {
        Ok(kernel().create(Data::Port(VecDeque::new()), 0))
    }

    pub fn port_queue(port: RawHandle, packet: &Packet) -> Result<()> {
        let kernel = kernel();
        let port = kernel.object(port, ObjectType::Port, Rights::WRITE)?;
        let packet = Packet {
            kind: PacketKind::User as u32,
            ..*packet
        };
        Kernel::queue_packet(&port, packet);
        Ok(())
    }

    pub fn port_wait(port: RawHandle, packets: &mut [Packet], deadline: Deadline) -> Result<usize> {
        blocking(deadline, Error::Empty, |kernel| {
            let port = kernel.object(port, ObjectType::Port, Rights::READ)?;
            let mut state = port.state();
            let Data::Port(queue) = &mut state.data else {
                return Err(Error::WrongType);
            };
            if queue.is_empty() {
                return Err(Error::Empty);
            }
            let count = queue.len().min(packets.len());
            for (slot, packet) in packets.iter_mut().zip(queue.drain(..count)) {
                *slot = packet;
            }
            if queue.is_empty() {
                state.signals &= !signals::READABLE;
            }
            Ok(count)
        })
    }

    pub fn event_create() -> Result<RawHandle> {
        Ok(kernel().create(Data::Event, 0))
    }

    pub fn timer_create() -> Result<RawHandle> {
        let data = Data::Timer {
            deadline: FOREVER,
            period: 0,
        };
        Ok(kernel().create(data, 0))
    }

    pub fn timer_set(timer: RawHandle, deadline: Deadline, period: u64) -> Result<()> {
        let mut kernel = kernel();
        let object = kernel.object(timer, ObjectType::Timer, Rights::WRITE)?;
        object.state().data = Data::Timer { deadline, period };
        let weak = Arc::downgrade(&object);
        kernel.timers.retain(|timer| !timer.ptr_eq(&weak));
        kernel.timers.push(weak);
        // Also makes sleeping threads compute their wake-up time again.
        Kernel::change_signals(&object, signals::SIGNALED, 0);
        Ok(())
    }

    pub fn timer_cancel(timer: RawHandle) -> Result<()> {
        timer_set(timer, FOREVER, 0)
    }

    pub fn futex_wait(futex: &AtomicU32, expected: u32, deadline: Deadline) -> Result<()> {
        let mut epoch = None;
        blocking(deadline, Error::Empty, |kernel| {
            let first = *epoch.get_or_insert(kernel.futex_epoch);
            if futex.load(Ordering::SeqCst) != expected || kernel.futex_epoch != first {
                Ok(())
            } else {
                Err(Error::Empty)
            }
        })
    }

    /// Wakes everybody; a futex waiter must tolerate that.
    pub fn futex_wake(_futex: &AtomicU32, _count: u32) {
        kernel().futex_epoch += 1;
        CHANGED.notify_all();
    }

    pub fn interrupt_create_msi(authority: RawHandle) -> Result<(RawHandle, MsiInfo)> {
        let mut kernel = kernel();
        kernel.authority(authority, authority::INTERRUPTS)?;
        Ok((kernel.create(Data::Interrupt, 0), MsiInfo::default()))
    }

    pub fn interrupt_create_gsi(authority: RawHandle, _: u32, _: u32) -> Result<RawHandle> {
        interrupt_create_msi(authority).map(|(interrupt, _)| interrupt)
    }

    pub fn interrupt_ack(interrupt: RawHandle) -> Result<()> {
        let kernel = kernel();
        let object = kernel.object(interrupt, ObjectType::Interrupt, Rights::WRITE)?;
        Kernel::change_signals(&object, signals::SIGNALED, 0);
        Ok(())
    }

    pub fn io_ports_create(_: RawHandle, _: u16, _: u16) -> Result<RawHandle> {
        Err(Error::Unsupported)
    }

    pub fn io_port_read(_: RawHandle, _: u16, _: u32) -> Result<u32> {
        Err(Error::Unsupported)
    }

    pub fn io_port_write(_: RawHandle, _: u16, _: u32, _: u32) -> Result<()> {
        Err(Error::Unsupported)
    }

    pub fn clock_get(clock: Clock) -> u64 {
        match clock {
            Clock::Monotonic => now(),
            Clock::Realtime => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos() as u64),
        }
    }

    pub fn clock_set(_: RawHandle, _: u64) -> Result<()> {
        Err(Error::Unsupported)
    }

    pub fn sleep(deadline: Deadline) {
        std::thread::sleep(Duration::from_nanos(deadline.saturating_sub(now())));
    }

    pub fn random_get(buffer: &mut [u8]) -> Result<()> {
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(buffer))
            .map_err(|_| Error::Internal)
    }

    pub fn log_write(authority: RawHandle, line: &[u8]) -> Result<()> {
        kernel().authority(authority, authority::LOG)?;
        std::eprintln!("{}", alloc::string::String::from_utf8_lossy(line));
        Ok(())
    }

    pub fn log_read(
        _: RawHandle,
        _: &mut [u8],
        _: u64,
    ) -> core::result::Result<usize, (Error, u64)> {
        Err((Error::Unsupported, 0))
    }

    pub fn system_power(_: RawHandle, _: PowerAction) -> Result<()> {
        Err(Error::Unsupported)
    }
}
