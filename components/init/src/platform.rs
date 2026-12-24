//! What the component manager needs from the machine. `kernel` is the real
//! one; tests run components as tasks.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::future::Future;
use core::pin::Pin;

use synordel_contracts::components::components::System;
use synordel_contracts::manifest::{ComponentSpec, GrantSpec};
use synordel_contracts::startup::Startup;
use synordel_rt::{Error, Handle};

/// How a component ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Exited(i32),
    /// By `Process::kill`, or by somebody else with a handle to the domain.
    Killed,
    /// Processor exception with this number.
    Faulted(i32),
}

impl End {
    pub fn is_clean(self) -> bool {
        self == End::Exited(0)
    }
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            End::Exited(synordel_rt::system::EXIT_PANIC) => f.write_str("panicked"),
            End::Exited(code) => write!(f, "exited with code {code}"),
            End::Killed => f.write_str("was ended"),
            End::Faulted(number) => write!(f, "failed with exception {number}"),
        }
    }
}

/// Why an instance could not be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Trying again does not help: damaged program, missing hardware.
    Permanent(String),
    /// Not enough memory, a service that is not there right now.
    Temporary(String),
    /// The user's choice is not possible: wrong kind of object.
    Denied,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Permanent(text) | StartError::Temporary(text) => f.write_str(text),
            StartError::Denied => f.write_str("it does not open this object"),
        }
    }
}

impl From<Error> for StartError {
    fn from(error: Error) -> Self {
        StartError::Temporary(alloc::format!("{error:?}"))
    }
}

/// Capability behind a grant and numbers that describe it, which become
/// arguments (`contracts/startup.sidl`).
#[derive(Debug, Default)]
pub struct Resource {
    pub capability: Option<Handle>,
    pub facts: Vec<(&'static str, u64)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub memory: u64,
    pub cpu_ns: u64,
}

pub type Ended<'a> = Pin<Box<dyn Future<Output = End> + 'a>>;

/// A running component.
pub trait Process {
    /// Completes when it has ended and given everything back.
    fn ended(&self) -> Ended<'_>;
    /// False as soon as the end has begun, before others can notice it
    /// through closed channels.
    fn is_running(&self) -> bool;
    fn kill(&self);
    fn usage(&self) -> Usage;
}

pub trait Platform {
    /// Starts the program of `spec` in a domain called `name`.
    fn start(
        &self,
        spec: &ComponentSpec,
        name: &str,
        startup: Startup,
    ) -> Result<Box<dyn Process>, StartError>;
    /// For grants of the kinds `Authority`, `Framebuffer`, `Bundle` and
    /// `BootInfo`.
    fn resource(&self, grant: &GrantSpec) -> Result<Resource, StartError>;
    /// Arguments that every component starts with because of the command line.
    fn boot_arguments(&self) -> Vec<(&'static str, i64)> {
        Vec::new()
    }
    /// The machine as a whole; version and commit are filled in later.
    fn system(&self) -> Result<System, Error>;
    /// The component manager itself.
    fn own_usage(&self) -> Usage;
    /// Copies the system log from `offset` on, see `system::log_read`.
    fn read_log(&self, buffer: &mut [u8], offset: &mut u64) -> Result<usize, Error>;
    /// Switches off or restarts; returns only if that failed.
    fn power(&self, reboot: bool) -> Result<(), Error>;
}
