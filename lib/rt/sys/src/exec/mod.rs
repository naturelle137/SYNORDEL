//! Single-threaded executor. Each thread has at most one; it waits on one
//! port for signals, wake-ups from other threads and the next timer.
//!
//! Futures and tasks need not be `Send`. Wakers may be used from any thread.

mod combine;
mod set;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::{Rc, Weak};
use alloc::sync::Arc;
use alloc::task::Wake;
use core::cell::RefCell;
use core::fmt;
use core::future::Future;
use core::pin::{Pin, pin};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::task::{Context, Poll, Waker};

use synordel_abi::{Error, FOREVER, Packet, PacketKind, RawHandle, Result};

pub use combine::{Either, Either3, join, join_all, join3, select, select3, yield_now};
pub use set::TaskSet;

use crate::lock::Lock;
use crate::object::Port;
use crate::{local, raw};

/// Receiver of a watched signal. Called by the executor between tasks, so it
/// may wake tasks but must not run for long.
pub trait Source {
    fn ready(self: Rc<Self>, signals: u32);
}

/// Identifies a timer so that it can be removed.
pub(crate) type TimerKey = (u64, u64);

type LocalTask = Pin<Box<dyn Future<Output = ()>>>;

/// Task id of the future given to [`block_on`].
const MAIN: u64 = 0;

/// Part of the executor that wakers of any thread may touch.
struct Shared {
    port: Port,
    ready: Lock<VecDeque<u64>>,
    /// Set while the executor waits or is about to; whoever clears it has to
    /// queue a packet.
    sleeping: AtomicBool,
}

impl Shared {
    fn schedule(&self, task: u64) {
        self.ready.lock().push_back(task);
        if self.sleeping.swap(false, Ordering::SeqCst) {
            // Fails only if the executor is gone, and then nobody waits.
            let _ = self.port.queue(0, [0; 2]);
        }
    }
}

struct TaskWaker {
    task: u64,
    /// Already in the ready queue.
    queued: AtomicBool,
    shared: Arc<Shared>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            self.shared.schedule(self.task);
        }
    }
}

struct Task {
    /// Taken out while it is polled.
    future: Option<LocalTask>,
    waker: Arc<TaskWaker>,
}

pub(crate) struct Executor {
    shared: Arc<Shared>,
    tasks: RefCell<BTreeMap<u64, Task>>,
    sources: RefCell<BTreeMap<u64, Weak<dyn Source>>>,
    timers: RefCell<BTreeMap<TimerKey, Waker>>,
}

