//! Thin wrappers around privileged instructions and the processor baseline.

use core::arch::asm;
use core::arch::x86_64::__cpuid_count;

pub mod msr {
    pub const APIC_BASE: u32 = 0x1b;
    pub const SPEC_CTRL: u32 = 0x48;
    pub const ARCH_CAPABILITIES: u32 = 0x10a;
    pub const PAT: u32 = 0x277;
    pub const TSC_DEADLINE: u32 = 0x6e0;
    pub const X2APIC: u32 = 0x800;
    pub const EFER: u32 = 0xc000_0080;
    pub const STAR: u32 = 0xc000_0081;
    pub const LSTAR: u32 = 0xc000_0082;
    pub const CSTAR: u32 = 0xc000_0083;
    pub const SFMASK: u32 = 0xc000_0084;
    pub const FS_BASE: u32 = 0xc000_0100;
    pub const GS_BASE: u32 = 0xc000_0101;
    pub const KERNEL_GS_BASE: u32 = 0xc000_0102;
}

/// # Safety
/// The register must exist on this processor.
#[inline(always)]
pub unsafe fn rdmsr(index: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: existence of the register is the caller's promise.
    unsafe {
        asm!("rdmsr", in("ecx") index, out("eax") low, out("edx") high,
             options(nostack, preserves_flags));
    }
    u64::from(high) << 32 | u64::from(low)
}

/// # Safety
/// The register must exist and the value must keep the kernel's invariants.
#[inline(always)]
pub unsafe fn wrmsr(index: u32, value: u64) {
    // SAFETY: see above.
    unsafe {
        asm!("wrmsr", in("ecx") index, in("eax") value as u32,
             in("edx") (value >> 32) as u32, options(nostack, preserves_flags));
    }
}

#[derive(Clone, Copy, Default)]
pub struct Cpuid {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

/// Returns zeros for leaves the processor does not have.
pub fn cpuid(leaf: u32, sub: u32) -> Cpuid {
    #[allow(unused_unsafe)]
    // SAFETY: CPUID exists on every x86-64 processor.
    unsafe {
        let max = __cpuid_count(leaf & 0xc000_0000, 0).eax;
        if leaf > max {
            return Cpuid::default();
        }
        let r = __cpuid_count(leaf, sub);
        Cpuid {
            eax: r.eax,
            ebx: r.ebx,
            ecx: r.ecx,
            edx: r.edx,
        }
    }
}

/// Time stamp counter; may be read early or late by a few instructions.
#[inline(always)]
pub fn rdtsc() -> u64 {
    // SAFETY: reading the counter has no side effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Time stamp counter, not read before earlier loads completed.
#[inline(always)]
pub fn rdtsc_ordered() -> u64 {
    // SAFETY: as above.
    unsafe {
        core::arch::x86_64::_mm_lfence();
        core::arch::x86_64::_rdtsc()
    }
}

#[inline(always)]
pub fn pause() {
    core::hint::spin_loop();
}

macro_rules! control_register {
    ($read:ident, $write:ident, $name:literal) => {
        #[inline(always)]
        pub fn $read() -> u64 {
            let value: u64;
            // SAFETY: reading a control register has no side effects.
            unsafe {
                asm!(concat!("mov {}, ", $name), out(reg) value,
                     options(nostack, preserves_flags));
            }
            value
        }
        /// # Safety
        /// The new value must keep the kernel's mappings and invariants.
        #[inline(always)]
        pub unsafe fn $write(value: u64) {
            // SAFETY: promise of the caller.
            unsafe {
                asm!(concat!("mov ", $name, ", {}"), in(reg) value,
                     options(nostack, preserves_flags));
            }
        }
    };
}
control_register!(read_cr0, write_cr0, "cr0");
control_register!(read_cr3, write_cr3, "cr3");
control_register!(read_cr4, write_cr4, "cr4");

#[inline(always)]
pub fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nostack, preserves_flags)) };
    value
}

#[inline(always)]
pub fn invlpg(address: u64) {
    // SAFETY: dropping a translation never changes what memory means.
    unsafe { asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

/// Turns interrupts off and tells whether they were on.
#[inline(always)]
pub fn interrupts_disable() -> bool {
    let flags: u64;
    // SAFETY: masking interrupts is always allowed in ring 0.
    unsafe { asm!("pushfq", "pop {}", "cli", out(reg) flags) };
    flags & (1 << 9) != 0
}

#[inline(always)]
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: only reads the flags.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(preserves_flags)) };
    flags & (1 << 9) != 0
}

