//! Copying between the kernel and ring 3.
//!
//! The copy loop is the only code that touches ring 3 addresses. A fault in
//! it first tries to repair the mapping (memory is filled on first touch) and
//! otherwise continues at the landing point, which reports the failure.

use core::arch::global_asm;
use core::mem::{MaybeUninit, size_of};

use synordel_abi::{Error, Result, USER_END};

use super::cpu;

global_asm!(
    r#"
    .section .text
    .p2align 4
# copy_user(rdi = destination, rsi = source, rdx = length) -> rax = 0 | 1
    .global copy_user
copy_user:
    stac
.Lcopy_start:
    cmp rdx, 512
    jae 3f
    mov rcx, rdx
    shr rcx, 3
    jz 2f
6:  mov rax, [rsi]
    mov [rdi], rax
    add rsi, 8
    add rdi, 8
    dec rcx
    jnz 6b
2:  and edx, 7
    jz 4f
5:  mov al, [rsi]
    mov [rdi], al
    inc rsi
    inc rdi
    dec edx
    jnz 5b
    jmp 4f
3:  mov rcx, rdx
    rep movsb
4:
.Lcopy_end:
    clac
    xor eax, eax
    ret
.Lcopy_failed:
    clac
    mov eax, 1
    ret

    .section .ex_table, "a"
    .quad .Lcopy_start, .Lcopy_end, .Lcopy_failed
    .text
    "#
);

unsafe extern "C" {
    fn copy_user(destination: *mut u8, source: *const u8, length: usize) -> u64;
    static __ex_table_start: u8;
    static __ex_table_end: u8;
}

/// Where to continue after an unrepairable fault at `rip`, if that is a place
/// where faults are expected.
pub fn landing(rip: u64) -> Option<u64> {
    // SAFETY: the linker script frames an array of three-word records.
    let table = unsafe {
        let start = (&raw const __ex_table_start).cast::<[u64; 3]>();
        let end = (&raw const __ex_table_end).cast::<[u64; 3]>();
        core::slice::from_raw_parts(start, end.offset_from(start) as usize)
    };
    table
        .iter()
        .find(|e| (e[0]..e[1]).contains(&rip))
        .map(|e| e[2])
}

/// Checks that a range lies in the ring 3 half.
#[inline]
pub fn check(address: u64, len: usize) -> Result<()> {
    match address.checked_add(len as u64) {
        Some(end) if end <= USER_END => Ok(()),
        _ => Err(Error::Fault),
    }
}

/// # Safety
/// `destination` must be valid for writing `len` bytes.
unsafe fn copy_in(destination: *mut u8, address: u64, len: usize) -> Result<()> {
    check(address, len)?;
    debug_assert!(cpu::interrupts_enabled(), "user copy with interrupts off");
    // SAFETY: the source is checked to be a ring 3 address, faults are
    // caught; the destination is the caller's promise.
    match unsafe { copy_user(destination, address as *const u8, len) } {
        0 => Ok(()),
        _ => Err(Error::Fault),
    }
}

pub fn copy_from_user(destination: &mut [u8], address: u64) -> Result<()> {
    // SAFETY: the slice is writable.
    unsafe { copy_in(destination.as_mut_ptr(), address, destination.len()) }
}

/// Like [`copy_from_user`] for memory that is not initialised yet. On success
/// every byte has been written.
pub fn copy_from_user_uninit(destination: &mut [MaybeUninit<u8>], address: u64) -> Result<()> {
    // SAFETY: the slice is writable.
    unsafe { copy_in(destination.as_mut_ptr().cast(), address, destination.len()) }
}

pub fn copy_to_user(address: u64, source: &[u8]) -> Result<()> {
    check(address, source.len())?;
    debug_assert!(cpu::interrupts_enabled(), "user copy with interrupts off");
    // SAFETY: the destination is checked to be a ring 3 address, faults are
    // caught.
    match unsafe { copy_user(address as *mut u8, source.as_ptr(), source.len()) } {
        0 => Ok(()),
        _ => Err(Error::Fault),
    }
}

/// Plain interface structures: every bit pattern is valid and there is no
/// padding that could carry kernel memory to ring 3.
///
/// # Safety
/// Both properties must hold.
pub unsafe trait Plain: Copy {}

macro_rules! plain {
    ($($ty:ty),* $(,)?) => {
        // SAFETY: integers, or `repr(C)` structures of integers and raw
        // pointers whose fields fill them completely.
        $(unsafe impl Plain for $ty {})*
    };
}
plain!(
    u8,
    u32,
    u64,
    synordel_abi::RawHandle,
    [synordel_abi::RawHandle; 2],
    synordel_abi::HandleInfo,
    synordel_abi::ReadInfo,
    synordel_abi::DomainOptions,
    synordel_abi::Profile,
    synordel_abi::CallArgs,
    synordel_abi::Packet,
    synordel_abi::MsiInfo,
    synordel_abi::DomainStats,
    synordel_abi::SystemStats,
    synordel_abi::CpuStats,
    synordel_abi::boot::InitMessage,
);

pub fn bytes_of<T: Plain>(value: &T) -> &[u8] {
    // SAFETY: `Plain` has no uninitialised bytes.
    unsafe { core::slice::from_raw_parts(core::ptr::from_ref(value).cast(), size_of::<T>()) }
}

pub fn read<T: Plain>(address: u64) -> Result<T> {
    let mut value = MaybeUninit::<T>::uninit();
    // SAFETY: `value` is writable; on success all bytes are written and any
    // pattern is a valid `T`.
    unsafe {
        copy_in(value.as_mut_ptr().cast(), address, size_of::<T>())?;
        Ok(value.assume_init())
    }
}

pub fn write<T: Plain>(address: u64, value: &T) -> Result<()> {
    copy_to_user(address, bytes_of(value))
}
