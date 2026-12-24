//! Per-thread state: the running executor and a buffer for blocking calls.
//!
//! On Synordel FS points to a [`Block`] whose first word is its own address,
//! set up by [`install`] when a thread starts. No ELF TLS is involved.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::RawHandle;

use crate::exec::Executor;
use crate::raw;

/// `repr(C)` because assembler code reads the first field.
#[repr(C)]
pub(crate) struct Block {
    #[cfg(not(unix))]
    address: Cell<*const Block>,
    executor: RefCell<Option<Rc<Executor>>>,
    reply_buffer: Cell<Vec<u8>>,
}

impl Block {
    fn new() -> Block {
        Block {
            #[cfg(not(unix))]
            address: Cell::new(core::ptr::null()),
            executor: RefCell::new(None),
            reply_buffer: Cell::new(Vec::new()),
        }
    }
}

#[cfg(unix)]
std::thread_local! {
    static BLOCK: Block = Block::new();
}

/// `None` while the thread's storage is being torn down.
#[cfg(unix)]
fn with<R>(use_block: impl FnOnce(&Block) -> R) -> Option<R> {
    BLOCK.try_with(use_block).ok()
}

#[cfg(not(unix))]
fn with<R>(use_block: impl FnOnce(&Block) -> R) -> Option<R> {
    let block: *const Block;
    // SAFETY: `install` ran first on every thread, so FS:0 holds the address
    // of this thread's block, which lives until the thread ends.
    unsafe {
        core::arch::asm!(
            "mov {}, fs:[0]",
            out(reg) block,
            options(nostack, preserves_flags, readonly)
        );
        Some(use_block(&*block))
    }
}

/// Owner of the thread's block; dropped as the thread's last action.
#[cfg(not(unix))]
pub struct Installed(*mut Block);

/// Prepares the calling thread. The runtime does this before any other code.
///
/// # Safety
/// Once per thread, before anything else in this crate; the result must be
/// dropped by the same thread and after everything else.
#[cfg(not(unix))]
pub unsafe fn install() -> Installed {
    use alloc::boxed::Box;
    let block = Box::into_raw(Box::new(Block::new()));
    // SAFETY: just allocated; the block stays valid until `Installed` drops.
    unsafe {
        (*block).address.set(block);
        if raw::thread_set_tls(block as u64).is_err() {
            raw::domain_exit(super::system::EXIT_START_FAILED);
        }
    }
    Installed(block)
}

#[cfg(not(unix))]
impl Drop for Installed {
    fn drop(&mut self) {
        // SAFETY: allocated in `install`, last use on this thread.
        drop(unsafe { alloc::boxed::Box::from_raw(self.0) });
    }
}

pub(crate) fn executor() -> Option<Rc<Executor>> {
    with(|block| block.executor.borrow().clone()).flatten()
}

pub(crate) fn set_executor(executor: Option<Rc<Executor>>) -> Option<Rc<Executor>> {
    with(|block| block.executor.replace(executor)).flatten()
}

pub(crate) fn take_reply_buffer() -> Vec<u8> {
    with(|block| block.reply_buffer.take()).unwrap_or_default()
}

pub(crate) fn return_reply_buffer(buffer: Vec<u8>) {
    with(|block| block.reply_buffer.set(buffer));
}

/// Handle to the own domain, opened once.
pub fn domain() -> RawHandle {
    static DOMAIN: AtomicU32 = AtomicU32::new(0);
    let known = RawHandle(DOMAIN.load(Ordering::Relaxed));
    if known.is_valid() {
        return known;
    }
    // Without the handle every use reports `BadHandle`.
    let Ok(opened) = raw::domain_self() else {
        return RawHandle::INVALID;
    };
    match DOMAIN.compare_exchange(0, opened.0, Ordering::Relaxed, Ordering::Relaxed) {
        Ok(_) => opened,
        Err(first) => {
            let _ = raw::handle_close(opened);
            RawHandle(first)
        }
    }
}
