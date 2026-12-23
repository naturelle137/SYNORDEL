//! Clocks, random numbers, log, statistics, power.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use synordel_abi::{
    CpuStats, DomainStats, Error, PowerAction, Rights, SystemStats, Topic, authority,
};

use super::{Arguments, Failure, Outcome, caller, handle};
use crate::arch::{percpu, power, time, usercopy};
use crate::mm::memory::Memory;
use crate::mm::{frames, heap};
use crate::object::domain::{self, Domain};
use crate::sched;
use crate::sched::wait::Wake;
use crate::{log, object, random};

pub fn clock(a: &Arguments) -> Outcome {
    match a[0] {
        0 => Ok(time::now()),
        1 => Ok(time::wall_clock()),
        _ => Err(Error::Invalid.into()),
    }
}

pub fn set_clock(a: &Arguments) -> Outcome {
    super::device::authority(&caller(), a[0], authority::CLOCK)?;
    time::set_wall_clock(a[1]);
    Ok(0)
}

pub fn sleep(a: &Arguments) -> Outcome {
    match sched::sleep_until(a[0]) {
        Wake::TimedOut => Ok(0),
        reason => Err(reason.error().into()),
    }
}

pub fn random(a: &Arguments) -> Outcome {
    usercopy::check(a[0], a[1] as usize)?;
    let mut bytes = [0; 256];
    let mut done = 0;
    while done < a[1] {
        let count = (a[1] - done).min(256) as usize;
        random::fill(&mut bytes[..count]);
        usercopy::copy_to_user(a[0] + done, &bytes[..count])?;
        done += count as u64;
    }
    Ok(0)
}

pub fn write_log(a: &Arguments) -> Outcome {
    let me = caller();
    super::device::authority(&me, a[0], authority::LOG)?;
    let len = (a[2] as usize).min(log::LINE_LIMIT);
    let mut bytes = [0; log::LINE_LIMIT];
    usercopy::copy_from_user(&mut bytes[..len], a[1])?;
    let text = bytes[..len].strip_suffix(b"\n").unwrap_or(&bytes[..len]);
    log::raw_line(me.domain.name.as_str(), text);
    Ok(0)
}

/// The offset counts bytes since boot. If that part was overwritten already
/// the call fails with `NotFound` and the oldest offset as value.
pub fn read_log(a: &Arguments) -> Outcome {
    super::device::authority(&caller(), a[0], authority::LOG_READ)?;
    usercopy::check(a[1], a[2] as usize)?;
    let mut chunk = [0; 512];
    let mut done = 0;
    while done < a[2] {
        let wanted = (a[2] - done).min(512) as usize;
        match log::read(a[3].saturating_add(done), &mut chunk[..wanted]) {
            Ok(0) => break,
            Ok(count) => {
                usercopy::copy_to_user(a[1] + done, &chunk[..count])?;
                done += count as u64;
            }
            Err(oldest) if done == 0 => {
                return Err(Failure {
                    error: Error::NotFound,
                    value: oldest,
                });
            }
            Err(_) => break,
        }
    }
    Ok(done)
}

pub fn power(a: &Arguments) -> Outcome {
    super::device::authority(&caller(), a[0], authority::POWER)?;
    let action = match a[1] {
        0 => PowerAction::Shutdown,
        1 => PowerAction::Reboot,
        _ => return Err(Error::Invalid.into()),
    };
    crate::log!(
        "power: {}",
        if action == PowerAction::Reboot {
            "reboot"
        } else {
            "shutdown"
        }
    );
    log::serial::flush();
    power::perform(action);
    // The other processors are stopped; there is no way back.
    panic!("the machine did not react to the power request");
}

/// Copies as much of a result as fits and returns its full size.
fn report(address: u64, len: u64, bytes: &[u8]) -> Outcome {
    let count = bytes.len().min(len as usize);
    usercopy::copy_to_user(address, &bytes[..count])?;
    Ok(bytes.len() as u64)
}

fn report_all<T: usercopy::Plain>(address: u64, len: u64, items: &[T]) -> Outcome {
    // Whole entries only.
    let fitting = (len as usize / size_of::<T>()).min(items.len());
    for (index, item) in items[..fitting].iter().enumerate() {
        usercopy::write(address + (index * size_of::<T>()) as u64, item)?;
    }
    Ok(size_of_val(items) as u64)
}

pub fn info(a: &Arguments) -> Outcome {
    let me = caller();
    let table = &me.domain.handles;
    let system = || super::device::authority(&me, a[0], authority::SYSTEM_INFO);
    let (address, len) = (a[2], a[3]);
    if a[1] == Topic::Domain as u64 {
        let domain: Arc<Domain> = table.get(handle(a[0]), Rights::INSPECT)?;
        sched::account_all();
        report(address, len, usercopy::bytes_of(&domain.stats()))
    } else if a[1] == Topic::MemorySize as u64 {
        let memory: Arc<Memory> = table.get(handle(a[0]), Rights::INSPECT)?;
        report(address, len, usercopy::bytes_of(&memory.size()))
    } else if a[1] == Topic::System as u64 {
        system()?;
        report(address, len, usercopy::bytes_of(&system_stats()))
    } else if a[1] == Topic::AllDomains as u64 {
        system()?;
        sched::account_all();
        let stats: Vec<DomainStats> = domain::all().iter().map(|d| d.stats()).collect();
        report_all(address, len, &stats)
    } else if a[1] == Topic::Processors as u64 {
        system()?;
        sched::account_all();
        let stats: Vec<CpuStats> = percpu::all()
            .map(|c| CpuStats {
                id: c.id.load(Ordering::Relaxed),
                apic_id: c.apic_id.load(Ordering::Relaxed),
                busy_ns: c.busy_ns.load(Ordering::Relaxed),
                idle_ns: c.idle_ns.load(Ordering::Relaxed),
            })
            .collect();
        report_all(address, len, &stats)
    } else {
        table.with(handle(a[0]), |h| h.check(Rights::NONE))?;
        Err(Error::Unsupported.into())
    }
}

pub fn system_stats() -> SystemStats {
    let usage = frames::usage();
    let domains = domain::all();
    let sum = |f: fn(&percpu::PerCpu) -> u64| percpu::all().map(f).sum();
    SystemStats {
        uptime_ns: time::now(),
        memory_total: usage.total,
        memory_free: usage.free,
        kernel_heap: heap::held(),
        processors: percpu::count(),
        domains: domains.len() as u32,
        threads: domains.iter().map(|d| d.stats().threads).sum(),
        objects: object::count(),
        context_switches: sum(|c| c.switches.load(Ordering::Relaxed)),
        ipc_messages: sum(|c| c.messages.load(Ordering::Relaxed)),
        interrupts: sum(|c| c.interrupts.load(Ordering::Relaxed)),
    }
}
