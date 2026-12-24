//! Typed owners for every kind of kernel object except [`crate::Memory`].

use alloc::vec::Vec;
use core::mem::MaybeUninit;

use synordel_abi::{
    Deadline, DomainOptions, DomainStats, Error, FOREVER, MESSAGE_MAX_BYTES, MESSAGE_MAX_HANDLES,
    MsiInfo, Packet, Profile, RawHandle, ReadInfo, Result, Topic, signals,
};

use crate::handle::Handle;
use crate::memory::{Access, Memory};
use crate::{local, raw};

/// Declares an owned handle type with the operations all of them share.
macro_rules! owned_handle {
    ($(#[$attribute:meta])* $name:ident) => {
        $(#[$attribute])*
        #[derive(Debug, PartialEq, Eq)]
        pub struct $name($crate::handle::Handle);

        impl $name {
            /// Another capability to the same object with at most the same
            /// rights; `Rights::SAME` keeps them.
            pub fn duplicate(&self, rights: synordel_abi::Rights) -> synordel_abi::Result<Self> {
                self.0.duplicate_handle(rights).map(Self)
            }

            /// Like `duplicate`, but everything derived from the result ends
            /// when the lease is revoked.
            pub fn lease(
                &self,
                rights: synordel_abi::Rights,
            ) -> synordel_abi::Result<(Self, $crate::object::Lease)> {
                let (handle, lease) = self.0.lease_handle(rights)?;
                Ok((Self(handle), lease))
            }
        }

        impl From<$crate::handle::Handle> for $name {
            fn from(handle: $crate::handle::Handle) -> Self {
                Self(handle)
            }
        }

        impl From<$name> for $crate::handle::Handle {
            fn from(object: $name) -> Self {
                object.0
            }
        }

        impl core::ops::Deref for $name {
            type Target = $crate::handle::Handle;
            fn deref(&self) -> &$crate::handle::Handle {
                &self.0
            }
        }
    };
}
pub(crate) use owned_handle;

owned_handle! {
    /// Revokes everything derived through it. Dropping it does not revoke.
    Lease
}

impl Lease {
    pub fn revoke(&self) -> Result<()> {
        raw::lease_revoke(self.raw())
    }
}

owned_handle! {
    /// Permission for privileged creation, see `abi::authority`.
    Authority
}

impl Authority {
    /// A weaker authority with only the bits of `mask`.
    pub fn restrict(&self, mask: u32) -> Result<Authority> {
        raw::authority_restrict(self.raw(), mask).map(|raw| Handle::from_raw(raw).into())
    }
}

owned_handle! {
    /// Flag that tasks, threads and other domains can wait for.
    Event
}

impl Event {
    pub fn create() -> Result<Event> {
        raw::event_create().map(|raw| Handle::from_raw(raw).into())
    }

    pub fn set(&self) -> Result<()> {
        self.signal(0, signals::SIGNALED)
    }

    pub fn clear(&self) -> Result<()> {
        self.signal(signals::SIGNALED, 0)
    }

    pub async fn wait(&self) -> Result<()> {
        self.wait_for(signals::SIGNALED).await.map(drop)
    }
}

owned_handle! {
    /// Kernel timer, for sharing with other domains. Tasks of one component
    /// use [`crate::time::sleep`], which needs no kernel object.
    Timer
}

impl Timer {
    pub fn create() -> Result<Timer> {
        raw::timer_create().map(|raw| Handle::from_raw(raw).into())
    }

    /// Clears SIGNALED, so that the next expiry of a periodic timer is seen.
    pub fn acknowledge(&self) -> Result<()> {
        raw::object_signal(self.raw(), signals::SIGNALED, 0)
    }

    /// Signals at `deadline` and then every `period_ns`, 0 = once. SIGNALED
    /// stays set until the next [`Self::set`] or [`Self::acknowledge`].
    pub fn set(&self, deadline: Deadline, period_ns: u64) -> Result<()> {
        raw::timer_set(self.raw(), deadline, period_ns)
    }

    pub fn cancel(&self) -> Result<()> {
        raw::timer_cancel(self.raw())
    }

    pub async fn wait(&self) -> Result<()> {
        self.wait_for(signals::SIGNALED).await.map(drop)
    }
}

owned_handle! {
    /// Device interrupt. Protocol: `wait`, serve the device, `ack`.
    Interrupt
}

impl Interrupt {
    /// `info` has to be programmed into the device's MSI capability.
    pub fn create_msi(authority: &Authority) -> Result<(Interrupt, MsiInfo)> {
        let (raw, info) = raw::interrupt_create_msi(authority.raw())?;
        Ok((Handle::from_raw(raw).into(), info))
    }

    /// Interrupt line of the I/O APIC.
    pub fn create_gsi(
        authority: &Authority,
        number: u32,
        level: bool,
        active_low: bool,
    ) -> Result<Interrupt> {
        let flags = u32::from(level) | u32::from(active_low) << 1;
        raw::interrupt_create_gsi(authority.raw(), number, flags)
            .map(|raw| Handle::from_raw(raw).into())
    }

    /// Completes when the interrupt is pending; `ack` makes it wait again.
    pub async fn wait(&self) -> Result<()> {
        self.wait_for(signals::SIGNALED).await.map(drop)
    }

    pub fn ack(&self) -> Result<()> {
        raw::interrupt_ack(self.raw())
    }
}

owned_handle! {
    /// Range of x86 I/O ports; offsets count from its base.
    IoPorts
}

impl IoPorts {
    pub fn create(authority: &Authority, base: u16, count: u16) -> Result<IoPorts> {
        raw::io_ports_create(authority.raw(), base, count).map(|raw| Handle::from_raw(raw).into())
    }

    pub fn read_u8(&self, offset: u16) -> Result<u8> {
        raw::io_port_read(self.raw(), offset, 1).map(|value| value as u8)
    }

    pub fn read_u16(&self, offset: u16) -> Result<u16> {
        raw::io_port_read(self.raw(), offset, 2).map(|value| value as u16)
    }

    pub fn read_u32(&self, offset: u16) -> Result<u32> {
        raw::io_port_read(self.raw(), offset, 4)
    }

    pub fn write_u8(&self, offset: u16, value: u8) -> Result<()> {
        raw::io_port_write(self.raw(), offset, 1, value.into())
    }

    pub fn write_u16(&self, offset: u16, value: u16) -> Result<()> {
        raw::io_port_write(self.raw(), offset, 2, value.into())
    }

    pub fn write_u32(&self, offset: u16, value: u32) -> Result<()> {
        raw::io_port_write(self.raw(), offset, 4, value)
    }
}

owned_handle! {
    /// Completion queue. The executor owns one per thread; components rarely
    /// need their own.
    Port
}

impl Port {
    pub fn create() -> Result<Port> {
        raw::port_create().map(|raw| Handle::from_raw(raw).into())
    }

    pub fn queue(&self, key: u64, data: [u64; 2]) -> Result<()> {
        let packet = Packet {
            key,
            data,
            ..Packet::default()
        };
        raw::port_queue(self.raw(), &packet)
    }

    /// One packet with `key` arrives when any of `signals` is set.
    pub fn watch(&self, object: &Handle, key: u64, signals: u32) -> Result<()> {
        raw::object_watch(self.raw(), object.raw(), key, signals)
    }

    pub fn unwatch(&self, object: &Handle, key: u64) -> Result<()> {
        raw::object_unwatch(self.raw(), object.raw(), key)
    }

    /// Fills `packets` from the start and returns how many arrived.
    pub fn wait(&self, packets: &mut [Packet], deadline: Deadline) -> Result<usize> {
        raw::port_wait(self.raw(), packets, deadline)
    }
}

/// One message with the capabilities that travel in it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}

/// Lends owned handles to a write. The kernel takes them only on success.
fn with_raw_handles<T>(
    handles: &mut Vec<Handle>,
    write: impl FnOnce(&[RawHandle]) -> Result<T>,
) -> Result<T> {
    let mut raw = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
    let raw = raw.get_mut(..handles.len()).ok_or(Error::Invalid)?;
    for (raw, handle) in raw.iter_mut().zip(handles.iter()) {
        *raw = handle.raw();
    }
    let result = write(raw)?;
    for handle in handles.drain(..) {
        handle.into_raw();
    }
    Ok(result)
}

fn own_handles(raw: &[RawHandle]) -> Vec<Handle> {
    raw.iter().copied().map(Handle::from_raw).collect()
}

/// # Safety
/// The first `length` bytes must have been written.
unsafe fn initialized(buffer: &[MaybeUninit<u8>], length: usize) -> &[u8] {
    // SAFETY: promised by the caller; the slice bounds are checked first.
    unsafe { buffer[..length].assume_init_ref() }
}

owned_handle! {
    /// One end of a bidirectional message pipe.
    Channel
}

impl Channel {
    /// Both ends of a new channel.
    pub fn create() -> Result<(Channel, Channel)> {
        let [first, second] = raw::channel_create()?;
        Ok((
            Handle::from_raw(first).into(),
            Handle::from_raw(second).into(),
        ))
    }

    /// Sends without waiting. On success the handles have moved and the
    /// vector is empty; on error nothing has moved.
    pub fn write(&self, bytes: &[u8], handles: &mut Vec<Handle>) -> Result<()> {
        with_raw_handles(handles, |raw| raw::channel_write(self.raw(), bytes, raw))
    }

    /// Sends as soon as there is room.
    pub async fn send(&self, message: &mut Message) -> Result<()> {
        loop {
            match self.write(&message.bytes, &mut message.handles) {
                Err(Error::Full) => {
                    self.wait_for(signals::WRITABLE | signals::PEER_CLOSED)
                        .await?;
                }
                result => return result,
            }
        }
    }

    /// Takes the next message without waiting, `Empty` if there is none.
    pub fn read(&self) -> Result<Message> {
        // Nearly all messages are small; the exact size is known afterwards.
        let mut bytes = [MaybeUninit::uninit(); 1024];
        let mut handles = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
        let mut info = ReadInfo::default();
        match raw::channel_read(self.raw(), &mut bytes, &mut handles, &mut info) {
            Ok(()) => {
                return Ok(Message {
                    // SAFETY: the kernel wrote `info.bytes` bytes.
                    bytes: unsafe { initialized(&bytes, info.bytes as usize) }.to_vec(),
                    handles: own_handles(&handles[..info.handles as usize]),
                });
            }
            Err(Error::TooSmall) => {}
            Err(error) => return Err(error),
        }
        loop {
            // Another thread may take the message in between; the next one can
            // be larger again.
            let capacity = info.bytes as usize;
            let mut bytes: Vec<u8> = Vec::with_capacity(capacity);
            let spare = &mut bytes.spare_capacity_mut()[..capacity];
            match raw::channel_read(self.raw(), spare, &mut handles, &mut info) {
                Ok(()) => {
                    // SAFETY: the kernel wrote `info.bytes` ≤ capacity bytes.
                    unsafe { bytes.set_len(info.bytes as usize) };
                    return Ok(Message {
                        bytes,
                        handles: own_handles(&handles[..info.handles as usize]),
                    });
                }
                Err(Error::TooSmall) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Waits for the next message. `PeerClosed` after the last one.
    pub async fn receive(&self) -> Result<Message> {
        loop {
            match self.read() {
                Err(Error::Empty) => {
                    self.wait_for(signals::READABLE | signals::PEER_CLOSED)
                        .await?;
                }
                result => return result,
            }
        }
    }

    /// Sends a request and stops the thread until the message with the same
    /// first four bytes arrives. The server inherits the caller's scheduling
    /// profile meanwhile.
    pub fn call(
        &self,
        request: &[u8],
        handles: &mut Vec<Handle>,
        deadline: Deadline,
    ) -> Result<Message> {
        // The reply's size is unknown and it cannot be read twice, so there
        // is one buffer of maximum size per thread.
        let mut buffer = local::take_reply_buffer();
        buffer.clear();
        buffer.reserve_exact(MESSAGE_MAX_BYTES);
        let mut reply_handles = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
        let mut info = ReadInfo::default();
        let result = with_raw_handles(handles, |raw| {
            raw::channel_call(
                self.raw(),
                request,
                raw,
                &mut buffer.spare_capacity_mut()[..MESSAGE_MAX_BYTES],
                &mut reply_handles,
                deadline,
                &mut info,
            )
        })
        .map(|()| Message {
            // SAFETY: the kernel wrote `info.bytes` bytes.
            bytes: unsafe { initialized(buffer.spare_capacity_mut(), info.bytes as usize) }
                .to_vec(),
            handles: own_handles(&reply_handles[..info.handles as usize]),
        });
        local::return_reply_buffer(buffer);
        result
    }
}

owned_handle! {
    /// Protection domain: address space, handle table and budget.
    Domain
}

impl Domain {
    pub fn create(authority: &Authority, name: &str, options: &DomainOptions) -> Result<Domain> {
        raw::domain_create(authority.raw(), name, options).map(|raw| Handle::from_raw(raw).into())
    }

    /// The calling domain.
    pub fn current() -> Result<Domain> {
        raw::domain_self().map(|raw| Handle::from_raw(raw).into())
    }

    pub fn create_thread(&self, name: &str) -> Result<Thread> {
        raw::thread_create(self.raw(), name).map(|raw| Handle::from_raw(raw).into())
    }

    /// Runs the first thread. It finds `startup` as a handle in rdi and
    /// `argument` in rsi.
    pub fn start(
        &self,
        thread: &Thread,
        entry: u64,
        stack_top: u64,
        startup: Channel,
        argument: u64,
    ) -> Result<()> {
        raw::domain_start(
            self.raw(),
            thread.raw(),
            entry,
            stack_top,
            startup.raw(),
            argument,
        )?;
        Handle::from(startup).into_raw();
        Ok(())
    }

    /// Maps memory into this domain, at `address` or, if 0, where the kernel
    /// finds room. The mapping lasts until the domain unmaps it or ends.
    pub fn map(
        &self,
        memory: &Memory,
        offset: u64,
        len: u64,
        address: Option<u64>,
        access: Access,
    ) -> Result<u64> {
        let fixed = match address {
            Some(_) => synordel_abi::memory_flags::FIXED,
            None => 0,
        };
        raw::memory_map(
            self.raw(),
            memory.raw(),
            offset,
            len,
            address.unwrap_or(0),
            access.flags() | fixed,
        )
    }

    /// Changes the access to a mapped range of *another* domain that has not
    /// been started yet, e.g. to seal relocated data.
    ///
    /// # Safety
    /// If this is the calling domain, the range must not be in use in a way
    /// the new access forbids.
    pub unsafe fn protect(&self, address: u64, len: u64, access: Access) -> Result<()> {
        // SAFETY: passed on to the caller.
        unsafe { raw::memory_protect(self.raw(), address, len, access.flags()) }
    }

    pub fn kill(&self, code: i32) -> Result<()> {
        raw::domain_kill(self.raw(), code)
    }

    pub fn stats(&self) -> Result<DomainStats> {
        crate::system::read_info(self, Topic::Domain)
    }

    /// Completes when the domain has ended for whatever reason; `stats` tells
    /// which.
    pub async fn terminated(&self) -> Result<()> {
        self.wait_for(signals::TERMINATED).await.map(drop)
    }
}

owned_handle! {
    /// Kernel thread. To run code of the own component use
    /// [`crate::thread::spawn`].
    Thread
}

impl Thread {
    /// The calling thread.
    pub fn current() -> Result<Thread> {
        raw::thread_self().map(|raw| Handle::from_raw(raw).into())
    }

    /// More than `Normal` with priority 8 needs an authority with `SCHEDULING`.
    pub fn set_profile(&self, profile: &Profile, authority: Option<&Authority>) -> Result<()> {
        let authority = authority.map_or(RawHandle::INVALID, |authority| authority.raw());
        raw::thread_set_profile(self.raw(), authority, profile)
    }

    pub async fn terminated(&self) -> Result<()> {
        self.wait_for(signals::TERMINATED).await.map(drop)
    }

    pub fn join_blocking(&self) -> Result<()> {
        self.wait_blocking(signals::TERMINATED, FOREVER).map(drop)
    }
}
