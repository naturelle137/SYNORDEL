//! Executor, tasks and synchronisation on the emulated kernel.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use synordel_sys::exec::{Cancelled, Either, block_on, join, join_all, select, spawn, yield_now};
use synordel_sys::sync::{Mutex, Notify, TrySendError, channel, oneshot};
use synordel_sys::time::{Elapsed, Instant, Interval, sleep, timeout};
use synordel_sys::{Event, Timer, thread};

const MS: Duration = Duration::from_millis(1);

#[test]
fn tasks_interleave_and_return_values() {
    let order = Rc::new(RefCell::new(Vec::new()));
    let task = |name: &'static str| {
        let order = order.clone();
        async move {
            for step in 0..2 {
                order.borrow_mut().push((name, step));
                yield_now().await;
            }
            name.len()
        }
    };
    let result = block_on(async {
        let first = spawn(task("a"));
        let second = spawn(task("bb"));
        (first.await, second.await)
    });
    assert_eq!(result, (Ok(1), Ok(2)));
    assert_eq!(*order.borrow(), [("a", 0), ("bb", 0), ("a", 1), ("bb", 1)]);
}

#[test]
fn timers_fire_in_order_and_never_early() {
    let start = Instant::now();
    let order = Rc::new(RefCell::new(Vec::new()));
    block_on(join_all([30, 10, 20].map(|delay| {
        let order = order.clone();
        async move {
            sleep(MS * delay).await;
            assert!(start.elapsed() >= MS * delay);
            order.borrow_mut().push(delay);
        }
    })));
    assert_eq!(*order.borrow(), [10, 20, 30]);
}

#[test]
fn interval_skips_missed_ticks() {
    block_on(async {
        let mut interval = Interval::new(MS * 10);
        let first = interval.tick().await;
        sleep(MS * 35).await;
        let late = Instant::now();
        let second = interval.tick().await;
        let third = interval.tick().await;
        // The second one was due during the sleep, the third one skips what
        // was missed but stays on the grid.
        assert!(second > first && second < late);
        assert!(third > late);
        for distance in [second - first, third - second] {
            assert_eq!(distance.as_nanos() % (MS * 10).as_nanos(), 0);
        }
    });
}

#[test]
fn cancellation_drops_the_future_and_reports() {
    struct SetOnDrop(Rc<Cell<bool>>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }
    let dropped = Rc::new(Cell::new(false));
    block_on(async {
        let guard = SetOnDrop(dropped.clone());
        let task = spawn(async move {
            let _guard = guard;
            core::future::pending::<()>().await;
        });
        yield_now().await;
        assert!(!dropped.get());
        task.cancel();
        assert!(dropped.get());
        assert_eq!(task.await, Err(Cancelled));
    });
}

#[test]
fn block_on_drops_remaining_tasks() {
    let token = Rc::new(());
    let inner = token.clone();
    block_on(async {
        spawn(async move {
            let _inner = inner;
            sleep(Duration::from_secs(1000)).await;
        });
        yield_now().await;
    });
    assert_eq!(Rc::strong_count(&token), 1);
}

#[test]
fn timeout_and_select_drop_the_loser() {
    block_on(async {
        assert_eq!(
            timeout(MS * 5, core::future::pending::<()>()).await,
            Err(Elapsed)
        );
        assert_eq!(timeout(Duration::from_secs(60), async { 7 }).await, Ok(7));
        let event = Event::create().unwrap();
        assert!(matches!(
            select(event.wait(), sleep(MS)).await,
            Either::Second(())
        ));
        // The abandoned wait must not disturb a new one.
        event.set().unwrap();
        event.wait().await.unwrap();
    });
}

#[test]
fn kernel_objects_wake_tasks() {
    block_on(async {
        let event = Event::create().unwrap();
        let ((), ()) = join(async { event.wait().await.unwrap() }, async {
            sleep(MS).await;
            event.set().unwrap();
        })
        .await;

        let timer = Timer::create().unwrap();
        timer.set(Instant::now().0 + 2_000_000, 0).unwrap();
        timer.wait().await.unwrap();
    });
}

