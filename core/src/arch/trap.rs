//! Interrupt descriptor table, exceptions and interrupt dispatch.

use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use synordel_abi::{USER_END, domain_state};

use super::{apic, cpu, gdt, percpu, usercopy};
use crate::mm::aspace::Access;
use crate::mm::{stack, tlb};
use crate::sched;

/// The masked legacy controllers are moved here so that a stray edge cannot
/// look like an exception.
pub const LEGACY_BASE: u8 = 0x20;
pub const DEVICE_BASE: u8 = 0x30;
pub const DEVICE_VECTORS: usize = 0xc0;
pub const TIMER: u8 = 0xf0;
pub const RESCHEDULE: u8 = 0xf1;
pub const TLB: u8 = 0xf2;
pub const APIC_ERROR: u8 = 0xfe;
pub const SPURIOUS: u8 = 0xff;

const RFLAGS_IF: u64 = 1 << 9;
const RFLAGS_TF: u64 = 1 << 8;

/// Registers as pushed by the entry code.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub rbp: u64,
    pub rbx: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    fn is_from_user(&self) -> bool {
        self.cs & 3 == 3
    }
}

// One 16 byte stub per vector: error code (or 0), vector, common path.
// Non-maskable vectors (NMI, double fault, machine check) can hit the few
// instructions around `swapgs`, where the privilege level does not tell which
// GS base is loaded; they look at the base itself. That is safe because ring
// 3 cannot load a negative base (CR4.FSGSBASE is off).
global_asm!(
    r#"
    .section .text
    .p2align 4
    .global trap_stubs
trap_stubs:
    .set vec, 0
    .rept 256
    .p2align 4
    .if (vec == 8) || ((vec >= 10) && (vec <= 14)) || (vec == 17) || (vec == 21) || (vec == 29) || (vec == 30)
    .else
    pushq $0
    .endif
    pushq $vec
    .if (vec == 2) || (vec == 8) || (vec == 18)
    jmp trap_paranoid
    .else
    jmp trap_common
    .endif
    .set vec, vec + 1
    .endr

    .macro SAVE_REGISTERS
    pushq %rax
    pushq %rcx
    pushq %rdx
    pushq %rsi
    pushq %rdi
    pushq %r8
    pushq %r9
    pushq %r10
    pushq %r11
    pushq %rbx
    pushq %rbp
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    cld
    clac
    .endm

    .macro RESTORE_REGISTERS
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbp
    popq %rbx
    popq %r11
    popq %r10
    popq %r9
    popq %r8
    popq %rdi
    popq %rsi
    popq %rdx
    popq %rcx
    popq %rax
    addq $16, %rsp
    .endm

    .p2align 4
trap_common:
    SAVE_REGISTERS
    testb $3, 144(%rsp)
    jz 1f
    swapgs
1:  lfence
    movq %rsp, %rdi
    callq {dispatch}
    testb $3, 144(%rsp)
    jz 2f
    swapgs
2:  RESTORE_REGISTERS
    iretq

    .p2align 4
trap_paranoid:
    SAVE_REGISTERS
    xorl %ebx, %ebx
    movl $0xc0000101, %ecx
    rdmsr
    testl %edx, %edx
    js 1f
    swapgs
    movl $1, %ebx
1:  lfence
    movq %rsp, %rdi
    callq {fatal}
    testl %ebx, %ebx
    jz 2f
    swapgs
2:  RESTORE_REGISTERS
    iretq
    "#,
    dispatch = sym trap_dispatch,
    fatal = sym trap_nonmaskable,
    options(att_syntax)
);

unsafe extern "C" {
    static trap_stubs: [[u8; 16]; 256];
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Gate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    attributes: u8,
    offset_mid: u16,
    offset_high: u32,
    _reserved: u32,
}

#[repr(C, align(4096))]
struct Idt(UnsafeCell<[Gate; 256]>);

// SAFETY: written once by the boot processor before other processors run.
unsafe impl Sync for Idt {}

static IDT: Idt = Idt(UnsafeCell::new(
    [Gate {
        offset_low: 0,
        selector: 0,
        ist: 0,
        attributes: 0,
        offset_mid: 0,
        offset_high: 0,
        _reserved: 0,
    }; 256],
));

