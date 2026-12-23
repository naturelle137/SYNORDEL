//! System-wide information and actions, each behind an [`Authority`].

use alloc::vec;
use alloc::vec::Vec;
use core::mem::size_of;

use synordel_abi::{
    CpuStats, DomainStats, Error, PowerAction, Result, SystemStats, Topic, domain_state,
};

use crate::handle::Handle;
use crate::memory::Pod;
use crate::object::Authority;
use crate::raw;

/// Exit code of a component that panicked.
pub const EXIT_PANIC: i32 = 101;
/// Exit code of a component whose runtime could not start.
pub const EXIT_START_FAILED: i32 = 102;

fn bytes_of<T: Pod>(values: &mut [T]) -> &mut [u8] {
    // SAFETY: `T: Pod` accepts any bytes; the length is that of the slice.
    unsafe { core::slice::from_raw_parts_mut(values.as_mut_ptr().cast(), size_of_val(values)) }
}

pub(crate) fn read_info<T: Pod>(handle: &Handle, topic: Topic) -> Result<T> {
    let mut value = core::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: all zeros is a valid `T: Pod`.
    let value = unsafe { value.assume_init_mut() };
    let available = handle.info(topic, bytes_of(core::slice::from_mut(value)))?;
    if available < size_of::<T>() {
        return Err(Error::Internal);
    }
    Ok(*value)
}

/// Reads a list whose length changes while we look at it.
fn read_list<T: Pod>(handle: &Handle, topic: Topic, zero: T) -> Result<Vec<T>> {
    let mut capacity = 32;
    loop {
        let mut values = vec![zero; capacity];
        let available = handle.info(topic, bytes_of(&mut values))? / size_of::<T>();
        if available <= capacity {
            values.truncate(available);
            return Ok(values);
        }
        capacity = available + 8;
    }
}

/// Needs `SYSTEM_INFO`.
pub fn stats(authority: &Authority) -> Result<SystemStats> {
    read_info(authority, Topic::System)
}

/// Needs `SYSTEM_INFO`.
pub fn domains(authority: &Authority) -> Result<Vec<DomainStats>> {
    let zero = DomainStats {
        koid: 0,
        name: [0; 32],
        state: domain_state::CREATED,
        exit_code: 0,
        threads: 0,
        handles: 0,
        memory_bytes: 0,
        memory_limit: 0,
        cpu_ns: 0,
        ipc_messages: 0,
    };
    read_list(authority, Topic::AllDomains, zero)
}

/// Needs `SYSTEM_INFO`.
pub fn processors(authority: &Authority) -> Result<Vec<CpuStats>> {
    read_list(authority, Topic::Processors, CpuStats::default())
}

/// Name of a domain without its zero padding.
pub fn domain_name(stats: &DomainStats) -> &str {
    let end = stats
        .name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(stats.name.len());
    core::str::from_utf8(&stats.name[..end]).unwrap_or("?")
}

/// One line for the kernel log. Needs `LOG`.
pub fn log_write(authority: &Authority, line: &[u8]) -> Result<()> {
    raw::log_write(authority.raw(), line)
}

/// Copies the kernel log from byte `offset` on and moves `offset` behind it; 0
/// means that nothing is new. If that part was overwritten already, reading
/// goes on with the oldest one available. Needs `LOG_READ`.
pub fn log_read(authority: &Authority, buffer: &mut [u8], offset: &mut u64) -> Result<usize> {
    loop {
        match raw::log_read(authority.raw(), buffer, *offset) {
            Ok(count) => {
                *offset += count as u64;
                return Ok(count);
            }
            // Under a flood of lines this part may be gone again.
            Err((Error::NotFound, oldest)) if oldest > *offset => *offset = oldest,
            Err((error, _)) => return Err(error),
        }
    }
}

/// Needs `POWER`.
pub fn power(authority: &Authority, action: PowerAction) -> Result<()> {
    raw::system_power(authority.raw(), action)
}

/// Needs `CLOCK`.
pub fn set_clock(authority: &Authority, unix_ns: u64) -> Result<()> {
    raw::clock_set(authority.raw(), unix_ns)
}
