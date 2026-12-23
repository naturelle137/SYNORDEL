use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::task::Wake;
use alloc::vec::Vec;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Poll, Waker};

use crate::lock::Lock;

struct Shared {
    ready: Lock<VecDeque<usize>>,
    owner: Lock<Option<Waker>>,
}

struct SlotWaker {
    slot: usize,
    queued: AtomicBool,
    shared: Arc<Shared>,
}

impl Wake for SlotWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            self.shared.ready.lock().push_back(self.slot);
            let owner = self.shared.owner.lock().take();
            if let Some(owner) = owner {
                owner.wake();
            }
        }
    }
}

struct Slot<F> {
    future: Option<Pin<Box<F>>>,
    /// Kept when the slot is reused: waking a slot too often is harmless.
    waker: Arc<SlotWaker>,
}

/// Any number of futures of one type, polled as part of the task that owns
/// the set. Unlike [`super::spawn`] they may borrow from it, and dropping the
/// set drops them. Only woken futures are polled.
pub struct TaskSet<F> {
    slots: Vec<Slot<F>>,
    free: Vec<usize>,
    shared: Arc<Shared>,
}

impl<F: Future> Default for TaskSet<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: Future> TaskSet<F> {
    pub fn new() -> Self {
        TaskSet {
            slots: Vec::new(),
            free: Vec::new(),
            shared: Arc::new(Shared {
                ready: Lock::new(VecDeque::new()),
                owner: Lock::new(None),
            }),
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds a future; it is first polled by [`TaskSet::poll_next`].
    pub fn push(&mut self, future: F) {
        let slot = self.free.pop().unwrap_or_else(|| {
            let slot = self.slots.len();
            self.slots.push(Slot {
                future: None,
                waker: Arc::new(SlotWaker {
                    slot,
                    queued: AtomicBool::new(false),
                    shared: self.shared.clone(),
                }),
            });
            slot
        });
        self.slots[slot].future = Some(Box::pin(future));
        self.slots[slot].waker.wake_by_ref();
    }

    /// Polls woken futures until one is done. `None` if the set is empty.
    pub fn poll_next(&mut self, context: &mut Context<'_>) -> Poll<Option<F::Output>> {
        if self.is_empty() {
            return Poll::Ready(None);
        }
        // Registered before looking, so no wake-up can fall in between.
        *self.shared.owner.lock() = Some(context.waker().clone());
        // At most one round: a future that wakes itself must not keep the
        // whole thread.
        let mut remaining = self.shared.ready.lock().len();
        while remaining > 0 {
            remaining -= 1;
            let Some(index) = self.shared.ready.lock().pop_front() else {
                break;
            };
            let slot = &mut self.slots[index];
            slot.waker.queued.store(false, Ordering::Release);
            let Some(future) = &mut slot.future else {
                continue;
            };
            let waker = Waker::from(slot.waker.clone());
            if let Poll::Ready(output) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
                slot.future = None;
                self.free.push(index);
                return Poll::Ready(Some(output));
            }
        }
        if !self.shared.ready.lock().is_empty() {
            context.waker().wake_by_ref();
        }
        Poll::Pending
    }

    /// Output of the next future that finishes. `None` if the set is empty.
    pub async fn next(&mut self) -> Option<F::Output> {
        poll_fn(|context| self.poll_next(context)).await
    }
}

impl<F> core::fmt::Debug for TaskSet<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "TaskSet({})", self.slots.len() - self.free.len())
    }
}
