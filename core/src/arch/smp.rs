//! Starting the other processors.

use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::boot::{MemoryRegion, memory_kind};

use super::acpi::Platform;
use super::percpu::{self, MAX_CPUS, PerCpu};
use super::{apic, cpu, fpu, gdt, syscall, time, trap};
use crate::mm::{PAGE, frames, paging, physical_to_virtual};
use crate::sched;

// Copied to a page below 1 MiB. A processor starts there in real mode with
// cs = page / 16. It loads tables that map the page itself and the kernel,
// goes through protected into long mode and calls `processor_main`.
global_asm!(
    r#"
    .section .rodata
    .global smp_code
    .global smp_code_end
    .global smp_gdt_pointer
    .global smp_far32
    .global smp_far64
    .global smp_root
    .global smp_stack
    .global smp_argument
    .global smp_entry
    .code16
smp_code:
    cli
    cld
    movw %cs, %ax
    movw %ax, %ds
    xorl %ebx, %ebx
    movw %ax, %bx
    shll $4, %ebx
    lgdtl (smp_gdt_pointer - smp_code)
    movl %cr0, %eax
    orl $1, %eax
    movl %eax, %cr0
    ljmpl *(smp_far32 - smp_code)

    .code32
smp_32:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movl $0x20, %eax
    movl %eax, %cr4
    movl (smp_root - smp_code)(%ebx), %eax
    movl %eax, %cr3
    movl $0xc0000080, %ecx
    rdmsr
    orl $0x900, %eax
    wrmsr
    movl %cr0, %eax
    andl $0x9fffffff, %eax
    orl $0x80010001, %eax
    movl %eax, %cr0
    ljmpl *(smp_far64 - smp_code)(%ebx)

    .code64
smp_64:
    movq (smp_stack - smp_code)(%rbx), %rsp
    movq (smp_argument - smp_code)(%rbx), %rdi
    movq (smp_entry - smp_code)(%rbx), %rax
    xorl %ebp, %ebp
    callq *%rax
    ud2

    .p2align 3
smp_gdt:
    .quad 0
    .quad 0x00cf9b000000ffff
    .quad 0x00cf93000000ffff
    .quad 0x00af9b000000ffff
smp_gdt_pointer:
    .word 31
    .long smp_gdt - smp_code
smp_far32:
    .long smp_32 - smp_code
    .word 0x08
smp_far64:
    .long smp_64 - smp_code
    .word 0x18
    .p2align 3
smp_root:
    .quad 0
smp_stack:
    .quad 0
smp_argument:
    .quad 0
smp_entry:
    .quad 0
smp_code_end:
    .code64
    .text
    "#,
    options(att_syntax)
);

unsafe extern "C" {
    static smp_code: u8;
    static smp_code_end: u8;
    static smp_gdt_pointer: u8;
    static smp_far32: u8;
    static smp_far64: u8;
    static smp_root: u8;
    static smp_stack: u8;
    static smp_argument: u8;
    static smp_entry: u8;
}

/// Interrupt stacks of one processor, never freed.
fn interrupt_stacks() -> [u64; gdt::IST_COUNT] {
    const ORDER: usize = 2;
    [(); gdt::IST_COUNT].map(|()| {
        let block = frames::allocate(ORDER).expect("memory for interrupt stacks");
        physical_to_virtual(block) as u64 + (PAGE << ORDER)
    })
}

/// Everything a processor needs before it can run threads. The boot
/// processor calls it as well.
pub fn init_processor(this: &'static PerCpu, id: u32) {
    this.segments.load(interrupt_stacks());
    // Loading the segments has cleared the GS base.
    this.install(id);
    trap::load();
    syscall::init();
    fpu::init();
    apic::init_local();
    this.steal.enable();
    this.apic_id.store(apic::id(), Ordering::Relaxed);
}

/// Written by a new processor to compare the clocks.
static CLOCK_REQUEST: AtomicU64 = AtomicU64::new(0);
static CLOCK_ANSWER: AtomicU64 = AtomicU64::new(0);

extern "C" fn processor_main(this: &'static PerCpu) -> ! {
    cpu::init_control();
    paging::load_kernel();
    init_processor(this, this.id.load(Ordering::Relaxed));
    let expected = u64::from(this.id.load(Ordering::Relaxed));
    CLOCK_ANSWER.store(0, Ordering::Release);
    this.online.store(true, Ordering::Release);
    while CLOCK_REQUEST.load(Ordering::Acquire) != expected {
        cpu::pause();
    }
    CLOCK_ANSWER.store(time::now(), Ordering::Release);
    let idle = sched::take_idle(this);
    sched::run(this, idle)
}

