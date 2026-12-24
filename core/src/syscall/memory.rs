//! Memory objects and mappings.

use alloc::sync::Arc;

use synordel_abi::{CacheMode, Error, Result, Rights, authority, memory_flags};

use super::{Arguments, Outcome, caller, device, handle, small};
use crate::arch::usercopy;
use crate::init;
use crate::mm::aspace::{Placement, Protection};
use crate::mm::memory::Memory;
use crate::object::domain::Domain;
use crate::object::lease::LeaseNode;

/// Registers and device memory never contain code.
const DATA: Rights = Rights(Rights::ALL.0 & !Rights::EXECUTE.0);

pub fn create(a: &Arguments) -> Outcome {
    let me = caller();
    let flags = small(a[1])?;
    if flags & !memory_flags::COMMIT != 0 {
        return Err(Error::Invalid.into());
    }
    let commit = flags & memory_flags::COMMIT != 0;
    let memory = Memory::new(a[0], commit, &me.domain.account)?;
    Ok(me.domain.grant(memory, Rights::ALL, None)?.0.into())
}

pub fn create_physical(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = device::authority(&me, a[0], authority::MMIO)?;
    let mode = match a[3] {
        0 => CacheMode::WriteBack,
        1 => CacheMode::WriteCombining,
        2 => CacheMode::Uncached,
        _ => return Err(Error::Invalid.into()),
    };
    init::check_device_range(a[1], a[2])?;
    let memory = Memory::new_physical(a[1], a[2], mode, false)?;
    Ok(me.domain.grant(memory, DATA, lease)?.0.into())
}

pub fn create_dma(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = device::authority(&me, a[0], authority::DMA)?;
    let (memory, address) = Memory::new_dma(a[1], &me.domain.account)?;
    usercopy::write(a[2], &address)?;
    Ok(me.domain.grant(memory, DATA, lease)?.0.into())
}

/// Memory for a copy, with the lease that can end it.
fn accessible(argument: u64, right: Rights) -> Result<(Arc<Memory>, Option<Arc<LeaseNode>>)> {
    caller().domain.handles.with(handle(argument), |h| {
        let memory = h.typed::<Arc<Memory>>()?;
        h.check(right)?;
        Ok((memory, h.lease().clone()))
    })
}

pub fn read(a: &Arguments) -> Outcome {
    let (memory, lease) = accessible(a[0], Rights::READ)?;
    memory.read_to_user(a[1], a[2], a[3] as usize, lease.as_deref())?;
    Ok(0)
}

pub fn write(a: &Arguments) -> Outcome {
    let (memory, lease) = accessible(a[0], Rights::WRITE)?;
    memory.write_from_user(a[1], a[2], a[3] as usize, lease.as_deref())?;
    Ok(0)
}

fn protection(flags: u32) -> Protection {
    Protection {
        read: flags & memory_flags::READ != 0,
        write: flags & memory_flags::WRITE != 0,
        execute: flags & memory_flags::EXECUTE != 0,
    }
}

const PROTECTION: u32 = memory_flags::READ | memory_flags::WRITE | memory_flags::EXECUTE;

/// The processor cannot map pages that are writable or executable but not
/// readable; asking for that is refused instead of granting more.
fn check_protection(protection: Protection) -> Result<Protection> {
    if (protection.write || protection.execute) && !protection.read {
        return Err(Error::Invalid);
    }
    Ok(protection)
}

pub fn map(a: &Arguments) -> Outcome {
    let me = caller();
    let table = &me.domain.handles;
    let domain: Arc<Domain> = table.get(handle(a[0]), Rights::MAP)?;
    let (memory, rights, lease) = table.with(handle(a[1]), |h| {
        let memory = h.typed::<Arc<Memory>>()?;
        h.check(Rights::MAP)?;
        Ok((memory, h.rights(), h.lease().clone()))
    })?;
    let flags = small(a[5])?;
    if flags & !(PROTECTION | memory_flags::FIXED) != 0 {
        return Err(Error::Invalid.into());
    }
    let limit = Protection {
        read: rights.contains(Rights::READ),
        write: rights.contains(Rights::WRITE),
        execute: rights.contains(Rights::EXECUTE),
    };
    let placement = Placement {
        address: a[4],
        fixed: flags & memory_flags::FIXED != 0,
    };
    let protection = check_protection(protection(flags))?;
    Ok(domain
        .space
        .map(memory, a[2], a[3], placement, protection, limit, lease)?)
}

pub fn unmap(a: &Arguments) -> Outcome {
    let domain: Arc<Domain> = caller().domain.handles.get(handle(a[0]), Rights::MAP)?;
    domain.space.unmap(a[1], a[2])?;
    Ok(0)
}

pub fn protect(a: &Arguments) -> Outcome {
    let domain: Arc<Domain> = caller().domain.handles.get(handle(a[0]), Rights::MAP)?;
    let flags = small(a[3])?;
    if flags & !PROTECTION != 0 {
        return Err(Error::Invalid.into());
    }
    domain
        .space
        .protect(a[1], a[2], check_protection(protection(flags))?)?;
    Ok(0)
}

pub fn slice(a: &Arguments) -> Outcome {
    let me = caller();
    let (memory, rights, lease) = me.domain.handles.with(handle(a[0]), |h| {
        let memory = h.typed::<Arc<Memory>>()?;
        h.check(Rights::DUPLICATE)?;
        Ok((memory, h.rights(), h.lease().clone()))
    })?;
    let slice = memory.slice(a[1], a[2])?;
    Ok(me.domain.grant(slice, rights, lease)?.0.into())
}
