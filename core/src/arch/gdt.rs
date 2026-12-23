//! Segments and task state. One table and one TSS per processor.

use core::arch::asm;
use core::cell::UnsafeCell;
use core::mem::size_of;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
/// `sysret` derives both ring 3 selectors from one base, data before code.
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
const TSS: u16 = 0x28;

/// Interrupt stack table slots (1-based as in the IDT).
pub const IST_DOUBLE_FAULT: u8 = 1;
pub const IST_NMI: u8 = 2;
pub const IST_MACHINE_CHECK: u8 = 3;
pub const IST_COUNT: usize = 3;

#[repr(C, packed(4))]
struct TaskState {
    _reserved0: u32,
    rsp0: u64,
    _rsp12: [u64; 2],
    _reserved1: u64,
    ist: [u64; 7],
    _reserved2: u64,
    _reserved3: u16,
    io_map: u16,
}

#[repr(C, align(16))]
pub struct Segments {
    gdt: UnsafeCell<[u64; 7]>,
    tss: UnsafeCell<TaskState>,
}

// SAFETY: written only by the owning processor (with interrupts off).
unsafe impl Sync for Segments {}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u64,
}

impl Segments {
    pub const fn new() -> Self {
        Segments {
            gdt: UnsafeCell::new([0; 7]),
            tss: UnsafeCell::new(TaskState {
                _reserved0: 0,
                rsp0: 0,
                _rsp12: [0; 2],
                _reserved1: 0,
                ist: [0; 7],
                _reserved2: 0,
                _reserved3: 0,
                // Beyond the limit: no I/O permission map, ring 3 has none.
                io_map: size_of::<TaskState>() as u16,
            }),
        }
    }

    /// Fills and loads the tables on the calling processor.
    pub fn load(&'static self, ist_tops: [u64; IST_COUNT]) {
        // SAFETY: called once per processor on its own tables before they
        // are in use; descriptors follow the architecture manual.
        unsafe {
            let tss = self.tss.get();
            for (i, top) in ist_tops.into_iter().enumerate() {
                (*tss).ist[i] = top;
            }
            let base = tss as u64;
            let limit = size_of::<TaskState>() as u64 - 1;
            *self.gdt.get() = [
                0,
                0x00af_9b00_0000_ffff, // ring 0 code, long mode
                0x00cf_9300_0000_ffff, // ring 0 data
                0x00cf_f300_0000_ffff, // ring 3 data
                0x00af_fb00_0000_ffff, // ring 3 code, long mode
                limit
                    | (base & 0xff_ffff) << 16
                    | 0x89 << 40
                    | (limit >> 16 & 0xf) << 48
                    | (base >> 24 & 0xff) << 56,
                base >> 32,
            ];
            let pointer = TablePointer {
                limit: size_of::<[u64; 7]>() as u16 - 1,
                base: self.gdt.get() as u64,
            };
            asm!(
                "lgdt [{pointer}]",
                "push {code}",
                "lea {tmp}, [rip + 2f]",
                "push {tmp}",
                "retfq",
                "2:",
                "mov ss, {data:x}",
                "mov ds, {data:x}",
                "mov es, {data:x}",
                "mov fs, {zero:x}",
                "mov gs, {zero:x}",
                "ltr {tss:x}",
                pointer = in(reg) &pointer,
                code = in(reg) u64::from(KERNEL_CODE),
                data = in(reg) u32::from(KERNEL_DATA),
                zero = in(reg) 0u32,
                tss = in(reg) u32::from(TSS),
                tmp = out(reg) _,
            );
        }
    }

    /// Stack for interrupts arriving in ring 3.
    #[inline]
    pub fn set_kernel_stack(&self, top: u64) {
        // SAFETY: only the owning processor calls this, interrupts off.
        unsafe { (*self.tss.get()).rsp0 = top };
    }
}
