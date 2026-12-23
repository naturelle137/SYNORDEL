//! Kernel log: a ring in memory, copied to the first serial port.
//!
//! A line takes about a millisecond on the port. The kernel's own lines are
//! sent at once by whoever writes them, because the next thing may be the end
//! of the machine. Lines of components are sent by a thread, so that logging
//! does not slow them down.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::{cpu, time};
use crate::sync::SpinLock;

/// Power of two.
const SIZE: usize = 256 * 1024;
/// Longest line; the rest is cut off.
pub const LINE_LIMIT: usize = 1024;

struct Ring {
    bytes: [u8; SIZE],
    /// Bytes ever written; the position in the ring follows from it.
    written: u64,
}

static RING: SpinLock<Ring> = SpinLock::new(Ring {
    bytes: [0; SIZE],
    written: 0,
});

/// Writes one line, prefixed with the time and `core`.
#[macro_export]
macro_rules! log {
    ($($argument:tt)*) => {
        $crate::log::line("core", format_args!($($argument)*))
    };
}

/// Text on the stack; what does not fit is dropped.
pub struct Buffer<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Buffer<N> {
    pub const fn new() -> Self {
        Buffer {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl<const N: usize> Write for Buffer<N> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let count = text.floor_char_boundary(N - self.len);
        self.bytes[self.len..self.len + count].copy_from_slice(&text.as_bytes()[..count]);
        self.len += count;
        Ok(())
    }
}

impl Ring {
    fn push(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.bytes[self.written as usize % SIZE] = *byte;
            self.written += 1;
        }
    }

    fn oldest(&self) -> u64 {
        self.written.saturating_sub(SIZE as u64)
    }

    fn copy(&self, from: u64, out: &mut [u8]) -> usize {
        let count = (self.written.saturating_sub(from) as usize).min(out.len());
        for (i, byte) in out[..count].iter_mut().enumerate() {
            *byte = self.bytes[(from as usize + i) % SIZE];
        }
        count
    }
}

pub fn line(source: &str, text: fmt::Arguments<'_>) {
    let mut buffer = Buffer::<512>::new();
    let _ = buffer.write_fmt(text);
    raw_line(source, buffer.as_bytes());
}

fn raw_line(source: &str, text: &[u8]) {
    append(source, text);
    serial::drain();
}

/// Writes one line of a component. Control characters become spaces, so that
/// no domain can forge the lines of another.
pub fn component_line(source: &str, text: &[u8]) {
    append(source, text);
    writer::wake();
}

fn append(source: &str, text: &[u8]) {
    let now = time::now();
    let mut prefix = Buffer::<64>::new();
    let _ = write!(
        prefix,
        "[{:5}.{:06}] {source}: ",
        now / 1_000_000_000,
        now / 1000 % 1_000_000
    );
    {
        let mut ring = RING.lock();
        ring.push(prefix.as_bytes());
        for byte in &text[..text.len().min(LINE_LIMIT)] {
            let byte = if *byte < 0x20 || *byte == 0x7f {
                b' '
            } else {
                *byte
            };
            ring.push(&[byte]);
        }
        ring.push(b"\n");
    }
}

/// Copies log bytes from an absolute position. `Err` contains the oldest
/// position still available when `from` was overwritten.
pub fn read(from: u64, out: &mut [u8]) -> Result<usize, u64> {
    let ring = RING.lock();
    if from < ring.oldest() {
        Err(ring.oldest())
    } else {
        Ok(ring.copy(from, out))
    }
}

/// The thread that sends the lines of components.
pub mod writer {
    use alloc::sync::Arc;

    use synordel_abi::{Class, FOREVER, Result};

    use super::serial;
    use crate::sched::budget::Effective;
    use crate::sched::wait::{WaitToken, Wake};
    use crate::sched::{self, Thread};
    use crate::sync::{Once, SpinLock};

    /// Pause while the kernel sends lines of its own.
    const PAUSE_NS: u64 = 1_000_000;

    static THREAD: Once<Arc<Thread>> = Once::new();
    /// Set while the thread sleeps, or is about to.
    static SLEEPING: SpinLock<Option<WaitToken>> = SpinLock::new(None);

    pub fn start() -> Result<()> {
        let level = Effective::level(Class::Normal, 8);
        let thread = Thread::new_kernel("log", level, run, 0)?;
        sched::start(THREAD.set(thread).clone());
        Ok(())
    }

    pub fn wake() {
        let Some(thread) = THREAD.get() else {
            return serial::drain();
        };
        let token = SLEEPING.lock().take();
        if let Some(token) = token {
            thread.wake(token, Wake::Signaled);
        }
    }

    fn run(_: usize) {
        let me = sched::current();
        loop {
            serial::drain();
            let token = me.arm();
            *SLEEPING.lock() = Some(token);
            // A line that was added before that has nobody woken.
            let deadline = if serial::is_behind() {
                crate::arch::time::now() + PAUSE_NS
            } else {
                FOREVER
            };
            me.wait(token, deadline);
        }
    }
}