#[test]
fn other_threads_wake_the_executor() {
    let (sender, mut receiver) = channel::<u32>(4);
    let producer = thread::spawn("producer", move || {
        block_on(async {
            for value in 0..1000 {
                sender.send(value).await.unwrap();
            }
        });
        "done"
    })
    .unwrap();
    let sum = block_on(async {
        let mut sum = 0;
        while let Some(value) = receiver.receive().await {
            sum += value;
        }
        assert_eq!(producer.join().await, Ok("done"));
        sum
    });
    assert_eq!(sum, 499_500);
}

#[test]
fn compute_leaves_the_executor_responsive() {
    block_on(async {
        let ticks = Cell::new(0);
        let work = thread::compute("work", || {
            std::thread::sleep(Duration::from_millis(100));
            42
        });
        let ticking = async {
            loop {
                sleep(MS).await;
                ticks.set(ticks.get() + 1);
            }
        };
        assert!(matches!(select(work, ticking).await, Either::First(Ok(42))));
        assert!(ticks.get() > 0);
    });
}

#[test]
fn bounded_queue_applies_backpressure() {
    let (sender, mut receiver) = channel(2);
    assert_eq!(sender.try_send(1), Ok(()));
    assert_eq!(sender.try_send(2), Ok(()));
    assert_eq!(sender.try_send(3), Err(TrySendError::Full(3)));
    block_on(async {
        let sent = Cell::new(false);
        join(
            async {
                sender.send(3).await.unwrap();
                sent.set(true);
            },
            async {
                yield_now().await;
                assert!(!sent.get());
                assert_eq!(receiver.receive().await, Some(1));
            },
        )
        .await;
        assert!(sent.get());
        drop(sender);
        assert_eq!(receiver.receive().await, Some(2));
        assert_eq!(receiver.receive().await, Some(3));
        assert_eq!(receiver.receive().await, None);
    });
    let (sender, receiver) = channel(1);
    drop(receiver);
    assert_eq!(sender.try_send(1), Err(TrySendError::Closed(1)));
}

#[test]
fn oneshot_reports_a_lost_sender() {
    block_on(async {
        let (sender, receiver) = oneshot::<u32>();
        let task = spawn(receiver);
        yield_now().await;
        drop(sender);
        assert_eq!(task.await, Ok(None));
        let (sender, receiver) = oneshot();
        sender.send(5).unwrap();
        assert_eq!(receiver.await, Some(5));
        let (sender, receiver) = oneshot();
        drop(receiver);
        assert_eq!(sender.send(6), Err(6));
    });
}

#[test]
fn notification_is_not_lost_with_its_waiter() {
    block_on(async {
        let notify = Notify::new();
        notify.notify_one();
        notify.notified().await;

        let mut first = Box::pin(notify.notified());
        let mut second = Box::pin(notify.notified());
        assert!(futures_pending(first.as_mut()).await);
        assert!(futures_pending(second.as_mut()).await);
        notify.notify_one();
        // The first one was chosen but gives up: the second one gets it.
        drop(first);
        second.await;
    });
}

async fn futures_pending<F: Future>(mut future: core::pin::Pin<&mut F>) -> bool {
    core::future::poll_fn(|context| {
        core::task::Poll::Ready(future.as_mut().poll(context).is_pending())
    })
    .await
}

#[test]
fn mutex_holds_across_awaits() {
    let mutex = Mutex::new(0);
    block_on(join_all((0..10).map(|_| async {
        let mut guard = mutex.lock().await;
        let value = *guard;
        yield_now().await;
        *guard = value + 1;
    })));
    assert_eq!(mutex.into_inner(), 10);
}

#[test]
fn lock_excludes_threads() {
    let lock = std::sync::Arc::new(synordel_sys::lock::Lock::new(0u64));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let lock = lock.clone();
            thread::spawn("adder", move || {
                for _ in 0..10_000 {
                    *lock.lock() += 1;
                }
            })
            .unwrap()
        })
        .collect();
    for thread in threads {
        thread.join_blocking().unwrap();
    }
    assert_eq!(*lock.lock(), 40_000);
}

#[test]
#[should_panic(expected = "only works inside of an executor")]
fn using_a_timer_without_executor_panics() {
    let mut sleep = core::pin::pin!(sleep(MS));
    let waker = core::task::Waker::noop();
    let _ = sleep
        .as_mut()
        .poll(&mut core::task::Context::from_waker(waker));
}