#[inline(always)]
pub fn interrupts_enable() {
    // SAFETY: handlers are installed before anything enables interrupts.
    unsafe { asm!("sti", options(nostack)) };
}

#[inline(always)]
pub fn interrupts_restore(enabled: bool) {
    if enabled {
        interrupts_enable();
    }
}

/// Enables interrupts and halts in one step, so that an interrupt that is
/// already pending ends the halt.
#[inline(always)]
pub fn enable_and_halt() {
    // SAFETY: `sti` takes effect after the following instruction.
    unsafe { asm!("sti", "hlt", options(nostack)) };
}

pub fn has_mwait() -> bool {
    cpuid(1, 0).ecx & (1 << 3) != 0
}

/// Enables interrupts and waits until one arrives or `address` is written.
/// `still` is asked after the monitor is armed, so no write is missed.
pub fn monitor_and_wait(address: *const u8, still: impl Fn() -> bool) {
    // SAFETY: `monitor` only observes the cache line; as above, `sti` covers
    // the following instruction.
    unsafe {
        asm!("monitor", in("rax") address, in("ecx") 0, in("edx") 0,
             options(nostack, preserves_flags));
        if still() {
            asm!("sti", "mwait", in("eax") 0, in("ecx") 0, options(nostack));
        } else {
            asm!("sti", options(nostack));
        }
    }
}

/// Ends all activity on this processor.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: interrupts stay off; an NMI returns into the loop.
        unsafe { asm!("cli", "hlt", options(nostack)) };
    }
}

macro_rules! port_io {
    ($read:ident, $write:ident, $ty:ty, $reg:tt) => {
        /// # Safety
        /// The device behind the port must tolerate the access.
        #[inline(always)]
        pub unsafe fn $read(port: u16) -> $ty {
            let value: $ty;
            // SAFETY: promise of the caller.
            unsafe {
                asm!(concat!("in ", $reg, ", dx"), in("dx") port, out($reg) value,
                     options(nostack, preserves_flags));
            }
            value
        }
        /// # Safety
        /// The device behind the port must tolerate the access.
        #[inline(always)]
        pub unsafe fn $write(port: u16, value: $ty) {
            // SAFETY: promise of the caller.
            unsafe {
                asm!(concat!("out dx, ", $reg), in("dx") port, in($reg) value,
                     options(nostack, preserves_flags));
            }
        }
    };
}
port_io!(inb, outb, u8, "al");
port_io!(inw, outw, u16, "ax");
port_io!(inl, outl, u32, "eax");

/// Ring 3 and system-wide settings that every processor needs.
pub mod cr {
    pub const CR0_MP: u64 = 1 << 1;
    pub const CR0_EM: u64 = 1 << 2;
    pub const CR0_TS: u64 = 1 << 3;
    pub const CR0_NE: u64 = 1 << 5;
    pub const CR0_WP: u64 = 1 << 16;
    pub const CR4_MCE: u64 = 1 << 6;
    pub const CR4_PGE: u64 = 1 << 7;
    pub const CR4_OSFXSR: u64 = 1 << 9;
    pub const CR4_OSXMMEXCPT: u64 = 1 << 10;
    pub const CR4_UMIP: u64 = 1 << 11;
    pub const CR4_FSGSBASE: u64 = 1 << 16;
    pub const CR4_OSXSAVE: u64 = 1 << 18;
    pub const CR4_SMEP: u64 = 1 << 20;
    pub const CR4_SMAP: u64 = 1 << 21;
}

#[derive(Clone, Copy)]
enum Reg {
    Ebx,
    Ecx,
    Edx,
}

struct Feature {
    name: &'static str,
    leaf: u32,
    reg: Reg,
    bit: u32,
}

const fn feature(name: &'static str, leaf: u32, reg: Reg, bit: u32) -> Feature {
    Feature {
        name,
        leaf,
        reg,
        bit,
    }
}

/// x86-64-v3 plus what the kernel itself needs.
const REQUIRED: &[Feature] = &[
    feature("SSE3", 1, Reg::Ecx, 0),
    feature("SSSE3", 1, Reg::Ecx, 9),
    feature("FMA", 1, Reg::Ecx, 12),
    feature("CMPXCHG16B", 1, Reg::Ecx, 13),
    feature("SSE4.1", 1, Reg::Ecx, 19),
    feature("SSE4.2", 1, Reg::Ecx, 20),
    feature("MOVBE", 1, Reg::Ecx, 22),
    feature("POPCNT", 1, Reg::Ecx, 23),
    feature("XSAVE", 1, Reg::Ecx, 26),
    feature("AVX", 1, Reg::Ecx, 28),
    feature("F16C", 1, Reg::Ecx, 29),
    feature("PGE", 1, Reg::Edx, 13),
    feature("PAT", 1, Reg::Edx, 16),
    feature("BMI1", 7, Reg::Ebx, 3),
    feature("AVX2", 7, Reg::Ebx, 5),
    feature("SMEP", 7, Reg::Ebx, 7),
    feature("BMI2", 7, Reg::Ebx, 8),
    feature("SMAP", 7, Reg::Ebx, 20),
    feature("LZCNT", 0x8000_0001, Reg::Ecx, 5),
    feature("SYSCALL", 0x8000_0001, Reg::Edx, 11),
    feature("NX", 0x8000_0001, Reg::Edx, 20),
];

