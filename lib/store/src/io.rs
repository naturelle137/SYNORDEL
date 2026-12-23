//! What the engine needs from the outside: a block device, time, randomness.

use alloc::rc::Rc;
use core::future::Future;
use core::task::{Context, Poll, Waker};

/// Unit of every transfer and of all addresses in the store.
pub const BLOCK_SIZE: usize = 4096;

/// The device failed or the range is outside of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoError;

/// A block device in 4 KiB units.
///
/// Methods take `&self` because the engine has several operations in flight:
/// readers continue while a commit writes. The futures are not `Send`; one
/// store belongs to one executor. Buffers are whole blocks, at most 1 MiB; an
/// implementation splits them if its device takes less.
///
/// Durability contract: when `flush` completes, every write that completed
/// before it was called survives a power loss. Between flushes the device may
/// lose, reorder or tear writes in any way.
#[allow(
    async_fn_in_trait,
    reason = "single-threaded executors only, Send is deliberately not required"
)]
pub trait BlockIo {
    /// Number of 4 KiB blocks.
    fn blocks(&self) -> u64;
    async fn read(&self, block: u64, buf: &mut [u8]) -> Result<(), IoError>;
    async fn write(&self, block: u64, buf: &[u8]) -> Result<(), IoError>;
    async fn flush(&self) -> Result<(), IoError>;
}

impl<T: BlockIo> BlockIo for Rc<T> {
    fn blocks(&self) -> u64 {
        (**self).blocks()
    }
    async fn read(&self, block: u64, buf: &mut [u8]) -> Result<(), IoError> {
        (**self).read(block, buf).await
    }
    async fn write(&self, block: u64, buf: &[u8]) -> Result<(), IoError> {
        (**self).write(block, buf).await
    }
    async fn flush(&self) -> Result<(), IoError> {
        (**self).flush().await
    }
}

/// Clock and random source of the platform.
pub trait Environment {
    /// Nanoseconds since 1970-01-01 UTC.
    fn now(&self) -> i64;
    /// Fills `out` with unpredictable bytes; object identities come from here.
    fn random(&self, out: &mut [u8]);
}

/// Drives a future that never has to wait: a store on a device whose methods
/// complete immediately (memory, a host file) with a single caller. Returns
/// `None` if the future was not ready after all.
pub fn run_ready<F: Future>(future: F) -> Option<F::Output> {
    let mut future = core::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}
