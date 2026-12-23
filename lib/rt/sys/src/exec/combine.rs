//! Waiting for several futures without spawning tasks.

use alloc::vec::Vec;
use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::Poll;

/// Which of two futures finished first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Either<A, B> {
    First(A),
    Second(B),
}

/// Which of three futures finished first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Either3<A, B, C> {
    First(A),
    Second(B),
    Third(C),
}

/// Waits for the first of two futures and drops the other. If both are ready
/// the first one wins, so put what must not be starved in front.
pub async fn select<A: Future, B: Future>(first: A, second: B) -> Either<A::Output, B::Output> {
    let mut first = pin!(first);
    let mut second = pin!(second);
    poll_fn(|context| {
        if let Poll::Ready(output) = first.as_mut().poll(context) {
            return Poll::Ready(Either::First(output));
        }
        second.as_mut().poll(context).map(Either::Second)
    })
    .await
}

/// [`select`] for three futures.
pub async fn select3<A: Future, B: Future, C: Future>(
    first: A,
    second: B,
    third: C,
) -> Either3<A::Output, B::Output, C::Output> {
    match select(first, select(second, third)).await {
        Either::First(output) => Either3::First(output),
        Either::Second(Either::First(output)) => Either3::Second(output),
        Either::Second(Either::Second(output)) => Either3::Third(output),
    }
}

/// A future or its output.
enum Slot<F: Future> {
    Running(F),
    Done(F::Output),
    Taken,
}

impl<F: Future> Slot<F> {
    /// True once the output is there.
    fn advance(self: Pin<&mut Self>, context: &mut core::task::Context<'_>) -> bool {
        // SAFETY: a running future is only accessed through the pin and
        // dropped in place by the assignment, never moved.
        unsafe {
            let slot = self.get_unchecked_mut();
            if let Slot::Running(future) = slot
                && let Poll::Ready(output) = Pin::new_unchecked(future).poll(context)
            {
                *slot = Slot::Done(output);
            }
            matches!(slot, Slot::Done(_))
        }
    }

    fn take(self: Pin<&mut Self>) -> Option<F::Output> {
        // SAFETY: only an output, which is not pinned, is moved out.
        let slot = unsafe { self.get_unchecked_mut() };
        if !matches!(slot, Slot::Done(_)) {
            return None;
        }
        match core::mem::replace(slot, Slot::Taken) {
            Slot::Done(output) => Some(output),
            _ => None,
        }
    }
}

/// Runs both futures to completion.
pub async fn join<A: Future, B: Future>(first: A, second: B) -> (A::Output, B::Output) {
    let mut first = pin!(Slot::Running(first));
    let mut second = pin!(Slot::Running(second));
    poll_fn(|context| {
        let ready = [
            first.as_mut().advance(context),
            second.as_mut().advance(context),
        ];
        if ready != [true, true] {
            return Poll::Pending;
        }
        match (first.as_mut().take(), second.as_mut().take()) {
            (Some(first), Some(second)) => Poll::Ready((first, second)),
            _ => Poll::Pending,
        }
    })
    .await
}

/// Runs three futures to completion.
pub async fn join3<A: Future, B: Future, C: Future>(
    first: A,
    second: B,
    third: C,
) -> (A::Output, B::Output, C::Output) {
    let (first, (second, third)) = join(first, join(second, third)).await;
    (first, second, third)
}

/// Runs all futures to completion; outputs in the order of the input.
pub async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut set = super::TaskSet::new();
    let mut outputs = Vec::new();
    for (index, future) in futures.into_iter().enumerate() {
        outputs.push(None);
        set.push(async move { (index, future.await) });
    }
    while let Some((index, output)) = set.next().await {
        outputs[index] = Some(output);
    }
    outputs.into_iter().flatten().collect()
}

/// Lets other ready tasks run first.
pub async fn yield_now() {
    let mut yielded = false;
    poll_fn(|context| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        context.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}
