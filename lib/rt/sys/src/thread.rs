//! Threads for compute work. A thread that wants to wait for signals or
//! timers runs its own executor with [`crate::exec::block_on`].

use alloc::boxed::Box;
use core::fmt;

use synordel_abi::{Class, Profile, Result, signals};

use crate::object::{Authority, Thread};
use crate::raw;
use crate::sync::{OneshotReceiver, oneshot};

/// Enough for recursion in decoders and layout; only touched pages count.
pub const DEFAULT_STACK: usize = 256 * 1024;

/// Profile of ordinary threads.
pub const NORMAL: Profile = profile(Class::Normal);

/// Profile of `class` with medium priority on any processor.
pub const fn profile(class: Class) -> Profile {
    Profile {
        class: class as u32,
        priority: 8,
        period_ns: 0,
        budget_ns: 0,
        affinity: 0,
    }
}

/// Options for a new thread.
#[derive(Debug)]
pub struct Builder<'a> {
    name: &'a str,
    stack: usize,
    profile: Option<(Profile, Option<&'a Authority>)>,
}

impl<'a> Builder<'a> {
    pub fn new(name: &'a str) -> Builder<'a> {
        Builder {
            name,
            stack: DEFAULT_STACK,
            profile: None,
        }
    }

    pub fn stack(mut self, bytes: usize) -> Self {
        self.stack = bytes;
        self
    }

    /// Classes above `Normal` need an authority with `SCHEDULING`.
    pub fn profile(mut self, profile: Profile, authority: Option<&'a Authority>) -> Self {
        self.profile = Some((profile, authority));
        self
    }

    pub fn spawn<T, F>(self, main: F) -> Result<JoinHandle<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let (sender, result) = oneshot();
        let main = Box::new(move || {
            // Nobody listening is fine: the thread was detached.
            let _ = sender.send(main());
        });
        let thread = start(&self, main)?;
        Ok(JoinHandle { result, thread })
    }
}

/// Runs `main` on a new thread with default options.
pub fn spawn<T, F>(name: &str, main: F) -> Result<JoinHandle<T>>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    Builder::new(name).spawn(main)
}

/// Runs `work` on a new thread while the calling task waits for the result
/// and others go on.
pub async fn compute<T, F>(name: &str, work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    spawn(name, work)?.join().await
}

/// Handle to a running thread; dropping it lets the thread run on.
pub struct JoinHandle<T> {
    result: OneshotReceiver<T>,
    thread: Thread,
}

impl<T> JoinHandle<T> {
    pub fn thread(&self) -> &Thread {
        &self.thread
    }

    pub async fn join(mut self) -> Result<T> {
        match (&mut self.result).await {
            Some(result) => Ok(result),
            // A panic ends the whole component, so this is not reached on
            // Synordel; a host test sees its panic message.
            None => Err(synordel_abi::Error::Cancelled),
        }
    }

    /// Stops the calling thread until the other one has ended.
    pub fn join_blocking(mut self) -> Result<T> {
        self.thread
            .wait_blocking(signals::TERMINATED, synordel_abi::FOREVER)?;
        self.result
            .try_receive()
            .ok_or(synordel_abi::Error::Cancelled)
    }
}

impl<T> fmt::Debug for JoinHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("JoinHandle").field(&self.thread).finish()
    }
}

/// Lets other threads of the same priority run.
pub fn yield_now() {
    raw::thread_yield();
}

type Main = Box<dyn FnOnce() + Send>;

#[cfg(unix)]
fn start(builder: &Builder, main: Main) -> Result<Thread> {
    let thread = Thread::current()?;
    let own = thread.duplicate(synordel_abi::Rights::SAME)?;
    // Not joined: the emulated thread object reports the end.
    let _detached = std::thread::Builder::new()
        .name(builder.name.into())
        .stack_size(builder.stack.max(DEFAULT_STACK))
        .spawn(move || {
            /// Reports the end even if `main` panics.
            struct Ended(Thread);
            impl Drop for Ended {
                fn drop(&mut self) {
                    raw::host::calls::thread_ended(self.0.raw());
                }
            }
            let _ended = Ended(own);
            main();
        })
        .map_err(|_| synordel_abi::Error::NoMemory)?;
    Ok(thread)
}

#[cfg(not(unix))]
struct Start {
    main: Main,
    stack: u64,
    stack_len: u64,
}

#[cfg(not(unix))]
fn start(builder: &Builder, main: Main) -> Result<Thread> {
    use synordel_abi::{Error, PAGE_SIZE, RawHandle, memory_flags};

    use crate::handle::Handle;
    use crate::memory::Memory;

    let domain = crate::local::domain();
    // The lowest page is made read-only and catches an overflow.
    let len = builder
        .stack
        .checked_next_multiple_of(PAGE_SIZE)
        .and_then(|len| len.checked_add(PAGE_SIZE))
        .ok_or(Error::Invalid)? as u64;
    let memory = Memory::create(len as usize)?;
    let access = memory_flags::READ | memory_flags::WRITE;
    let base = raw::memory_map(domain, memory.raw(), 0, len, 0, access)?;
    // From here on every failure has to unmap.
    // SAFETY: the mapping was just created and nobody uses it.
    let unmap = |error| unsafe {
        let _ = raw::memory_unmap(domain, base, len);
        error
    };
    // SAFETY: nothing uses the page yet, and later only an overflow would.
    unsafe { raw::memory_protect(domain, base, PAGE_SIZE as u64, memory_flags::READ) }
        .map_err(unmap)?;
    let thread = raw::thread_create(domain, builder.name).map_err(unmap)?;
    let thread = Thread::from(Handle::from_raw(thread));
    if let Some((profile, authority)) = builder.profile {
        let authority = authority.map_or(RawHandle::INVALID, |authority| authority.raw());
        raw::thread_set_profile(thread.raw(), authority, &profile).map_err(unmap)?;
    }
    let start = Box::into_raw(Box::new(Start {
        main,
        stack: base,
        stack_len: len,
    }));
    // As after a `call`: 8 bytes below a 16-byte boundary.
    let stack_top = base + len - 8;
    let entry = thread_main as *const () as u64;
    // SAFETY: `thread_main` never returns; the stack belongs to it alone.
    let started = unsafe { raw::thread_start(thread.raw(), entry, stack_top, start as u64, 0) };
    if let Err(error) = started {
        // SAFETY: the thread does not exist, so the box is still ours.
        drop(unsafe { Box::from_raw(start) });
        return Err(unmap(error));
    }
    Ok(thread)
}

#[cfg(not(unix))]
extern "C" fn thread_main(start: *mut Start) -> ! {
    let (stack, stack_len) = {
        // SAFETY: first code of this thread; dropped at the end of the block.
        let _installed = unsafe { crate::local::install() };
        // SAFETY: `start` passed a box and gave up ownership.
        let Start {
            main,
            stack,
            stack_len,
        } = *unsafe { Box::from_raw(start) };
        main();
        (stack, stack_len)
    };
    // SAFETY: the range is this thread's stack and holds nothing alive.
    unsafe { raw::thread_exit_unmap(crate::local::domain(), stack, stack_len) }
}
