//! Clocks: the time stamp counter, its calibration and the wall clock.

use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::CacheMode;

use super::acpi::Platform;
use super::cpu;
use crate::mm::paging;

const SECOND: u64 = 1_000_000_000;
/// Fraction bits of the conversion factors.
const SHIFT: u32 = 32;

static BASE: AtomicU64 = AtomicU64::new(0);
/// Nanoseconds per tick and ticks per nanosecond.
static TO_NS: AtomicU64 = AtomicU64::new(0);
static TO_TICKS: AtomicU64 = AtomicU64::new(0);
/// Unix time at the start of the monotonic clock.
static WALL: AtomicU64 = AtomicU64::new(0);

fn scale(value: u64, factor: u64) -> u64 {
    ((u128::from(value) * u128::from(factor)) >> SHIFT) as u64
}

/// Nanoseconds since boot; 0 until [`init`].
#[inline]
pub fn now() -> u64 {
    let ticks = cpu::rdtsc_ordered().saturating_sub(BASE.load(Ordering::Relaxed));
    scale(ticks, TO_NS.load(Ordering::Relaxed))
}

/// Counter value at or just after a point in time.
pub fn ticks_at(ns: u64) -> u64 {
    let ticks = (u128::from(ns) * u128::from(TO_TICKS.load(Ordering::Relaxed))) >> SHIFT;
    u64::try_from(ticks)
        .unwrap_or(u64::MAX)
        .saturating_add(BASE.load(Ordering::Relaxed) + 1)
}

pub fn wall_clock() -> u64 {
    WALL.load(Ordering::Relaxed).wrapping_add(now())
}

pub fn set_wall_clock(unix_ns: u64) {
    WALL.store(unix_ns.wrapping_sub(now()), Ordering::Relaxed);
}

/// Busy wait for start code that runs before the scheduler.
pub fn spin(ns: u64) {
    let end = now() + ns;
    while now() < end {
        cpu::pause();
    }
}

/// Independent clock with a known rate.
enum Reference {
    Hpet {
        counter: *const u64,
        hz: u64,
        mask: u64,
    },
    PowerTimer {
        port: u16,
        mask: u64,
    },
}

impl Reference {
    fn find(platform: &Platform) -> Option<Reference> {
        if let Some(base) = platform.hpet {
            let registers = paging::map_device(base, 0x400, CacheMode::Uncached).cast::<u64>();
            // SAFETY: the registers of the timer block named by ACPI.
            unsafe {
                let capabilities = registers.read_volatile();
                let femtoseconds = capabilities >> 32;
                if femtoseconds != 0 && femtoseconds <= 100_000_000 {
                    let configuration = registers.add(2);
                    configuration.write_volatile(configuration.read_volatile() | 1);
                    let mask = if capabilities & 1 << 13 != 0 {
                        u64::MAX
                    } else {
                        0xffff_ffff
                    };
                    return Some(Reference::Hpet {
                        counter: registers.add(0xf0 / 8),
                        hz: 1_000_000_000_000_000 / femtoseconds,
                        mask,
                    });
                }
            }
        }
        platform
            .power_timer
            .map(|(port, wide)| Reference::PowerTimer {
                port,
                mask: if wide { 0xffff_ffff } else { 0xff_ffff },
            })
    }

    fn hz(&self) -> u64 {
        match self {
            Reference::Hpet { hz, .. } => *hz,
            Reference::PowerTimer { .. } => 3_579_545,
        }
    }

    fn mask(&self) -> u64 {
        match self {
            Reference::Hpet { mask, .. } | Reference::PowerTimer { mask, .. } => *mask,
        }
    }

    fn read(&self) -> u64 {
        match self {
            // SAFETY: mapped in `find`.
            Reference::Hpet { counter, .. } => unsafe { counter.read_volatile() },
            // SAFETY: the port of the power management timer named by ACPI.
            Reference::PowerTimer { port, .. } => unsafe { cpu::inl(*port).into() },
        }
    }

    /// Counter and time stamp read as close together as possible: a virtual
    /// machine can be paused between any two instructions.
    fn sample(&self) -> (u64, u64) {
        (0..8)
            .map(|_| {
                let before = cpu::rdtsc_ordered();
                let value = self.read();
                let after = cpu::rdtsc_ordered();
                (after - before, before + (after - before) / 2, value)
            })
            .min_by_key(|(width, ..)| *width)
            .map(|(_, tsc, value)| (tsc, value))
            .expect("at least one sample")
    }

    /// Counter rate measured over `ms`.
    fn measure(&self, ms: u64) -> u64 {
        let (tsc0, value0) = self.sample();
        let target = self.hz() * ms / 1000;
        while self.read().wrapping_sub(value0) & self.mask() < target {
            cpu::pause();
        }
        let (tsc1, value1) = self.sample();
        let elapsed = value1.wrapping_sub(value0) & self.mask();
        (u128::from(tsc1 - tsc0) * u128::from(self.hz()) / u128::from(elapsed)) as u64
    }
}

/// Rate the processor or the hypervisor reports.
fn reported_hz() -> Option<u64> {
    let leaf = cpu::cpuid(0x15, 0);
    if leaf.eax != 0 && leaf.ebx != 0 && leaf.ecx != 0 {
        return Some(u64::from(leaf.ecx) * u64::from(leaf.ebx) / u64::from(leaf.eax));
    }
    if cpu::is_virtual() {
        let khz = cpu::cpuid(0x4000_0010, 0).eax;
        if khz != 0 {
            return Some(u64::from(khz) * 1000);
        }
    }
    None
}

/// Starts the clocks; `unix_seconds` is the time of the firmware clock.
pub fn init(platform: &Platform, unix_seconds: u64) {
    let reference = Reference::find(platform);
    let reported = reported_hz();
    let (hz, source) = match (reference, reported) {
        (Some(reference), Some(reported)) => {
            // Trust the exact value unless a quick measurement contradicts.
            let measured = reference.measure(5);
            if measured.abs_diff(reported) < reported / 100 {
                (reported, "reported")
            } else {
                (reference.measure(50), "measured, report contradicts")
            }
        }
        (Some(reference), None) => (reference.measure(50), "measured"),
        (None, Some(reported)) => (reported, "reported, not verified"),
        (None, None) => panic!("no reference clock: neither HPET, ACPI timer nor CPUID"),
    };
    TO_NS.store(
        ((u128::from(SECOND) << SHIFT) / u128::from(hz)) as u64,
        Ordering::Relaxed,
    );
    TO_TICKS.store(
        ((u128::from(hz) << SHIFT) / u128::from(SECOND)) as u64,
        Ordering::Relaxed,
    );
    BASE.store(cpu::rdtsc_ordered(), Ordering::Relaxed);
    WALL.store(unix_seconds * SECOND, Ordering::Relaxed);
    crate::log!(
        "time: counter {}.{:03} MHz ({source})",
        hz / 1_000_000,
        hz / 1000 % 1000
    );
}