/// Fills the table; boot processor only.
pub fn init() {
    // SAFETY: nobody uses the table yet; the stubs have static life time.
    unsafe {
        let table = &mut *IDT.0.get();
        for (vector, gate) in table.iter_mut().enumerate() {
            let address = (&raw const trap_stubs[vector]) as u64;
            // Interrupt gates; the breakpoint instruction may be used by
            // ring 3 (and then ends the domain with a clear message).
            let dpl = if vector == 3 { 3 } else { 0 };
            *gate = Gate {
                offset_low: address as u16,
                selector: gdt::KERNEL_CODE,
                ist: match vector {
                    2 => gdt::IST_NMI,
                    8 => gdt::IST_DOUBLE_FAULT,
                    18 => gdt::IST_MACHINE_CHECK,
                    _ => 0,
                },
                attributes: 0x8e | dpl << 5,
                offset_mid: (address >> 16) as u16,
                offset_high: (address >> 32) as u32,
                _reserved: 0,
            };
        }
    }
}

/// Loads the table on the calling processor.
pub fn load() {
    #[repr(C, packed)]
    struct Pointer {
        limit: u16,
        base: u64,
    }
    let pointer = Pointer {
        limit: 4095,
        base: IDT.0.get() as u64,
    };
    // SAFETY: the table was filled by `init`.
    unsafe { asm!("lidt [{}]", in(reg) &pointer, options(nostack, preserves_flags)) };
}

fn exception_name(vector: u64) -> &'static str {
    match vector {
        0 => "divide error",
        1 => "debug trap",
        2 => "non-maskable interrupt",
        3 => "breakpoint",
        4 => "overflow",
        5 => "bound range",
        6 => "invalid opcode",
        7 => "device not available",
        8 => "double fault",
        10 => "invalid task state",
        11 => "segment not present",
        12 => "stack fault",
        13 => "general protection",
        14 => "page fault",
        16 => "x87 error",
        17 => "alignment check",
        18 => "machine check",
        19 => "SIMD error",
        21 => "control protection",
        _ => "reserved exception",
    }
}

extern "C" fn trap_dispatch(frame: &mut TrapFrame) {
    match frame.vector as u8 {
        14 => page_fault(frame),
        0..=31 => exception(frame),
        vector => {
            let this = percpu::this();
            this.in_interrupt.set(true);
            interrupt(this, vector);
            this.in_interrupt.set(false);
        }
    }
    if frame.is_from_user() {
        sched::before_user();
    } else if frame.rflags & RFLAGS_IF != 0 {
        // Interrupts were on, so no spin lock is held: free to switch.
        sched::preempt_from_interrupt();
    }
}

fn interrupt(this: &'static percpu::PerCpu, vector: u8) {
    this.interrupts.fetch_add(1, Ordering::Relaxed);
    match vector {
        TIMER => {
            apic::end_of_interrupt();
            sched::timer_interrupt(this);
        }
        // The work is in `need_resched`, checked on the way out.
        RESCHEDULE => apic::end_of_interrupt(),
        TLB => {
            tlb::serve(this);
            apic::end_of_interrupt();
        }
        APIC_ERROR => {
            let status = apic::error_status();
            apic::end_of_interrupt();
            crate::log!("apic: error status {status:#x}");
        }
        SPURIOUS => {}
        // Masked at the controller; only its own spurious interrupt arrives
        // and that needs no acknowledgement.
        LEGACY_BASE..DEVICE_BASE => {}
        _ => {
            let index = usize::from(vector - DEVICE_BASE);
            let target = this.vectors.lock()[index].clone();
            if let Some(interrupt) = target {
                interrupt.fire();
            }
            apic::end_of_interrupt();
        }
    }
}

