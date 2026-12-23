//! Communication between tasks. Everything here also works between threads
//! of one component when the values are `Send`.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt;
use core::future::Future;
use core::ops::{Deref, DerefMut};
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Poll, Waker};

use crate::lock::Lock;

// ---- Notify ------------------------------------------------------------------

#[derive(Default)]
struct Waiter {
    notified: AtomicBool,
    waker: Lock<Option<Waker>>,
}

impl Waiter {
    fn notify(&self) {
        self.notified.store(true, Ordering::Release);
        let waker = self.waker.lock().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

#[derive(Default)]
struct NotifyState {
    permit: bool,
    waiters: VecDeque<Arc<Waiter>>,
}

/// Wakes tasks that wait for something to happen.
#[derive(Default)]
pub struct Notify {
    state: Lock<NotifyState>,
}

impl Notify {
    pub const fn new() -> Notify {
        Notify {
            state: Lock::new(NotifyState {
                permit: false,
                waiters: VecDeque::new(),
            }),
        }
    }

    /// Wakes the longest waiting task. Without one, the next call of
    /// [`Notify::notified`] completes at once; several calls count as one.
    pub fn notify_one(&self) {
        let waiter = {
            let mut state = self.state.lock();
            let waiter = state.waiters.pop_front();
            state.permit |= waiter.is_none();
            waiter
        };
        if let Some(waiter) = waiter {
            waiter.notify();
        }
    }

    /// Wakes everybody who waits right now.
    pub fn notify_all(&self) {
        let waiters = core::mem::take(&mut self.state.lock().waiters);
        for waiter in waiters {
            waiter.notify();
        }
    }

    pub fn notified(&self) -> Notified<'_> {
        Notified {
            notify: self,
            waiter: None,
        }
    }
}

impl fmt::Debug for Notify {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Notify")
    }
}

/// Future of [`Notify::notified`].
#[must_use = "futures do nothing unless awaited"]
pub struct Notified<'a> {
    notify: &'a Notify,
    waiter: Option<Arc<Waiter>>,
}

impl Future for Notified<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if let Some(waiter) = &self.waiter {
            // Stored before the flag is checked, so a notification in between
            // is not lost.
            *waiter.waker.lock() = Some(context.waker().clone());
            if !waiter.notified.load(Ordering::Acquire) {
                return Poll::Pending;
            }
            self.waiter = None;
            return Poll::Ready(());
        }
        let waiter = Arc::new(Waiter {
            notified: AtomicBool::new(false),
            waker: Lock::new(Some(context.waker().clone())),
        });
        let mut state = self.notify.state.lock();
        if core::mem::take(&mut state.permit) {
            return Poll::Ready(());
        }
        state.waiters.push_back(waiter.clone());
        drop(state);
        self.waiter = Some(waiter);
        Poll::Pending
    }
}

impl Drop for Notified<'_> {
    fn drop(&mut self) {
        let Some(waiter) = self.waiter.take() else {
            return;
        };
        let was_waiting = {
            let waiters = &mut self.notify.state.lock().waiters;
            let before = waiters.len();
            waiters.retain(|other| !Arc::ptr_eq(other, &waiter));
            waiters.len() < before
        };
        // A notification this task did not consume belongs to the next one.
        if !was_waiting && waiter.notified.load(Ordering::Acquire) {
            self.notify.notify_one();
        }
    }
}

// ---- Mutex ---------------------------------------------------------------------

/// Mutual exclusion that may be held across an `await`.
pub struct Mutex<T: ?Sized> {
    held: AtomicBool,
    released: Notify,
    value: UnsafeCell<T>,
}

// SAFETY: `held` admits one guard at a time.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}
// SAFETY: as above.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Mutex<T> {
        Mutex {
            held: AtomicBool::new(false),
            released: Notify::new(),
            value: UnsafeCell::new(value),
        }
    }

    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        if self.held.swap(true, Ordering::Acquire) {
            return None;
        }
        // Not with `then_some`: dropping a guard that was not earned would
        // release the lock of its owner.
        Some(MutexGuard { mutex: self })
    }

    pub async fn lock(&self) -> MutexGuard<'_, T> {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            self.released.notified().await;
        }
    }
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Self {
        Mutex::new(T::default())
    }
}

impl<T: ?Sized> fmt::Debug for Mutex<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mutex")
    }
}

pub struct MutexGuard<'a, T: ?Sized> {
    mutex: &'a Mutex<T>,
}

// SAFETY: sharing the guard shares only `&T`. (By default the raw cell would
// be judged by `Mutex: Sync`, which asks for less than `T: Sync`.)
unsafe impl<T: ?Sized + Sync> Sync for MutexGuard<'_, T> {}

impl<T: ?Sized> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the guard is unique while `held` is set.
        unsafe { &*self.mutex.value.get() }
    }
}

impl<T: ?Sized> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, borrowed exclusively.
        unsafe { &mut *self.mutex.value.get() }
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.mutex.held.store(false, Ordering::Release);
        self.mutex.released.notify_one();
    }
}

// ---- oneshot ---------------------------------------------------------------------

struct OneshotState<T> {
    value: Option<T>,
    /// The other side is gone.
    closed: bool,
    waker: Option<Waker>,
}

/// One value from one task to another.
pub fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let state = Arc::new(Lock::new(OneshotState {
        value: None,
        closed: false,
        waker: None,
    }));
    (OneshotSender(state.clone()), OneshotReceiver(state))
}

pub struct OneshotSender<T>(Arc<Lock<OneshotState<T>>>);

