//! Start and end of a component.

use core::fmt::Debug;
use core::future::Future;

use synordel_sys::system::{EXIT_PANIC, EXIT_START_FAILED};
use synordel_sys::{Channel, exec, raw};

use crate::startup::Environment;

/// Results a component's main function may have. An error is logged and
/// becomes exit code 1.
pub trait Termination {
    fn exit_code(self) -> i32;
}

impl Termination for () {
    fn exit_code(self) -> i32 {
        0
    }
}

impl<T: Termination, E: Debug> Termination for core::result::Result<T, E> {
    fn exit_code(self) -> i32 {
        match self {
            Ok(value) => value.exit_code(),
            Err(error) => {
                crate::error!("ended with {error:?}");
                1
            }
        }
    }
}

/// Runs a component from its startup channel to its exit code.
pub fn run<S, F, R>(startup: Channel, main: F) -> i32
where
    S: Environment,
    F: FnOnce(S) -> R,
    R: Future<Output: Termination>,
{
    exec::block_on(async {
        let environment = match startup.receive().await {
            Ok(message) => S::from_message(message),
            Err(_) => Err("the startup channel is empty"),
        };
        drop(startup);
        match environment {
            Ok(environment) => main(environment).await.exit_code(),
            Err(error) => {
                crate::error!("cannot start: {error}");
                EXIT_START_FAILED
            }
        }
    })
}

/// Called by [`component_main!`](crate::component_main!) on the first stack
/// of the domain.
///
/// # Safety
/// Only as the first code of the domain.
#[cfg(not(unix))]
pub unsafe fn start<S, F, R>(startup: u32, main: F) -> !
where
    S: Environment,
    F: FnOnce(S) -> R,
    R: Future<Output: Termination>,
{
    // SAFETY: first code of the domain, and the block is never dropped.
    core::mem::forget(unsafe { synordel_sys::local::install() });
    let startup = synordel_sys::Handle::from_raw(synordel_sys::RawHandle(startup)).into();
    exit(run(startup, main))
}

/// Ends the component at once. Destructors do not run; the kernel releases
/// everything.
pub fn exit(code: i32) -> ! {
    raw::domain_exit(code)
}

#[cfg(not(unix))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    use core::sync::atomic::{AtomicBool, Ordering};
    static PANICKED: AtomicBool = AtomicBool::new(false);
    // Formatting the message may panic itself.
    if !PANICKED.swap(true, Ordering::Relaxed) {
        crate::error!("{info}");
    }
    exit(EXIT_PANIC)
}

/// Shown when a component program is started on the host by mistake.
#[cfg(unix)]
pub fn refuse_host() -> ! {
    std::eprintln!("this is a Synordel component; build the system with `cargo xtask run`");
    std::process::exit(EXIT_START_FAILED.max(EXIT_PANIC))
}

/// Defines the entry point of a component from an async function that takes a
/// [`Startup`](crate::Startup) (or [`Boot`](crate::init::Boot) in `init`).
/// The attribute `#[synordel_rt::main]` uses it.
#[macro_export]
macro_rules! component_main {
    ($main:path) => {
        #[cfg(not(unix))]
        const _: () = {
            /// The kernel passes the startup channel in rdi. The stack is
            /// aligned here because the ABI does not promise it.
            #[unsafe(no_mangle)]
            #[unsafe(naked)]
            extern "C" fn _start() -> ! {
                ::core::arch::naked_asm!(
                    "xor ebp, ebp",
                    "and rsp, -16",
                    "call {start}",
                    "ud2",
                    start = sym start,
                )
            }

            extern "C" fn start(startup: u32) -> ! {
                // SAFETY: called by `_start` only.
                unsafe { $crate::entry::start(startup, $main) }
            }
        };

        #[cfg(unix)]
        #[allow(dead_code)]
        fn main() {
            // Named so that the component's code counts as used.
            let _ = $main;
            $crate::entry::refuse_host()
        }
    };
}