/// Ids of tasks, watches and timers are never reused, in no executor, so a
/// late packet or wake-up cannot hit the wrong one.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Executor {
    fn new() -> Result<Executor> {
        Ok(Executor {
            shared: Arc::new(Shared {
                port: Port::create()?,
                ready: Lock::default(),
                sleeping: AtomicBool::new(false),
            }),
            tasks: RefCell::default(),
            sources: RefCell::default(),
            timers: RefCell::default(),
        })
    }

    fn task_waker(&self, task: u64) -> Arc<TaskWaker> {
        // Counts as queued: the first poll is scheduled by the caller.
        Arc::new(TaskWaker {
            task,
            queued: AtomicBool::new(true),
            shared: self.shared.clone(),
        })
    }

    fn run<F: Future>(&self, mut main: Pin<&mut F>) -> F::Output {
        let main_waker = self.task_waker(MAIN);
        let waker = Waker::from(main_waker.clone());
        let mut context = Context::from_waker(&waker);
        self.shared.schedule(MAIN);
        // Tasks woken while a batch runs wait for the next one, so a task
        // that keeps waking itself cannot starve signals and timers.
        let mut batch = VecDeque::new();
        loop {
            core::mem::swap(&mut *self.shared.ready.lock(), &mut batch);
            for task in batch.drain(..) {
                if task != MAIN {
                    self.poll_task(task);
                } else {
                    main_waker.queued.store(false, Ordering::Release);
                    if let Poll::Ready(output) = main.as_mut().poll(&mut context) {
                        return output;
                    }
                }
            }
            let next_timer = self.fire_timers();
            self.wait(next_timer);
        }
    }

    fn poll_task(&self, id: u64) {
        let (mut future, waker) = {
            let mut tasks = self.tasks.borrow_mut();
            // Finished or cancelled tasks may still be in the queue.
            let Some(task) = tasks.get_mut(&id) else {
                return;
            };
            let Some(future) = task.future.take() else {
                return;
            };
            (future, task.waker.clone())
        };
        waker.queued.store(false, Ordering::Release);
        let waker = Waker::from(waker);
        let poll = future.as_mut().poll(&mut Context::from_waker(&waker));
        let mut tasks = self.tasks.borrow_mut();
        let finished = match (poll, tasks.get_mut(&id)) {
            (Poll::Pending, Some(task)) => {
                task.future = Some(future);
                return;
            }
            // Done, or cancelled itself.
            (_, _) => tasks.remove(&id),
        };
        drop(tasks);
        // Destructors may spawn or cancel, so nothing is borrowed here.
        drop(finished);
        drop(future);
    }

    /// Wakes the owners of expired timers; returns the next deadline.
    fn fire_timers(&self) -> u64 {
        let mut timers = self.timers.borrow_mut();
        if timers.is_empty() {
            return FOREVER;
        }
        let now = crate::time::Instant::now().0;
        while let Some(entry) = timers.first_entry() {
            let deadline = entry.key().0;
            if deadline > now {
                return deadline;
            }
            entry.remove().wake();
        }
        FOREVER
    }

    /// Collects signals. Sleeps until `deadline` if no task is ready.
    fn wait(&self, deadline: u64) {
        self.shared.sleeping.store(true, Ordering::SeqCst);
        let idle = self.shared.ready.lock().is_empty();
        let deadline = if idle { deadline } else { 0 };
        let mut packets = [Packet::default(); 32];
        let count = match self.shared.port.wait(&mut packets, deadline) {
            Ok(count) => count,
            Err(Error::TimedOut | Error::Empty) => 0,
            Err(error) => panic!("executor port failed: {error:?}"),
        };
        self.shared.sleeping.store(false, Ordering::SeqCst);
        for packet in &packets[..count] {
            if packet.kind != PacketKind::Signal as u32 {
                continue;
            }
            let source = self.sources.borrow_mut().remove(&packet.key);
            if let Some(source) = source.and_then(|source| source.upgrade()) {
                source.ready(packet.signals);
            }
        }
    }

    fn drop_tasks(&self) {
        loop {
            let task = self.tasks.borrow_mut().pop_first();
            if task.is_none() {
                return;
            }
        }
    }
}

/// Runs `future` to completion together with everything it spawns. Tasks
/// still running at the end are dropped.
///
/// # Panics
/// If the thread already runs an executor or the kernel has no port left.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let executor = match Executor::new() {
        Ok(executor) => Rc::new(executor),
        Err(error) => panic!("no port for the executor: {error:?}"),
    };
    let previous = local::set_executor(Some(executor.clone()));
    assert!(previous.is_none(), "block_on inside of an executor");

    /// Also cleans up if a host test panics, so that later tests on the
    /// thread find it unused.
    struct Reset(Rc<Executor>);
    impl Drop for Reset {
        fn drop(&mut self) {
            self.0.drop_tasks();
            local::set_executor(None);
        }
    }
    let _reset = Reset(executor.clone());
    // Declared after `_reset`, so it is dropped while the executor is still
    // installed.
    let future = pin!(future);
    executor.run(future)
}

fn current() -> Rc<Executor> {
    match local::executor() {
        Some(executor) => executor,
        None => panic!("this future only works inside of an executor"),
    }
}

/// True inside of [`block_on`].
pub fn is_running() -> bool {
    local::executor().is_some()
}

/// Reports to `source` once when one of `signals` is set on `object`. Returns
/// a key for [`unwatch`].
///
/// # Panics
/// Outside of an executor.
pub fn watch(object: RawHandle, signals: u32, source: Weak<dyn Source>) -> Result<u64> {
    let executor = current();
    let key = next_id();
    raw::object_watch(executor.shared.port.raw(), object, key, signals)?;
    executor.sources.borrow_mut().insert(key, source);
    Ok(key)
}

