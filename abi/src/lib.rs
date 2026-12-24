//! Binary interface of Synordel Core.
//!
//! Everything that crosses a protection boundary is defined here: system call
//! numbers, object types, rights, signals, error codes and the `repr(C)`
//! structures passed by pointer. No code, no allocation, no dependencies.
//!
//! Calling convention (`syscall` instruction):
//!   rax = number, arguments in rdi, rsi, rdx, r10, r8, r9
//!   returns rax = status (0 = ok, otherwise an [`Error`] code), rdx = value
//!   rcx and r11 are clobbered, everything else is preserved.
#![no_std]

pub mod boot;
pub mod bundle;
pub mod object;
pub mod syscall;

pub use object::*;
pub use syscall::Syscall;

pub const PAGE_SIZE: usize = 4096;
/// Lowest and highest (exclusive) address a component may map.
pub const USER_BASE: u64 = 0x1_0000;
pub const USER_END: u64 = 0x0000_7fff_ffff_f000;

/// Largest payload of one channel message. Bulk data travels as `Memory`.
pub const MESSAGE_MAX_BYTES: usize = 64 * 1024;
pub const MESSAGE_MAX_HANDLES: usize = 16;
/// Messages queued per channel direction before `Error::Full`.
pub const CHANNEL_QUEUE_LIMIT: usize = 1024;

/// Absolute monotonic deadline in nanoseconds; `u64::MAX` waits forever,
/// `0` polls.
pub type Deadline = u64;
pub const FOREVER: Deadline = u64::MAX;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Malformed argument (alignment, range, unknown flag).
    Invalid = 1,
    /// Handle does not exist.
    BadHandle = 2,
    /// Handle refers to an object of another type.
    WrongType = 3,
    /// Handle lacks a required right.
    Denied = 4,
    /// The capability was revoked through its lease.
    Revoked = 5,
    /// Physical memory or the domain's memory budget is exhausted.
    NoMemory = 6,
    /// Queue, handle table or something else with a limit is full.
    Full = 7,
    /// Nothing to read right now.
    Empty = 8,
    /// Output buffer too small; the required size is reported.
    TooSmall = 9,
    TimedOut = 10,
    /// The other end of the channel is gone.
    PeerClosed = 11,
    /// Object is in the wrong state for this operation.
    BadState = 12,
    /// User pointer not accessible.
    Fault = 13,
    NotFound = 14,
    Exists = 15,
    Unsupported = 16,
    /// The waited-for object was closed or the wait was cancelled.
    Cancelled = 17,
    Internal = 18,
}

impl Error {
    pub const fn from_code(code: u32) -> Option<Error> {
        Some(match code {
            1 => Error::Invalid,
            2 => Error::BadHandle,
            3 => Error::WrongType,
            4 => Error::Denied,
            5 => Error::Revoked,
            6 => Error::NoMemory,
            7 => Error::Full,
            8 => Error::Empty,
            9 => Error::TooSmall,
            10 => Error::TimedOut,
            11 => Error::PeerClosed,
            12 => Error::BadState,
            13 => Error::Fault,
            14 => Error::NotFound,
            15 => Error::Exists,
            16 => Error::Unsupported,
            17 => Error::Cancelled,
            18 => Error::Internal,
            _ => return None,
        })
    }
}

pub type Result<T> = core::result::Result<T, Error>;
