//! Local interrupt controller: x2APIC, or xAPIC where that is missing.

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering, fence};

use synordel_abi::CacheMode;

use super::cpu::{self, msr};
use super::percpu::{PerCpu, Pinned};
use super::{time, trap};
use crate::mm::paging;

/// Register offsets of the memory-mapped layout; the x2APIC register number
/// is the offset divided by 16.
mod reg {
    pub const ID: u32 = 0x20;
    pub const TASK_PRIORITY: u32 = 0x80;
    pub const END_OF_INTERRUPT: u32 = 0xb0;
    pub const SPURIOUS: u32 = 0xf0;
    pub const ERROR_STATUS: u32 = 0x280;
    pub const COMMAND: u32 = 0x300;
    pub const COMMAND_HIGH: u32 = 0x310;
    pub const TIMER: u32 = 0x320;
    pub const THERMAL: u32 = 0x330;
    pub const PERFORMANCE: u32 = 0x340;
    pub const LINT0: u32 = 0x350;
    pub const LINT1: u32 = 0x360;
    pub const ERROR: u32 = 0x370;
    pub const INITIAL_COUNT: u32 = 0x380;
    pub const CURRENT_COUNT: u32 = 0x390;
    pub const DIVIDE: u32 = 0x3e0;
}

const MASKED: u32 = 1 << 16;
const DELIVER_NMI: u32 = 4 << 8;
const DELIVER_INIT: u32 = 5 << 8;
const DELIVER_START: u32 = 6 << 8;
const ASSERT: u32 = 1 << 14;
const LEVEL: u32 = 1 << 15;
const ALL_OTHERS: u32 = 3 << 18;
const SEND_PENDING: u32 = 1 << 12;

const BASE_ENABLE: u64 = 1 << 11;
const BASE_X2APIC: u64 = 1 << 10;

static X2APIC: AtomicBool = AtomicBool::new(false);
static TSC_DEADLINE: AtomicBool = AtomicBool::new(false);
/// Registers in xAPIC mode.
static REGISTERS: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());
/// Timer ticks per second in one-shot mode.
static TIMER_HZ: AtomicU64 = AtomicU64::new(0);

fn read(register: u32) -> u32 {
    // SAFETY: registers of our own controller in the active mode.
    unsafe {
        if X2APIC.load(Ordering::Relaxed) {
            cpu::rdmsr(msr::X2APIC + (register >> 4)) as u32
        } else {
            REGISTERS
                .load(Ordering::Relaxed)
                .byte_add(register as usize)
                .read_volatile()
        }
    }
}

fn write(register: u32, value: u32) {
    // SAFETY: as in `read`; the callers write documented values.
    unsafe {
        if X2APIC.load(Ordering::Relaxed) {
            cpu::wrmsr(msr::X2APIC + (register >> 4), value.into());
        } else {
            REGISTERS
                .load(Ordering::Relaxed)
                .byte_add(register as usize)
                .write_volatile(value);
        }
    }
}

/// Chooses the mode; `base` is the register address from ACPI.
pub fn init(base: u64) {
    TSC_DEADLINE.store(cpu::has_tsc_deadline(), Ordering::Relaxed);
    // SAFETY: the register exists on every x86-64 processor.
    let active = unsafe { cpu::rdmsr(msr::APIC_BASE) } & BASE_X2APIC != 0;
    if cpu::has_x2apic() || active {
        X2APIC.store(true, Ordering::Relaxed);
    } else {
        let registers = paging::map_device(base, 4096, CacheMode::Uncached);
        REGISTERS.store(registers.cast(), Ordering::Relaxed);
    }
}

/// Sets up the controller of the calling processor.
pub fn init_local() {
    // SAFETY: enabling the controller in the chosen mode; x2APIC support was
    // checked, and leaving it is never attempted.
    unsafe {
        let mut base = cpu::rdmsr(msr::APIC_BASE) | BASE_ENABLE;
        // The mode must be entered from the enabled xAPIC state.
        cpu::wrmsr(msr::APIC_BASE, base);
        if X2APIC.load(Ordering::Relaxed) {
            base |= BASE_X2APIC;
            cpu::wrmsr(msr::APIC_BASE, base);
        }
    }
    write(reg::SPURIOUS, 1 << 8 | u32::from(trap::SPURIOUS));
    write(reg::TASK_PRIORITY, 0);
    write(reg::LINT0, MASKED);
    write(reg::LINT1, DELIVER_NMI);
    write(reg::THERMAL, MASKED);
    write(reg::PERFORMANCE, MASKED);
    write(reg::ERROR_STATUS, 0);
    write(reg::ERROR, trap::APIC_ERROR.into());
    write(reg::DIVIDE, 0b1011); // by 1
    if TSC_DEADLINE.load(Ordering::Relaxed) {
        write(reg::TIMER, 0b10 << 17 | u32::from(trap::TIMER));
        // The mode must be set before the first deadline is written.
        fence(Ordering::SeqCst);
    } else {
        write(reg::TIMER, trap::TIMER.into());
    }
}