/// Ends a watch that has not reported yet; does nothing otherwise. Must run
/// before the object's handle is closed.
pub fn unwatch(object: RawHandle, key: u64) {
    if let Some(executor) = local::executor()
        && executor.sources.borrow_mut().remove(&key).is_some()
    {
        let _ = raw::object_unwatch(executor.shared.port.raw(), object, key);
    }
}

/// True while `key` belongs to the running executor and has not reported.
pub fn is_watching(key: u64) -> bool {
    local::executor().is_some_and(|executor| executor.sources.borrow().contains_key(&key))
}

pub(crate) fn add_timer(deadline: u64, waker: Waker) -> TimerKey {
    let key = (deadline, next_id());
    current().timers.borrow_mut().insert(key, waker);
    key
}

pub(crate) fn remove_timer(key: TimerKey) {
    if let Some(executor) = local::executor() {
        let waker = executor.timers.borrow_mut().remove(&key);
        drop(waker);
    }
}

/// The task was cancelled before it finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("task was cancelled")
    }
}

impl core::error::Error for Cancelled {}

enum Outcome<T> {
    Running,
    Done(core::result::Result<T, Cancelled>),
    Taken,
}

struct JoinState<T> {
    outcome: RefCell<Outcome<T>>,
    waker: RefCell<Option<Waker>>,
}

/// Lives inside the task; reports the cancellation if it is dropped early.
struct Completion<T>(Rc<JoinState<T>>);

impl<T> Completion<T> {
    fn finish(&self, result: core::result::Result<T, Cancelled>) {
        self.0.outcome.replace(Outcome::Done(result));
        if let Some(waker) = self.0.waker.take() {
            waker.wake();
        }
    }
}

impl<T> Drop for Completion<T> {
    fn drop(&mut self) {
        let running = matches!(*self.0.outcome.borrow(), Outcome::Running);
        if running {
            self.finish(Err(Cancelled));
        }
    }
}

/// Result of [`spawn`]. Await it for the task's output; dropping it lets the
/// task run on.
pub struct JoinHandle<T> {
    task: u64,
    state: Rc<JoinState<T>>,
}

impl<T> JoinHandle<T> {
    /// Drops the task's future, at once or, for the calling task, when it
    /// next waits.
    pub fn cancel(&self) {
        if let Some(executor) = local::executor() {
            let task = executor.tasks.borrow_mut().remove(&self.task);
            drop(task);
        }
    }

    pub fn is_finished(&self) -> bool {
        !matches!(*self.state.outcome.borrow(), Outcome::Running)
    }

    /// Cancels the task when the returned guard is dropped.
    pub fn cancel_on_drop(self) -> CancelOnDrop<T> {
        CancelOnDrop(self)
    }
}

impl<T> fmt::Debug for JoinHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JoinHandle({})", self.task)
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = core::result::Result<T, Cancelled>;

    /// # Panics
    /// If polled again after completion.
    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut outcome = self.state.outcome.borrow_mut();
        if matches!(*outcome, Outcome::Running) {
            self.state.waker.replace(Some(context.waker().clone()));
            return Poll::Pending;
        }
        match core::mem::replace(&mut *outcome, Outcome::Taken) {
            Outcome::Done(result) => Poll::Ready(result),
            _ => panic!("task result was already taken"),
        }
    }
}

/// See [`JoinHandle::cancel_on_drop`].
#[derive(Debug)]
pub struct CancelOnDrop<T>(JoinHandle<T>);

impl<T> Drop for CancelOnDrop<T> {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Runs `future` concurrently with the current task on the same thread.
///
/// # Panics
/// Outside of an executor.
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
{
    let executor = current();
    let state = Rc::new(JoinState {
        outcome: RefCell::new(Outcome::Running),
        waker: RefCell::new(None),
    });
    let completion = Completion(state.clone());
    let task = next_id();
    let waker = executor.task_waker(task);
    let future: LocalTask = Box::pin(async move {
        let output = future.await;
        completion.finish(Ok(output));
    });
    executor.tasks.borrow_mut().insert(
        task,
        Task {
            future: Some(future),
            waker,
        },
    );
    executor.shared.schedule(task);
    JoinHandle { task, state }
}
