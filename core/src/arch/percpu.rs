//! State of one processor, reached through the GS base.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::arch::asm;
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use super::cpu::{self, msr};
use super::gdt::Segments;
use super::steal::StealClock;
use super::trap::DEVICE_VECTORS;
use crate::mm::aspace::AddressSpace;
use crate::object::interrupt::Interrupt;
use crate::sched::{RunQueue, Thread, timerq::TimerQueue};
use crate::sync::SpinLock;

/// `Profile::affinity` and the TLB masks are 64 bit wide.
pub const MAX_CPUS: usize = 64;

/// The first fields are read by assembly: keep them at the front.
#[repr(C)]
pub struct PerCpu {
    this: AtomicPtr<PerCpu>,
    /// Running thread; the owning reference is in the run queue.
    pub current: AtomicPtr<Thread>,
    /// Kernel stack of the running thread, loaded by the system call entry.
    pub kernel_rsp: AtomicU64,
    /// Scratch of the system call entry.
    pub user_rsp: AtomicU64,

    pub id: AtomicU32,
    pub apic_id: AtomicU32,
    /// Has started and can receive interrupts.
    pub online: AtomicBool,
    /// Idle thread prepared for a processor that is about to start.
    pub idle: SpinLock<Option<Arc<Thread>>>,
    /// Set by whoever queued a better thread here.
    pub need_resched: AtomicBool,
    /// The idle thread runs and looks at `need_resched` before it halts: no
    /// interrupt necessary.
    pub polling: AtomicBool,
    /// How long the idle loop polls before it halts (ns).
    pub poll_time: Local<u64>,
    /// Rank of the running thread for remote placement decisions.
    pub running_rank: AtomicU32,
    /// Threads waiting in `queue`, readable without the lock.
    pub ready: AtomicU32,
    pub queue: SpinLock<RunQueue>,
    pub timers: SpinLock<TimerQueue>,
    /// Programmed expiry of the local timer (ns), `u64::MAX` = off. Touched
    /// only by the owner with interrupts off.
    pub timer_deadline: Local<u64>,
    /// Set while an interrupt handler runs.
    pub in_interrupt: Local<bool>,
    /// Address space in CR3; null = kernel only.
    pub space: AtomicPtr<AddressSpace>,
    /// A kernel thread runs: `space` stays loaded, but nobody uses it.
    pub lazy: AtomicBool,
    /// Generation of `space` up to which this TLB is known to be clean.
    pub space_generation: Local<u64>,
    /// Thread whose extended state is in the registers.
    pub fpu_owner: Local<*const Thread>,
    /// Slots of [`crate::mm::tlb`] waiting for this processor.
    pub tlb_requests: AtomicU64,
    pub vectors: SpinLock<[Option<Arc<Interrupt>>; DEVICE_VECTORS]>,

    pub interrupts: AtomicU64,
    pub switches: AtomicU64,
    pub messages: AtomicU64,
    pub busy_ns: AtomicU64,
    pub idle_ns: AtomicU64,

    pub segments: Segments,
    pub steal: StealClock,
}

/// Cell used only by the owning processor with interrupts off.
pub struct Local<T>(Cell<T>);

// SAFETY: by contract only the owning processor touches the value.
unsafe impl<T> Sync for Local<T> {}

impl<T: Copy> Local<T> {
    #[inline]
    pub fn get(&self) -> T {
        self.0.get()
    }
    #[inline]
    pub fn set(&self, value: T) {
        self.0.set(value);
    }
}

impl PerCpu {
    pub const fn new() -> Self {
        PerCpu {
            this: AtomicPtr::new(core::ptr::null_mut()),
            current: AtomicPtr::new(core::ptr::null_mut()),
            kernel_rsp: AtomicU64::new(0),
            user_rsp: AtomicU64::new(0),
            id: AtomicU32::new(0),
            apic_id: AtomicU32::new(0),
            online: AtomicBool::new(false),
            idle: SpinLock::new(None),
            need_resched: AtomicBool::new(false),
            polling: AtomicBool::new(false),
            poll_time: Local(Cell::new(0)),
            running_rank: AtomicU32::new(0),
            ready: AtomicU32::new(0),
            queue: SpinLock::new(RunQueue::new()),
            timers: SpinLock::new(TimerQueue::new()),
            timer_deadline: Local(Cell::new(u64::MAX)),
            in_interrupt: Local(Cell::new(false)),
            space: AtomicPtr::new(core::ptr::null_mut()),
            lazy: AtomicBool::new(false),
            space_generation: Local(Cell::new(0)),
            fpu_owner: Local(Cell::new(core::ptr::null())),
            tlb_requests: AtomicU64::new(0),
            vectors: SpinLock::new([const { None }; DEVICE_VECTORS]),
            interrupts: AtomicU64::new(0),
            switches: AtomicU64::new(0),
            messages: AtomicU64::new(0),
            busy_ns: AtomicU64::new(0),
            idle_ns: AtomicU64::new(0),
            segments: Segments::new(),
            steal: StealClock::new(),
        }
    }

