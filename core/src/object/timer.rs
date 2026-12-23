//! Timers: signal at a point in time, once or periodically.

use alloc::sync::{Arc, Weak};

use synordel_abi::{Deadline, Error, FOREVER, Result, signals};

use super::Header;
use crate::arch::time;
use crate::sched::timerq::{self, Expiry, TimerKey};
use crate::sync::SpinLock;

/// Shorter periods would only keep a processor busy with interrupts.
const MIN_PERIOD: u64 = 50_000;

struct State {
    /// Entry in a timer queue while armed.
    key: Option<TimerKey>,
    /// Distinguishes settings: a late expiry of an old one is ignored.
    setting: u64,
    deadline: Deadline,
    period: u64,
}

pub struct Timer {
    pub header: Header,
    this: Weak<Timer>,
    state: SpinLock<State>,
}

impl Timer {
    pub fn new() -> Result<Arc<Timer>> {
        Ok(Arc::new_cyclic(|this| Timer {
            header: Header::new(),
            this: this.clone(),
            state: SpinLock::new(State {
                key: None,
                setting: 0,
                deadline: 0,
                period: 0,
            }),
        }))
    }

    /// Replaces the previous setting. `period` 0 = once.
    pub fn set(&self, deadline: Deadline, period: u64) -> Result<()> {
        if period != 0 && period < MIN_PERIOD {
            return Err(Error::Invalid);
        }
        let old = {
            let mut state = self.state.lock();
            state.setting += 1;
            state.deadline = deadline;
            state.period = period;
            self.header.signals.assign(signals::SIGNALED, 0);
            let old = state.key.take();
            if deadline != FOREVER {
                let expiry = Expiry::Timer(self.this.clone(), state.setting);
                state.key = Some(timerq::add(deadline, expiry));
            }
            old
        };
        if let Some(old) = old {
            timerq::remove(old);
        }
        Ok(())
    }

    /// Stops the timer; SIGNALED stays as it is.
    pub fn cancel(&self) {
        let old = {
            let mut state = self.state.lock();
            state.setting += 1;
            state.key.take()
        };
        if let Some(old) = old {
            timerq::remove(old);
        }
    }

    /// Called by the timer interrupt.
    pub fn expired(&self, setting: u64) {
        {
            let mut state = self.state.lock();
            if state.setting != setting {
                return;
            }
            state.key = None;
            if let Some(missed) = time::now()
                .saturating_sub(state.deadline)
                .checked_div(state.period)
            {
                // Periodic: stay in phase and skip what was missed.
                let next = (missed + 1).saturating_mul(state.period);
                state.deadline = state.deadline.saturating_add(next);
                let expiry = Expiry::Timer(self.this.clone(), setting);
                state.key = Some(timerq::add(state.deadline, expiry));
            }
            self.header.signals.assign(0, signals::SIGNALED);
        }
        self.header.signals.notify();
    }
}