fn present(f: &Feature) -> bool {
    let r = cpuid(f.leaf, 0);
    let word = match f.reg {
        Reg::Ebx => r.ebx,
        Reg::Ecx => r.ecx,
        Reg::Edx => r.edx,
    };
    word & (1 << f.bit) != 0
}

pub fn is_virtual() -> bool {
    cpuid(1, 0).ecx & (1 << 31) != 0
}

/// Whether ring 3 can read kernel memory speculatively (Meltdown) on this
/// processor. Other makers than Intel are not affected.
pub fn leaks_kernel_memory() -> bool {
    let vendor = cpuid(0, 0);
    if (vendor.ebx, vendor.edx, vendor.ecx) != (0x756e_6547, 0x4965_6e69, 0x6c65_746e) {
        return false;
    }
    // SAFETY: the register exists if the bit says so.
    let immune =
        cpuid(7, 0).edx & (1 << 29) != 0 && unsafe { rdmsr(msr::ARCH_CAPABILITIES) } & 1 != 0;
    !immune
}

pub fn has_invariant_tsc() -> bool {
    cpuid(0x8000_0007, 0).edx & (1 << 8) != 0
}

pub fn has_huge_pages() -> bool {
    cpuid(0x8000_0001, 0).edx & (1 << 26) != 0
}

pub fn has_x2apic() -> bool {
    cpuid(1, 0).ecx & (1 << 21) != 0
}

pub fn has_tsc_deadline() -> bool {
    cpuid(1, 0).ecx & (1 << 24) != 0
}

/// Physical address width in bits.
pub fn physical_bits() -> u32 {
    let bits = cpuid(0x8000_0008, 0).eax & 0xff;
    if bits == 0 { 36 } else { bits }
}

/// Names of missing baseline features. A virtual machine without the
/// invariant TSC flag is accepted (the hypervisor keeps the rate constant),
/// real hardware is not.
pub fn missing_features() -> impl Iterator<Item = &'static str> {
    let tsc = !has_invariant_tsc() && !is_virtual();
    REQUIRED
        .iter()
        .filter(|f| !present(f))
        .map(|f| f.name)
        .chain(tsc.then_some("invariant TSC"))
}

/// Control registers and memory types of the calling processor. Requires the
/// features checked by [`missing_features`].
pub fn init_control() {
    // SAFETY: only enables protections and state management the baseline
    // check has confirmed; all kernel code is prepared for them.
    unsafe {
        let mut cr0 = read_cr0();
        cr0 &= !(cr::CR0_EM | cr::CR0_TS);
        cr0 |= cr::CR0_MP | cr::CR0_NE | cr::CR0_WP;
        write_cr0(cr0);

        let mut cr4 = read_cr4();
        cr4 |= cr::CR4_MCE
            | cr::CR4_PGE
            | cr::CR4_OSFXSR
            | cr::CR4_OSXMMEXCPT
            | cr::CR4_OSXSAVE
            | cr::CR4_SMEP
            | cr::CR4_SMAP;
        if cpuid(7, 0).ecx & (1 << 2) != 0 {
            cr4 |= cr::CR4_UMIP;
        }
        // Ring 3 must not be able to load a kernel-like GS base: the entry
        // path of non-maskable exceptions tells the two apart by its sign.
        cr4 &= !cr::CR4_FSGSBASE;
        write_cr4(cr4);

        // Index 0 write-back, 1 write-combining, 2 uncached-, 3 uncached;
        // 4..7 repeat, so the page size bit never matters.
        wrmsr(msr::PAT, 0x0007_0106_0007_0106);

        // Enhanced IBRS: set once, protects kernel branches from ring 3.
        if cpuid(7, 0).edx & (1 << 29) != 0 && rdmsr(msr::ARCH_CAPABILITIES) & 2 != 0 {
            wrmsr(msr::SPEC_CTRL, rdmsr(msr::SPEC_CTRL) | 1);
        }
    }
}
