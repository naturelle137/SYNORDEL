//! Entry from and return to ring 3.

use core::arch::{global_asm, naked_asm};

use super::cpu::{self, msr};
use super::gdt;
use super::percpu::PerCpu;

/// Interrupt, trap, direction, alignment check, nested task, I/O privilege:
/// all cleared on entry.
const ENTRY_MASK: u64 = 1 << 8 | 1 << 9 | 1 << 10 | 3 << 12 | 1 << 14 | 1 << 18;

unsafe extern "C" {
    fn syscall_entry();
}

/// Status in rax, value in rdx: the C ABI returns two words exactly there.
#[repr(C)]
pub struct Return {
    pub status: u64,
    pub value: u64,
}

// Interrupts are off until the thread's kernel stack is loaded; non-maskable
// exceptions have their own stacks. The dispatcher returns with interrupts
// off again. rbx, rbp and r12..r15 are preserved by the compiled code.
//
// `sysretq` with a non-canonical rcx faults in ring 0 on a ring 3 stack.
// Nothing can be mapped in the last page below the hole, so this cannot
// happen; the test on bit 47 makes the guarantee local to these lines.
global_asm!(
    r#"
    .section .text
    .p2align 6
    .global syscall_entry
syscall_entry:
    swapgs
    mov gs:[{user_rsp}], rsp
    mov rsp, gs:[{kernel_rsp}]
    push qword ptr gs:[{user_rsp}]
    push rcx
    push r11
    push rdi
    push rsi
    push r8
    push r9
    push r10
    sub rsp, 8
    push rax
    mov rcx, r10
    sti
    call {dispatch}
    add rsp, 16
    pop r10
    pop r9
    pop r8
    pop rsi
    pop rdi
    pop r11
    pop rcx
    bt rcx, 47
    jc 2f
    pop rsp
    swapgs
    sysretq
2:  mov rdi, rcx
    call {bad_return}
    ud2
    "#,
    user_rsp = const core::mem::offset_of!(PerCpu, user_rsp),
    kernel_rsp = const core::mem::offset_of!(PerCpu, kernel_rsp),
    dispatch = sym crate::syscall::dispatch,
    bad_return = sym crate::syscall::bad_return,
);

/// Programs the system call registers of the calling processor.
pub fn init() {
    // SAFETY: selectors match the table loaded by `gdt`, the entry point is
    // prepared for the masked flags.
    unsafe {
        // With the privilege bits: `sysret` of Intel sets them in both
        // selectors, that of AMD leaves them as they are for the stack. The
        // next `iretq` to ring 3 would fault in the kernel.
        let user_base = u64::from(gdt::USER_DATA) - 8;
        cpu::wrmsr(
            msr::STAR,
            user_base << 48 | u64::from(gdt::KERNEL_CODE) << 32,
        );
        cpu::wrmsr(msr::LSTAR, syscall_entry as *const () as u64);
        cpu::wrmsr(msr::CSTAR, 0);
        cpu::wrmsr(msr::SFMASK, ENTRY_MASK);
        cpu::wrmsr(msr::EFER, cpu::rdmsr(msr::EFER) | 1);
    }
}

/// Whether `sysret` makes exactly the ring 3 selectors on processors of every
/// maker, computed as AMD does.
pub fn returns_to_ring_3() -> bool {
    // SAFETY: `init` has programmed the register.
    let base = unsafe { cpu::rdmsr(msr::STAR) } >> 48;
    base + 8 == u64::from(gdt::USER_DATA) && base + 16 == u64::from(gdt::USER_CODE)
}

/// First entry of a thread into ring 3 with all other registers cleared.
///
/// # Safety
/// Interrupts are off, the thread's address space, TLS base and extended
/// state are loaded, `rip` and `rsp` are below `USER_END`.
#[unsafe(naked)]
pub unsafe extern "C" fn enter_user(rip: u64, rsp: u64, arg0: u64, arg1: u64) -> ! {
    naked_asm!(
        "mov eax, {data}",
        "push rax",
        "push rsi",
        "push 0x202",
        "push {code}",
        "push rdi",
        "mov ds, eax",
        "mov es, eax",
        "mov rdi, rdx",
        "mov rsi, rcx",
        "xor eax, eax",
        "xor ebx, ebx",
        "xor ecx, ecx",
        "xor edx, edx",
        "xor ebp, ebp",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r11d, r11d",
        "xor r12d, r12d",
        "xor r13d, r13d",
        "xor r14d, r14d",
        "xor r15d, r15d",
        "swapgs",
        "iretq",
        data = const gdt::USER_DATA,
        code = const gdt::USER_CODE,
    )
}
