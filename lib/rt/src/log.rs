//! Log lines of a component. They go to the kernel log, which adds time and
//! component name; without a `log` grant they vanish.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use synordel_sys::{Authority, Handle, RawHandle, raw};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

static AUTHORITY: AtomicU32 = AtomicU32::new(0);
static MAX_LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);

/// Sends log lines through `authority` from now on. Called by the runtime
/// with the grant `log`.
pub fn set_authority(authority: Authority) {
    let raw = Handle::from(authority).into_raw();
    // An earlier one stays open: another thread may be using it.
    AUTHORITY.store(raw.0, Ordering::Release);
}

/// Lines above `level` are dropped. Default: `Info`.
pub fn set_max_level(level: Level) {
    MAX_LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn is_enabled(level: Level) -> bool {
    level as u8 <= MAX_LEVEL.load(Ordering::Relaxed)
}

/// Longest line; the rest is cut off.
const LINE: usize = 512;

/// Line buffer on the stack: logging must work without memory, too.
struct Line {
    bytes: [u8; LINE],
    length: usize,
    /// Repeated at the start of every line of a multi-line message.
    prefix: usize,
}

impl Line {
    fn flush(&mut self) {
        let line = &self.bytes[..self.length];
        if self.length > self.prefix {
            let authority = RawHandle(AUTHORITY.load(Ordering::Acquire));
            if authority.is_valid() {
                let _ = raw::log_write(authority, line);
            } else {
                #[cfg(unix)]
                std::eprintln!("{}", alloc::string::String::from_utf8_lossy(line));
            }
        }
        self.length = self.prefix;
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                self.flush();
            }
            let mut end = part.len().min(LINE - self.length);
            while !part.is_char_boundary(end) {
                end -= 1;
            }
            self.bytes[self.length..self.length + end].copy_from_slice(&part.as_bytes()[..end]);
            self.length += end;
        }
        Ok(())
    }
}

/// Used by the macros [`error!`](crate::error!) to [`debug!`](crate::debug!).
pub fn write(level: Level, module: &str, message: fmt::Arguments<'_>) {
    if !is_enabled(level) {
        return;
    }
    let label = match level {
        Level::Error => "error",
        Level::Warn => "warn",
        Level::Info => "info",
        Level::Debug => "debug",
    };
    let mut line = Line {
        bytes: [0; LINE],
        length: 0,
        prefix: 0,
    };
    // Only a broken `Display` implementation can fail; its output so far is
    // still useful.
    let _ = write!(line, "{label} {module}: ");
    line.prefix = line.length;
    let _ = line.write_fmt(message);
    line.flush();
}

#[macro_export]
macro_rules! error {
    ($($argument:tt)+) => {
        $crate::log::write($crate::log::Level::Error, ::core::module_path!(), ::core::format_args!($($argument)+))
    };
}

#[macro_export]
macro_rules! warn {
    ($($argument:tt)+) => {
        $crate::log::write($crate::log::Level::Warn, ::core::module_path!(), ::core::format_args!($($argument)+))
    };
}

#[macro_export]
macro_rules! info {
    ($($argument:tt)+) => {
        $crate::log::write($crate::log::Level::Info, ::core::module_path!(), ::core::format_args!($($argument)+))
    };
}

#[macro_export]
macro_rules! debug {
    ($($argument:tt)+) => {
        $crate::log::write($crate::log::Level::Debug, ::core::module_path!(), ::core::format_args!($($argument)+))
    };
}
