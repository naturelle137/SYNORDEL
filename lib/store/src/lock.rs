//! Fair asynchronous mutex for one executor: writers queue, readers never do.

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

#[derive(Default)]
struct Waiter {
    granted: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

#[derive(Default)]
struct State {
    locked: Cell<bool>,
    queue: RefCell<VecDeque<Rc<Waiter>>>,
}

impl State {
    /// Hands the lock to the longest waiting task, or opens it.
    fn pass_on(&self) {
        let next = self.queue.borrow_mut().pop_front();
        match next {
            Some(waiter) => {
                waiter.granted.set(true);
                let waker = waiter.waker.borrow_mut().take();
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
            None => self.locked.set(false),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Lock(Rc<State>);

pub(crate) struct Permit(Rc<State>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.pass_on();
    }
}

impl Lock {
    pub fn acquire(&self) -> Acquire {
        Acquire {
            state: self.0.clone(),
            waiter: None,
            done: false,
        }
    }
}

pub(crate) struct Acquire {
    state: Rc<State>,
    waiter: Option<Rc<Waiter>>,
    done: bool,
}

impl Future for Acquire {
    type Output = Permit;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Permit> {
        let granted = match &self.waiter {
            Some(waiter) if waiter.granted.get() => true,
            Some(waiter) => {
                *waiter.waker.borrow_mut() = Some(cx.waker().clone());
                false
            }
            None if !self.state.locked.get() => {
                self.state.locked.set(true);
                true
            }
            None => {
                let waiter = Rc::new(Waiter::default());
                *waiter.waker.borrow_mut() = Some(cx.waker().clone());
                self.state.queue.borrow_mut().push_back(waiter.clone());
                self.waiter = Some(waiter);
                false
            }
        };
        if !granted {
            return Poll::Pending;
        }
        self.done = true;
        Poll::Ready(Permit(self.state.clone()))
    }
}

impl Drop for Acquire {
    fn drop(&mut self) {
        // Cancelled while waiting: leave the queue, or pass a lock on that
        // was granted but never taken.
        if let (false, Some(waiter)) = (self.done, &self.waiter) {
            if waiter.granted.get() {
                self.state.pass_on();
            } else {
                self.state
                    .queue
                    .borrow_mut()
                    .retain(|w| !Rc::ptr_eq(w, waiter));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;

    fn poll(a: &mut Pin<Box<Acquire>>) -> Option<Permit> {
        match a.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(p) => Some(p),
            Poll::Pending => None,
        }
    }

    #[test]
    fn is_fair_and_survives_cancellation() {
        let lock = Lock::default();
        let mut a = Box::pin(lock.acquire());
        let mut b = Box::pin(lock.acquire());
        let mut c = Box::pin(lock.acquire());
        let mut d = Box::pin(lock.acquire());
        let held = poll(&mut a).unwrap();
        assert!(poll(&mut b).is_none() && poll(&mut c).is_none() && poll(&mut d).is_none());
        drop(b);
        drop(held);
        // c owns it now without having been polled; cancelling passes it on.
        assert!(poll(&mut d).is_none());
        drop(c);
        assert!(poll(&mut d).is_some());
        assert!(poll(&mut Box::pin(lock.acquire())).is_some());
    }
}