/// First serial port, 115200 8N1.
pub mod serial {
    use super::*;

    const PORT: u16 = 0x3f8;
    const FIFO: usize = 16;

    static PRESENT: AtomicBool = AtomicBool::new(false);
    static SENT: AtomicU64 = AtomicU64::new(0);
    /// Somebody is copying from the ring. Not a lock: whoever finds it set
    /// leaves the work to that thread, so interrupts stay on meanwhile.
    static DRAINING: AtomicBool = AtomicBool::new(false);

    pub fn init() {
        // SAFETY: the standard port; a missing one is detected and not used.
        unsafe {
            cpu::outb(PORT + 7, 0x5a);
            if cpu::inb(PORT + 7) != 0x5a {
                return;
            }
            cpu::outb(PORT + 1, 0); // no interrupts
            cpu::outb(PORT + 3, 0x80); // divisor
            cpu::outb(PORT, 1);
            cpu::outb(PORT + 1, 0);
            cpu::outb(PORT + 3, 0x03);
            cpu::outb(PORT + 2, 0x07); // enable and clear the queues
            cpu::outb(PORT + 4, 0x03);
        }
        PRESENT.store(true, Ordering::Relaxed);
    }

    /// Sends up to one queue length.
    fn send(bytes: &[u8]) {
        debug_assert!(bytes.len() <= FIFO);
        // SAFETY: `init` has found the port.
        unsafe {
            // Bounded: a port that never gets ready loses text, not time.
            let mut patience = 100_000;
            while cpu::inb(PORT + 5) & 0x20 == 0 && patience > 0 {
                cpu::pause();
                patience -= 1;
            }
            // One instruction, so that a virtual machine leaves only once.
            core::arch::asm!("rep outsb", in("dx") PORT,
                inout("rsi") bytes.as_ptr() => _, inout("rcx") bytes.len() => _,
                options(nostack, readonly, preserves_flags));
        }
    }

    /// Next bytes to send, with line ends as a terminal expects them.
    fn next(out: &mut [u8; FIFO]) -> usize {
        let ring = RING.lock();
        let mut from = SENT.load(Ordering::Relaxed).max(ring.oldest());
        let mut count = 0;
        while count < FIFO - 1 && from < ring.written {
            let byte = ring.bytes[from as usize % SIZE];
            if byte == b'\n' {
                out[count] = b'\r';
                count += 1;
            }
            out[count] = byte;
            count += 1;
            from += 1;
        }
        SENT.store(from, Ordering::Relaxed);
        count
    }

    pub fn is_behind() -> bool {
        PRESENT.load(Ordering::Relaxed) && SENT.load(Ordering::Relaxed) < RING.lock().written
    }

    /// Sends what is new, unless somebody else is at it already.
    pub fn drain() {
        if !PRESENT.load(Ordering::Relaxed) {
            return;
        }
        while is_behind() && !DRAINING.swap(true, Ordering::Acquire) {
            send_rest();
            DRAINING.store(false, Ordering::Release);
        }
    }

    fn send_rest() {
        let mut chunk = [0; FIFO];
        loop {
            match next(&mut chunk) {
                0 => return,
                count => send(&chunk[..count]),
            }
        }
    }

    /// Sends everything now, for the last lines before the machine stops.
    /// Called by threads.
    pub fn flush() {
        const PATIENCE_NS: u64 = 100_000_000;
        const PAUSE_NS: u64 = 200_000;
        if !PRESENT.load(Ordering::Relaxed) {
            return;
        }
        // Whoever is sending has a part of a line in its hands. It may need
        // this processor to finish. A slow port is no reason to interfere, two
        // senders would mix their lines; only one that makes no progress is
        // given up.
        let mut sent = SENT.load(Ordering::Relaxed);
        let mut end = time::now() + PATIENCE_NS;
        while DRAINING.swap(true, Ordering::Acquire) {
            let now = SENT.load(Ordering::Relaxed);
            if now != sent {
                sent = now;
                end = time::now() + PATIENCE_NS;
            } else if time::now() >= end {
                break;
            }
            let me = crate::sched::current();
            // Also in a thread whose domain has ended.
            let token = me.arm_uninterruptible();
            me.wait(token, time::now() + PAUSE_NS);
        }
        send_rest();
        DRAINING.store(false, Ordering::Release);
    }

    /// What was written before the kernel has failed. All other processors
    /// are stopped, and one may have held the lock.
    pub fn rescue() {
        if !PRESENT.load(Ordering::Relaxed) || RING.try_lock().is_none() {
            return;
        }
        send_rest();
    }

    /// Output that relies on nothing, for a kernel that has failed.
    pub fn emergency(bytes: &[u8]) {
        if PRESENT.load(Ordering::Relaxed) {
            for byte in bytes {
                if *byte == b'\n' {
                    send(b"\r");
                }
                send(core::slice::from_ref(byte));
            }
        }
    }
}