fn page_fault(frame: &mut TrapFrame) {
    let address = cpu::read_cr2();
    let enabled = frame.rflags & RFLAGS_IF != 0;
    cpu::interrupts_restore(enabled);
    let access = if frame.error & (1 << 4) != 0 {
        Access::Execute
    } else if frame.error & (1 << 1) != 0 {
        Access::Write
    } else {
        Access::Read
    };
    // Bit 3: reserved bit set in a table entry, never repairable.
    let repairable = frame.error & (1 << 3) == 0 && address < USER_END;

    if frame.is_from_user() {
        let result = if repairable {
            sched::current().domain.space.fault(address, access)
        } else {
            Err(synordel_abi::Error::Fault)
        };
        if let Err(error) = result {
            let what = match (error, access) {
                (synordel_abi::Error::NoMemory, _) => "out of memory at first touch",
                (_, Access::Read) => "page fault reading",
                (_, Access::Write) => "page fault writing",
                (_, Access::Execute) => "page fault executing",
            };
            fault_domain(frame, what, Some(address));
        }
    } else if let Some(landing) = usercopy::landing(frame.rip).filter(|_| address < USER_END) {
        // Copying from or to ring 3 memory. With interrupts off (in a kernel
        // self-test) the address space cannot be locked.
        let resolved =
            enabled && repairable && sched::current().domain.space.fault(address, access).is_ok();
        if !resolved {
            frame.rip = landing;
        }
    } else {
        cpu::interrupts_disable();
        fatal(frame, Some(address));
    }
    cpu::interrupts_disable();
}

fn exception(frame: &mut TrapFrame) {
    if frame.is_from_user() {
        cpu::interrupts_enable();
        fault_domain(frame, exception_name(frame.vector), None);
        cpu::interrupts_disable();
    } else if frame.vector == 1 {
        // A single step that ring 3 carried across the system call entry.
        frame.rflags &= !RFLAGS_TF;
    } else {
        fatal(frame, None);
    }
}

/// An exception in ring 3 ends its domain and nothing else.
fn fault_domain(frame: &TrapFrame, what: &str, address: Option<u64>) {
    let thread = sched::current();
    let domain = &thread.domain;
    match address {
        Some(address) => crate::log!(
            "fault: domain \"{}\" ({}) thread \"{}\": {what} address {address:#x} rip {:#x} rsp {:#x} error {:#x}",
            domain.name,
            domain.header.koid,
            thread.name,
            frame.rip,
            frame.rsp,
            frame.error
        ),
        None => crate::log!(
            "fault: domain \"{}\" ({}) thread \"{}\": {what} rip {:#x} rsp {:#x} error {:#x}",
            domain.name,
            domain.header.koid,
            thread.name,
            frame.rip,
            frame.rsp,
            frame.error
        ),
    }
    domain.terminate(domain_state::FAULTED, frame.vector as i32);
}

/// Set by a panicking processor; the NMI it sends stops all others.
pub static STOPPING: AtomicBool = AtomicBool::new(false);

extern "C" fn trap_nonmaskable(frame: &mut TrapFrame) {
    if frame.vector == 2 {
        if STOPPING.load(Ordering::Acquire) {
            cpu::halt_forever();
        }
        // Platform NMI without a known source: count, never lock.
        percpu::this().interrupts.fetch_add(1, Ordering::Relaxed);
        return;
    }
    fatal(frame, (frame.vector == 8).then(cpu::read_cr2));
}

/// Exception in the kernel itself.
fn fatal(frame: &TrapFrame, address: Option<u64>) -> ! {
    crate::panic::stop(frame.rip, frame.rsp, |out| {
        let _ = write!(out, "{} in the kernel", exception_name(frame.vector));
        if let Some(address) = address {
            let _ = write!(out, ", address {address:#x}");
            if stack::is_guard(address) {
                let _ = write!(out, " (stack overflow)");
            }
        }
        let _ = write!(
            out,
            "\nrip {:#x} rsp {:#x} rflags {:#x} error {:#x}\n\
             rax {:#x} rbx {:#x} rcx {:#x} rdx {:#x}\n\
             rsi {:#x} rdi {:#x} rbp {:#x} r8 {:#x}\n\
             r9 {:#x} r10 {:#x} r11 {:#x} r12 {:#x}\n\
             r13 {:#x} r14 {:#x} r15 {:#x}",
            frame.rip,
            frame.rsp,
            frame.rflags,
            frame.error,
            frame.rax,
            frame.rbx,
            frame.rcx,
            frame.rdx,
            frame.rsi,
            frame.rdi,
            frame.rbp,
            frame.r8,
            frame.r9,
            frame.r10,
            frame.r11,
            frame.r12,
            frame.r13,
            frame.r14,
            frame.r15,
        );
    })
}