impl<T> OneshotSender<T> {
    /// Gives the value back if nobody will receive it.
    pub fn send(self, value: T) -> Result<(), T> {
        let mut state = self.0.lock();
        if state.closed {
            return Err(value);
        }
        state.value = Some(value);
        Ok(())
        // Dropping `self` wakes the receiver.
    }
}

impl<T> Drop for OneshotSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut state = self.0.lock();
            state.closed = true;
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Await it for the value; `None` if the sender was dropped without one.
#[must_use = "futures do nothing unless awaited"]
pub struct OneshotReceiver<T>(Arc<Lock<OneshotState<T>>>);

impl<T> OneshotReceiver<T> {
    pub fn try_receive(&mut self) -> Option<T> {
        self.0.lock().value.take()
    }
}

impl<T> Future for OneshotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        let mut state = self.0.lock();
        if let Some(value) = state.value.take() {
            return Poll::Ready(Some(value));
        }
        if state.closed {
            return Poll::Ready(None);
        }
        state.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

impl<T> Drop for OneshotReceiver<T> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.closed = true;
        let value = state.value.take();
        drop(state);
        drop(value);
    }
}

// ---- mpsc --------------------------------------------------------------------------

struct QueueState<T> {
    queue: VecDeque<T>,
    capacity: usize,
    senders: usize,
    receiver_alive: bool,
    receiver: Option<Waker>,
    /// Senders waiting for room.
    waiting: Vec<Waker>,
}

/// Queue with many senders and one receiver. Senders wait while `capacity`
/// values are queued.
pub fn channel<T>(capacity: usize) -> (Sender<T>, Receiver<T>) {
    let state = Arc::new(Lock::new(QueueState {
        queue: VecDeque::new(),
        capacity: capacity.max(1),
        senders: 1,
        receiver_alive: true,
        receiver: None,
        waiting: Vec::new(),
    }));
    (Sender(state.clone()), Receiver(state))
}

/// Queue without a limit; only for values whose number is bounded by other
/// means.
pub fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
    channel(usize::MAX)
}

/// Why a value could not be queued.
#[derive(Debug, PartialEq, Eq)]
pub enum TrySendError<T> {
    Full(T),
    /// The receiver is gone.
    Closed(T),
}

pub struct Sender<T>(Arc<Lock<QueueState<T>>>);

impl<T> Sender<T> {
    fn offer(&self, value: T, waker: Option<&Waker>) -> Result<(), TrySendError<T>> {
        let mut state = self.0.lock();
        if !state.receiver_alive {
            return Err(TrySendError::Closed(value));
        }
        if state.queue.len() >= state.capacity {
            state.waiting.extend(waker.cloned());
            return Err(TrySendError::Full(value));
        }
        state.queue.push_back(value);
        let receiver = state.receiver.take();
        drop(state);
        if let Some(receiver) = receiver {
            receiver.wake();
        }
        Ok(())
    }

    pub fn try_send(&self, value: T) -> Result<(), TrySendError<T>> {
        self.offer(value, None)
    }

    /// Waits for room; gives the value back if the receiver is gone.
    pub async fn send(&self, value: T) -> Result<(), T> {
        let mut value = Some(value);
        core::future::poll_fn(|context| {
            let Some(current) = value.take() else {
                return Poll::Ready(Ok(()));
            };
            match self.offer(current, Some(context.waker())) {
                Ok(()) => Poll::Ready(Ok(())),
                Err(TrySendError::Closed(returned)) => Poll::Ready(Err(returned)),
                Err(TrySendError::Full(returned)) => {
                    value = Some(returned);
                    Poll::Pending
                }
            }
        })
        .await
    }

    pub fn is_closed(&self) -> bool {
        !self.0.lock().receiver_alive
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.lock().senders += 1;
        Sender(self.0.clone())
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let receiver = {
            let mut state = self.0.lock();
            state.senders -= 1;
            if state.senders > 0 {
                return;
            }
            state.receiver.take()
        };
        if let Some(receiver) = receiver {
            receiver.wake();
        }
    }
}

pub struct Receiver<T>(Arc<Lock<QueueState<T>>>);

impl<T> Receiver<T> {
    fn take(&mut self, waker: Option<&Waker>) -> Poll<Option<T>> {
        let mut state = self.0.lock();
        let Some(value) = state.queue.pop_front() else {
            if state.senders == 0 {
                return Poll::Ready(None);
            }
            state.receiver = waker.cloned();
            return Poll::Pending;
        };
        let waiting = core::mem::take(&mut state.waiting);
        drop(state);
        waiting.into_iter().for_each(Waker::wake);
        Poll::Ready(Some(value))
    }

    /// The next value if one is queued.
    pub fn try_receive(&mut self) -> Option<T> {
        match self.take(None) {
            Poll::Ready(value) => value,
            Poll::Pending => None,
        }
    }

    pub fn poll_receive(&mut self, context: &mut Context<'_>) -> Poll<Option<T>> {
        self.take(Some(context.waker()))
    }

    /// Waits for the next value; `None` when all senders are gone and the
    /// queue is empty.
    pub async fn receive(&mut self) -> Option<T> {
        core::future::poll_fn(|context| self.poll_receive(context)).await
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let (queue, waiting) = {
            let mut state = self.0.lock();
            state.receiver_alive = false;
            (
                core::mem::take(&mut state.queue),
                core::mem::take(&mut state.waiting),
            )
        };
        waiting.into_iter().for_each(Waker::wake);
        drop(queue);
    }
}

macro_rules! opaque_debug {
    ($($name:ident),*) => {
        $(
            impl<T> fmt::Debug for $name<T> {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str(stringify!($name))
                }
            }
        )*
    };
}
opaque_debug!(OneshotSender, OneshotReceiver, Sender, Receiver);
