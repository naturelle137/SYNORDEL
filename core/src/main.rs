//! Synordel Core: the kernel. Mechanisms only: typed objects behind
//! capabilities, memory, scheduling, IPC, interrupts. Overview in
//! `core/README.md`, binary interface in `abi/`.
#![no_std]
#![no_main]
// `Arc::try_new` and `Box::try_new`: ring 3 must not be able to exhaust the
// kernel heap into an abort.
#![feature(allocator_ext)]

extern crate alloc;

mod arch;
mod elf;
mod font;
mod init;
mod log;
mod mm;
mod object;
mod panic;
mod random;
mod sched;
mod screen;
mod selftest;
mod sync;
mod syscall;

use alloc::string::String;
use alloc::vec::Vec;
use core::arch::naked_asm;
use core::cell::UnsafeCell;
use core::fmt::Write;

use synordel_abi::Class;
use synordel_abi::boot::{BOOT_MAGIC, BOOT_VERSION, BootInfo, MemoryRegion, memory_kind};

use arch::acpi::Platform;
use arch::{acpi, apic, cpu, ioapic, percpu, power, smp, time, trap};
use mm::{frames, heap, paging, physical_to_virtual};
use sched::Thread;
use sched::budget::Effective;
use sync::Once;

const BOOT_STACK: usize = 64 * 1024;

/// First stack of the boot processor, later that of its idle thread.
#[repr(C, align(16))]
struct Stack(UnsafeCell<[u8; BOOT_STACK]>);

// SAFETY: used by one processor only.
unsafe impl Sync for Stack {}

static STACK: Stack = Stack(UnsafeCell::new([0; BOOT_STACK]));
static PLATFORM: Once<Platform> = Once::new();

/// Entered by the loader with rdi = `BootInfo`; changes to a stack that the
/// kernel owns.
#[unsafe(naked)]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
unsafe extern "C" fn _start() -> ! {
    naked_asm!(
        "lea rsp, [rip + {stack} + {size}]",
        "xor ebp, ebp",
        "cld",
        "call {start}",
        "ud2",
        stack = sym STACK,
        size = const BOOT_STACK,
        start = sym start,
    )
}

extern "C" fn start(info: *const BootInfo) -> ! {
    percpu::init_boot();
    log::serial::init();
    // SAFETY: the loader passes a pointer into the physical map.
    let info = unsafe { &*info };
    assert!(
        info.magic == BOOT_MAGIC && info.version == BOOT_VERSION,
        "unknown loader"
    );
    log!(
        "Synordel Core {}, generation {}",
        env!("CARGO_PKG_VERSION"),
        info.generation
    );

    // SAFETY: address and count come from the loader.
    let regions = unsafe {
        core::slice::from_raw_parts(
            physical_to_virtual(info.memory_regions).cast::<MemoryRegion>(),
            info.memory_region_count as usize,
        )
    };
    trap::init();
    trap::load();
    frames::init(regions);
    paging::init(regions);
    // SAFETY: as above.
    let command_line = unsafe {
        core::slice::from_raw_parts(
            physical_to_virtual(info.command_line),
            info.command_line_len as usize,
        )
    };
    let boot = init::set_boot(init::Boot {
        info: *info,
        regions: regions.to_vec(),
        command_line: String::from_utf8_lossy(command_line).into_owned(),
    });
    screen::init(&boot.info.framebuffer);
    require_features();

    cpu::init_control();
    random::init(&boot.info.entropy, boot.info.unix_time);
    let mut found = acpi::read(boot.info.acpi_rsdp);
    power::init(core::mem::take(&mut found.power));
    let platform = PLATFORM.set(found);
    init::protect_controllers(platform);
    time::init(platform, boot.info.unix_time);
    ioapic::init(platform);
    apic::init(platform.local_apic);
    let this = percpu::get(0).expect("installed first");
    smp::init_processor(this, 0);
    apic::calibrate();

    sched::init();
    let main = Thread::new_kernel("main", Effective::level(Class::Interactive, 8), main, 0)
        .expect("memory for the first thread");
    let idle = sched::boot_idle();
    sched::start_first(this, main);
    sched::run(this, idle)
}

/// Refuses processors below the baseline with a message people can read.
fn require_features() {
    let missing: Vec<&str> = cpu::missing_features().collect();
    if missing.is_empty() {
        if !cpu::has_invariant_tsc() {
            log!("cpu: the hypervisor does not promise a constant clock rate");
        }
        if cpu::leaks_kernel_memory() {
            log!("cpu: affected by Meltdown, programs could read kernel memory");
        }
        return;
    }
    let list = missing.join(", ");
    log!("cpu: missing {list}");
    if let Some(mut page) = screen::Page::open("This processor is not supported") {
        let _ = writeln!(
            page,
            "Synordel needs an x86-64-v3 processor (2013 or later)."
        );
        let _ = writeln!(page, "Missing: {list}");
        let _ = writeln!(
            page,
            "\nIn a virtual machine, pass the host processor through."
        );
    }
    if init::is_test() {
        power::exit_test(false);
    }
    cpu::halt_forever();
}

/// First thread: everything that needs a running scheduler.
fn main(_: usize) {
    let boot_regions = init::regions();
    smp::start_others(&PLATFORM, boot_regions);
    // The loader's stack and tables are not in use any more.
    for region in boot_regions
        .iter()
        .filter(|r| r.kind == memory_kind::LOADER_RECLAIMABLE)
    {
        frames::add_region(region.base, region.size);
    }
    let usage = frames::usage();
    log!(
        "memory: {} MiB, {} MiB free, kernel heap {} KiB",
        usage.total >> 20,
        usage.free >> 20,
        heap::held() >> 10
    );
    if let Some(kind) = init::value_of("core-crash") {
        selftest::crash(kind);
    }
    if init::has_word("core-selftest") {
        power::exit_test(selftest::run());
    }
    // Without the thread, components send their lines themselves.
    if let Err(error) = log::writer::start() {
        log!("log: no thread for the serial port: {error:?}");
    }
    if let Err(reason) = init::start(&PLATFORM) {
        panic!("cannot start init: {reason}");
    }
}