/// Measures the timer rate if deadlines are not supported. Needs the clock.
pub fn calibrate() {
    if !TSC_DEADLINE.load(Ordering::Relaxed) {
        write(reg::TIMER, MASKED | u32::from(trap::TIMER));
        write(reg::INITIAL_COUNT, u32::MAX);
        let start = time::now();
        time::spin(10_000_000);
        let count = u32::MAX - read(reg::CURRENT_COUNT);
        let elapsed = time::now() - start;
        write(reg::INITIAL_COUNT, 0);
        write(reg::TIMER, trap::TIMER.into());
        TIMER_HZ.store(
            u64::from(count) * 1_000_000_000 / elapsed,
            Ordering::Relaxed,
        );
    }
    crate::log!(
        "apic: {}, timer {}",
        if X2APIC.load(Ordering::Relaxed) {
            "x2APIC"
        } else {
            "xAPIC"
        },
        if TSC_DEADLINE.load(Ordering::Relaxed) {
            "by deadline"
        } else {
            "one-shot"
        }
    );
}

/// Identity of the calling processor.
pub fn id() -> u32 {
    let id = read(reg::ID);
    if X2APIC.load(Ordering::Relaxed) {
        id
    } else {
        id >> 24
    }
}

/// Fires the timer interrupt at `deadline` (ns). Interrupts are off.
pub fn set_timer(deadline: u64) {
    if TSC_DEADLINE.load(Ordering::Relaxed) {
        // SAFETY: only programs our own timer. 0 would disarm it, but a tick
        // count of 0 lies before boot.
        unsafe { cpu::wrmsr(msr::TSC_DEADLINE, time::ticks_at(deadline)) };
    } else {
        // Longer waits end early and are programmed again.
        let left = deadline.saturating_sub(time::now()).min(1_000_000_000);
        let count = left * TIMER_HZ.load(Ordering::Relaxed) / 1_000_000_000 + 1;
        write(reg::INITIAL_COUNT, count.min(u32::MAX.into()) as u32);
    }
}

#[inline]
pub fn end_of_interrupt() {
    write(reg::END_OF_INTERRUPT, 0);
}

pub fn error_status() -> u32 {
    write(reg::ERROR_STATUS, 0);
    read(reg::ERROR_STATUS)
}

fn command(destination: u32, value: u32) {
    // What the receiver will look at must be visible first; writing the
    // x2APIC register does not order earlier stores.
    fence(Ordering::SeqCst);
    if X2APIC.load(Ordering::Relaxed) {
        // SAFETY: `lfence` completes the fence above before the register is
        // written; the command is a documented one.
        unsafe {
            core::arch::x86_64::_mm_lfence();
            cpu::wrmsr(
                msr::X2APIC + (reg::COMMAND >> 4),
                u64::from(destination) << 32 | u64::from(value),
            );
        }
    } else {
        let _pinned = Pinned::new();
        while read(reg::COMMAND) & SEND_PENDING != 0 {
            cpu::pause();
        }
        write(reg::COMMAND_HIGH, destination << 24);
        write(reg::COMMAND, value);
    }
}

/// Sends an interrupt to another processor.
pub fn send(target: &PerCpu, vector: u8) {
    command(
        target.apic_id.load(Ordering::Relaxed),
        ASSERT | u32::from(vector),
    );
}

/// Stops every other processor, whatever it does.
pub fn send_nmi_to_others() {
    command(0, ALL_OTHERS | ASSERT | DELIVER_NMI);
}

/// Resets another processor into its wait-for-start state.
pub fn send_init(apic_id: u32) {
    command(apic_id, DELIVER_INIT | LEVEL | ASSERT);
}

/// Starts another processor at a page below 1 MiB.
pub fn send_start(apic_id: u32, page: u8) {
    command(apic_id, DELIVER_START | ASSERT | u32::from(page));
}
