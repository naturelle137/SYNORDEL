//! Clocks and timers for tasks.

use core::future::Future;
use core::ops::{Add, Sub};
use core::pin::{Pin, pin};
use core::task::{Context, Poll};
pub use core::time::Duration;

use synordel_abi::{Clock, FOREVER};

use crate::{exec, raw};

/// Nanoseconds since boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Instant(pub u64);

impl Instant {
    pub fn now() -> Instant {
        Instant(raw::clock_get(Clock::Monotonic))
    }

    /// Time since then, zero if `self` lies in the future.
    pub fn elapsed(self) -> Duration {
        Instant::now() - self
    }
}

impl Add<Duration> for Instant {
    type Output = Instant;
    fn add(self, duration: Duration) -> Instant {
        let nanoseconds = u64::try_from(duration.as_nanos()).unwrap_or(FOREVER);
        Instant(self.0.saturating_add(nanoseconds))
    }
}

impl Sub for Instant {
    type Output = Duration;
    /// Zero if `earlier` is in fact later.
    fn sub(self, earlier: Instant) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

/// Nanoseconds since 1970-01-01 UTC, as used in contracts.
pub fn unix_time() -> i64 {
    raw::clock_get(Clock::Realtime) as i64
}

/// Future of [`sleep`] and [`sleep_until`].
#[must_use = "futures do nothing unless awaited"]
#[derive(Debug)]
pub struct Sleep {
    deadline: Instant,
    timer: Option<exec::TimerKey>,
}

pub fn sleep(duration: Duration) -> Sleep {
    sleep_until(Instant::now() + duration)
}

pub fn sleep_until(deadline: Instant) -> Sleep {
    Sleep {
        deadline,
        timer: None,
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if let Some(timer) = self.timer.take() {
            exec::remove_timer(timer);
        }
        if Instant::now() >= self.deadline {
            return Poll::Ready(());
        }
        self.timer = Some(exec::add_timer(self.deadline.0, context.waker().clone()));
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            exec::remove_timer(timer);
        }
    }
}

/// The time given to [`timeout`] is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Elapsed;

/// Drops `future` if it is not done after `duration`.
pub async fn timeout<F: Future>(duration: Duration, future: F) -> Result<F::Output, Elapsed> {
    match exec::select(pin!(future), sleep(duration)).await {
        exec::Either::First(output) => Ok(output),
        exec::Either::Second(()) => Err(Elapsed),
    }
}

/// Regular ticks without drift. Missed ticks are skipped, not caught up.
#[derive(Debug)]
pub struct Interval {
    next: Instant,
    period: Duration,
}

impl Interval {
    /// The first tick comes after one period.
    pub fn new(period: Duration) -> Interval {
        let period = period.max(Duration::from_nanos(1));
        Interval {
            next: Instant::now() + period,
            period,
        }
    }

    /// Waits for the next tick and returns the time it was due.
    pub async fn tick(&mut self) -> Instant {
        sleep_until(self.next).await;
        let due = self.next;
        let period = self.period.as_nanos() as u64;
        let missed = due.elapsed().as_nanos() as u64 / period;
        self.next = Instant(due.0.saturating_add(period.saturating_mul(missed + 1)));
        due
    }
}

/// Stops the thread; for threads without an executor.
pub fn sleep_blocking(duration: Duration) {
    raw::sleep((Instant::now() + duration).0);
}
