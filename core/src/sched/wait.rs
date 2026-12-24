//! Sleeping and waking.
//!
//! A thread *arms* its wait word, publishes the token wherever a wake-up may
//! come from, and then waits. A waker consumes the token exactly once: of
//! several (signal, timeout, cancellation, end of the domain) the first wins
//! and the others notice that they lost. Tokens carry a sequence number, so a
//! late waker cannot end a later wait.

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use synordel_abi::{Deadline, Error, FOREVER};

use super::{Thread, timerq};
use crate::arch::time;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WaitToken(u64);

/// Why a wait ended.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wake {
    Signaled = 16,
    TimedOut,
    Cancelled,
    PeerClosed,
    Revoked,
    /// The domain ends; the thread leaves the kernel on its way out.
    Killed,
}

impl Wake {
    pub fn error(self) -> Error {
        match self {
            Wake::TimedOut => Error::TimedOut,
            Wake::PeerClosed => Error::PeerClosed,
            Wake::Revoked => Error::Revoked,
            Wake::Signaled | Wake::Cancelled | Wake::Killed => Error::Cancelled,
        }
    }
}

const IDLE: u64 = 0;
const ARMED: u64 = 1;
/// Kernel-internal wait that the end of the domain must not interrupt.
const ARMED_FIRMLY: u64 = 2;
const PHASE: u64 = 0xff;

impl Thread {
    fn arm_as(&self, phase: u64) -> WaitToken {
        let old = self.wait.load(Ordering::Relaxed);
        // There is one word for each thread: whoever has armed it must not
        // sleep on anything else, not even on a `Mutex`, before it waits.
        debug_assert!(!matches!(old & PHASE, ARMED | ARMED_FIRMLY), "armed twice");
        let word = ((old >> 8) + 1) << 8 | phase;
        self.wait.store(word, Ordering::SeqCst);
        WaitToken(word)
    }

    /// Prepares the calling thread for one wait.
    pub fn arm(&self) -> WaitToken {
        let token = self.arm_as(ARMED);
        // `kill` sets the flag first and looks at the word second.
        if self.killed.load(Ordering::SeqCst) {
            let _ = self.finish_wait(token.0, Wake::Killed);
        }
        token
    }

    pub fn arm_uninterruptible(&self) -> WaitToken {
        self.arm_as(ARMED_FIRMLY)
    }

    /// Gives up a wait that has not started.
    pub fn disarm(&self, token: WaitToken) {
        self.wait.store(token.0 & !PHASE | IDLE, Ordering::SeqCst);
    }

    fn finish_wait(&self, word: u64, reason: Wake) -> bool {
        self.wait
            .compare_exchange(
                word,
                word & !PHASE | reason as u64,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }

    pub(super) fn is_armed(&self, token: WaitToken) -> bool {
        self.wait.load(Ordering::SeqCst) == token.0
    }

    /// Ends the wait of `token`. Returns whether this call did it.
    pub fn wake(self: &Arc<Self>, token: WaitToken, reason: Wake) -> bool {
        let woken = self.finish_wait(token.0, reason);
        if woken {
            super::unblock(self);
        }
        woken
    }

    /// Ends whatever interruptible wait the thread is in.
    pub(super) fn interrupt_wait(self: &Arc<Self>) {
        let word = self.wait.load(Ordering::SeqCst);
        if word & PHASE == ARMED && self.finish_wait(word, Wake::Killed) {
            super::unblock(self);
        }
    }

    /// Sleeps until somebody consumes the token or the deadline has passed.
    /// Called by the thread itself without any lock.
    pub fn wait(self: &Arc<Self>, token: WaitToken, deadline: Deadline) -> Wake {
        if self.is_armed(token) {
            let timer = if deadline == FOREVER {
                None
            } else if deadline <= time::now() {
                self.finish_wait(token.0, Wake::TimedOut);
                None
            } else {
                Some(timerq::add(
                    deadline,
                    timerq::Expiry::Thread(self.clone(), token),
                ))
            };
            // A waker that consumed the token of an earlier wait may be late
            // and wake us from this one: only our own token counts.
            while self.is_armed(token) {
                super::block(self, token);
            }
            if let Some(timer) = timer {
                timerq::remove(timer);
            }
        }
        match (self.wait.load(Ordering::SeqCst) & PHASE) as u8 {
            16 => Wake::Signaled,
            17 => Wake::TimedOut,
            19 => Wake::PeerClosed,
            20 => Wake::Revoked,
            21 => Wake::Killed,
            _ => Wake::Cancelled,
        }
    }
}