    /// Makes this the state of the calling processor.
    pub fn install(&'static self, id: u32) {
        self.id.store(id, Ordering::Relaxed);
        self.this
            .store(core::ptr::from_ref(self).cast_mut(), Ordering::Relaxed);
        // SAFETY: GS is reserved for this purpose in the kernel; the ring 3
        // value (swapped in on exit) starts as zero.
        unsafe {
            cpu::wrmsr(msr::GS_BASE, core::ptr::from_ref(self) as u64);
            cpu::wrmsr(msr::KERNEL_GS_BASE, 0);
        }
        CPUS[id as usize].store(core::ptr::from_ref(self).cast_mut(), Ordering::Release);
    }

    #[inline]
    pub fn number(&self) -> usize {
        self.id.load(Ordering::Relaxed) as usize
    }

    #[inline]
    pub fn bit(&self) -> u64 {
        1 << self.id.load(Ordering::Relaxed)
    }
}

static BOOT_CPU: PerCpu = PerCpu::new();
static CPUS: [AtomicPtr<PerCpu>; MAX_CPUS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];
/// Processors that schedule threads.
pub static ONLINE: AtomicU64 = AtomicU64::new(0);

/// First thing the boot processor does: locks and logging rely on it.
pub fn init_boot() {
    BOOT_CPU.install(0);
}

/// State for another processor, installed by that processor itself.
pub fn allocate(id: usize, apic_id: u32) -> &'static PerCpu {
    assert!(id < MAX_CPUS);
    let cpu = Box::leak(Box::new(PerCpu::new()));
    cpu.id.store(id as u32, Ordering::Relaxed);
    cpu.apic_id.store(apic_id, Ordering::Relaxed);
    cpu
}

/// State of the calling processor. Meaningful only while the caller cannot
/// migrate, i.e. with interrupts off.
#[inline(always)]
pub fn this() -> &'static PerCpu {
    let pointer: *const PerCpu;
    // SAFETY: GS points to the installed state for the whole life of the
    // kernel on this processor.
    unsafe {
        asm!("mov {}, gs:[0]", out(reg) pointer, options(nostack, preserves_flags, readonly));
        &*pointer
    }
}

/// Running thread, null before the scheduler starts. One instruction, so the
/// result is right even when the caller migrates.
#[inline(always)]
pub fn current_ptr() -> *const Thread {
    let pointer: *const Thread;
    // SAFETY: as in `this`; offset 8 is `current`.
    unsafe {
        asm!("mov {}, gs:[{offset}]", out(reg) pointer,
             offset = const core::mem::offset_of!(PerCpu, current),
             options(nostack, preserves_flags, readonly));
    }
    pointer
}

#[inline]
pub fn get(id: usize) -> Option<&'static PerCpu> {
    let pointer = CPUS.get(id)?.load(Ordering::Acquire);
    // SAFETY: published states are static or leaked.
    unsafe { pointer.as_ref() }
}

/// All processors that have started.
pub fn all() -> impl Iterator<Item = &'static PerCpu> {
    (0..MAX_CPUS)
        .filter_map(get)
        .filter(|c| c.online.load(Ordering::Acquire))
}

/// The processors in a bit mask.
pub fn of(mut mask: u64) -> impl Iterator<Item = &'static PerCpu> {
    core::iter::from_fn(move || {
        let id = mask.trailing_zeros();
        if id == 64 {
            return None;
        }
        mask &= mask - 1;
        Some(get(id as usize).expect("masks name started processors"))
    })
}

pub fn current_apic_id() -> u32 {
    Pinned::new().cpu().apic_id.load(Ordering::Relaxed)
}

pub fn count() -> u32 {
    ONLINE.load(Ordering::Relaxed).count_ones()
}

/// Keeps the caller on its processor.
pub struct Pinned(bool);

impl Pinned {
    #[inline]
    pub fn new() -> Self {
        Pinned(cpu::interrupts_disable())
    }
    #[inline]
    pub fn cpu(&self) -> &'static PerCpu {
        this()
    }
}

impl Drop for Pinned {
    #[inline]
    fn drop(&mut self) {
        cpu::interrupts_restore(self.0);
    }
}