/// Four frames below 1 MiB for the start code and its page tables.
fn low_memory(regions: &[MemoryRegion]) -> Option<u64> {
    let usable = |kind| matches!(kind, memory_kind::USABLE | memory_kind::LOADER_RECLAIMABLE);
    regions.iter().find_map(|r| {
        let base = r.base.max(PAGE);
        let end = (r.base + r.size).min(0xa_0000);
        (usable(r.kind) && base + 4 * PAGE <= end).then_some(base)
    })
}

/// Starts all processors one after the other. Runs in a kernel thread.
pub fn start_others(platform: &Platform, regions: &[MemoryRegion]) {
    let own = percpu::current_apic_id();
    let others = || platform.processors.iter().copied().filter(|id| *id != own);
    if others().next().is_none() {
        return;
    }
    let Some(base) = low_memory(regions) else {
        crate::log!("smp: no free memory below 1 MiB, one processor only");
        return;
    };
    let code = physical_to_virtual(base);
    let offset = |symbol: *const u8| symbol as usize - (&raw const smp_code) as usize;
    // SAFETY: the four frames are unused RAM; all offsets lie in the copy.
    unsafe {
        let len = offset(&raw const smp_code_end);
        assert!(len <= PAGE as usize);
        code.copy_from_nonoverlapping(&raw const smp_code, len);
        let add = |symbol: *const u8, extra: usize| {
            let field = code.add(offset(symbol) + extra).cast::<u32>();
            field.write_unaligned(field.read_unaligned() + base as u32);
        };
        add(&raw const smp_gdt_pointer, 2);
        add(&raw const smp_far32, 0);
        add(&raw const smp_far64, 0);

        let table = |index: u64| physical_to_virtual(base + index * PAGE).cast::<u64>();
        for index in 1..4 {
            table(index).write_bytes(0, 512);
        }
        // The kernel half, and the first 2 MiB where the code itself is.
        let kernel = physical_to_virtual(paging::kernel_root()).cast::<u64>();
        table(1)
            .add(256)
            .copy_from_nonoverlapping(kernel.add(256), 256);
        table(1).write((base + 2 * PAGE) | 3);
        table(2).write((base + 3 * PAGE) | 3);
        table(3).write(0x83);

        let set = |symbol: *const u8, value: u64| {
            code.add(offset(symbol))
                .cast::<u64>()
                .write_unaligned(value);
        };
        set(&raw const smp_root, base + PAGE);
        set(&raw const smp_entry, processor_main as *const () as u64);
        // They wait for the start message afterwards, so the pause that the
        // reset needs is spent only once.
        for apic_id in others() {
            apic::send_init(apic_id);
        }
        sched::sleep(10_000_000);
        for (id, apic_id) in (1..).zip(others()) {
            if id == MAX_CPUS {
                crate::log!("smp: more than {MAX_CPUS} processors, the rest stays off");
                break;
            }
            let this = percpu::allocate(id, apic_id);
            let stack = sched::prepare_idle(this);
            set(&raw const smp_stack, stack);
            set(&raw const smp_argument, core::ptr::from_ref(this) as u64);
            if !start(this, apic_id, (base >> 12) as u8) {
                // It may still wake up and use the start code: leave it alone
                // and do not start any more.
                crate::log!("smp: processor {id} (apic {apic_id}) does not start");
                break;
            }
        }
    }
    crate::log!("smp: {} processors", percpu::count());
}

/// Starts a processor that has been reset.
fn start(this: &'static PerCpu, apic_id: u32, page: u8) -> bool {
    let wait = |ns: u64, step: u64| {
        let end = time::now() + ns;
        while !this.online.load(Ordering::Acquire) {
            if time::now() > end {
                return false;
            }
            sched::sleep(step);
        }
        true
    };
    apic::send_start(apic_id, page);
    // The second message is for old processors that missed the first.
    if !wait(10_000_000, 100_000) {
        apic::send_start(apic_id, page);
        if !wait(5_000_000_000, 1_000_000) {
            return false;
        }
    }
    check_clock(this);
    // Online in the sense of the scheduler.
    while percpu::ONLINE.load(Ordering::Acquire) & this.bit() == 0 {
        cpu::pause();
    }
    true
}

/// Everybody reads the same time stamp counter; make sure of it.
fn check_clock(this: &PerCpu) {
    let before = time::now();
    CLOCK_REQUEST.store(this.id.load(Ordering::Relaxed).into(), Ordering::Release);
    let theirs = loop {
        match CLOCK_ANSWER.load(Ordering::Acquire) {
            0 => cpu::pause(),
            time => break time,
        }
    };
    let after = time::now();
    if theirs < before || theirs > after {
        crate::log!(
            "smp: clock of processor {} differs: {theirs} outside of {before}..{after}",
            this.number()
        );
    }
}
