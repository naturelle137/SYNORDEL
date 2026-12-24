//! Ownership of capabilities.

use alloc::rc::Rc;
use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use synordel_abi::{Deadline, HandleInfo, RawHandle, Result, Rights, Topic, signals};

use crate::exec::{self, Source};
use crate::object::Lease;
use crate::raw;

/// Owned capability of any type; closed on drop.
///
/// The typed wrappers in [`crate::object`] and [`crate::Memory`] dereference
/// to it. They are not checked against the object behind the handle: a
/// capability of another type answers every operation with `WrongType`.
#[derive(Debug, PartialEq, Eq)]
pub struct Handle(RawHandle);

impl Handle {
    /// Takes ownership of `raw`, which nobody else may close.
    pub const fn from_raw(raw: RawHandle) -> Handle {
        Handle(raw)
    }

    pub const fn raw(&self) -> RawHandle {
        self.0
    }

    /// Gives up ownership without closing.
    pub fn into_raw(self) -> RawHandle {
        let raw = self.0;
        core::mem::forget(self);
        raw
    }

    pub fn is_valid(&self) -> bool {
        self.0.is_valid()
    }

    pub fn duplicate_handle(&self, rights: Rights) -> Result<Handle> {
        raw::handle_duplicate(self.0, rights).map(Handle)
    }

    pub fn lease_handle(&self, rights: Rights) -> Result<(Handle, Lease)> {
        let [derived, lease] = raw::handle_lease(self.0, rights)?;
        Ok((Handle(derived), Lease::from(Handle(lease))))
    }

    pub fn inspect(&self) -> Result<HandleInfo> {
        raw::handle_inspect(self.0)
    }

    /// Identity of the object, equal for all handles to it.
    pub fn koid(&self) -> Result<u64> {
        self.inspect().map(|info| info.koid)
    }

    /// Changes signals: `USER_*` bits on any object, `SIGNALED` on events.
    pub fn signal(&self, clear: u32, set: u32) -> Result<()> {
        raw::object_signal(self.0, clear, set)
    }

    /// Stops the thread until one of `signals` is set; returns all set
    /// signals.
    pub fn wait_blocking(&self, signals: u32, deadline: Deadline) -> Result<u32> {
        raw::object_wait(self.0, signals, deadline)
    }

    /// Completes when one of `signals` is set.
    pub fn wait_for(&self, signals: u32) -> SignalFuture<'_> {
        SignalFuture {
            handle: self,
            signals,
            watch: None,
        }
    }

    /// The signals set right now.
    pub fn observe(&self) -> Result<u32> {
        const ALL: u32 = signals::READABLE
            | signals::WRITABLE
            | signals::PEER_CLOSED
            | signals::TERMINATED
            | signals::SIGNALED
            | signals::REVOKED
            | signals::USER_MASK;
        match raw::object_wait(self.0, ALL, 0) {
            Err(synordel_abi::Error::TimedOut) => Ok(0),
            result => result,
        }
    }

    pub(crate) fn info(&self, topic: Topic, buffer: &mut [u8]) -> Result<usize> {
        raw::object_info(self.0, topic, buffer)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0.is_valid() {
            // The only failure is a handle that is already gone.
            let _ = raw::handle_close(self.0);
        }
    }
}

/// Future of [`Handle::wait_for`].
#[must_use = "futures do nothing unless awaited"]
#[derive(Debug)]
pub struct SignalFuture<'a> {
    handle: &'a Handle,
    signals: u32,
    watch: Option<(u64, Rc<Observed>)>,
}

#[derive(Debug, Default)]
struct Observed {
    signals: Cell<Option<u32>>,
    waker: RefCell<Option<Waker>>,
}

impl Source for Observed {
    fn ready(self: Rc<Self>, signals: u32) {
        self.signals.set(Some(signals));
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

impl Future for SignalFuture<'_> {
    type Output = Result<u32>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Result<u32>> {
        if let Some((_, observed)) = &self.watch {
            if let Some(signals) = observed.signals.get() {
                self.watch = None;
                return Poll::Ready(Ok(signals));
            }
            observed.waker.replace(Some(context.waker().clone()));
            return Poll::Pending;
        }
        let observed = Rc::new(Observed::default());
        observed.waker.replace(Some(context.waker().clone()));
        let source: Rc<dyn Source> = observed.clone();
        let key = exec::watch(self.handle.raw(), self.signals, Rc::downgrade(&source))?;
        self.watch = Some((key, observed));
        Poll::Pending
    }
}

impl Drop for SignalFuture<'_> {
    fn drop(&mut self) {
        if let Some((key, observed)) = &self.watch
            && observed.signals.get().is_none()
        {
            exec::unwatch(self.handle.raw(), *key);
        }
    }
}
