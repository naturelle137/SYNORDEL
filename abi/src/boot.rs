//! Contract between the UEFI loader and Synordel Core, and between Core and
//! the first component (`init`).

pub const BOOT_MAGIC: u64 = 0x4c45_4452_4f4e_5953; // "SYNORDEL"
pub const BOOT_VERSION: u32 = 1;

/// All physical memory is mapped here (writable, non-executable) when the
/// kernel is entered.
pub const PHYSICAL_MAP_BASE: u64 = 0xffff_8000_0000_0000;
/// Link address of the kernel image.
pub const KERNEL_BASE: u64 = 0xffff_ffff_8000_0000;

/// Passed by the loader in rdi (address inside the physical map). The kernel
/// is entered with interrupts off, on a loader stack of at least 64 KiB, in
/// long mode with NX enabled and with only `PHYSICAL_MAP_BASE`, the kernel
/// image (W^X) and an identity map of the hand-over code present.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    pub memory_region_count: u32,
    /// Physical address of an array of [`MemoryRegion`], sorted, disjoint.
    pub memory_regions: u64,
    pub framebuffer: Framebuffer,
    /// Physical address of the ACPI 2.0 RSDP.
    pub acpi_rsdp: u64,
    /// The system bundle (see [`crate::bundle`]).
    pub bundle_base: u64,
    pub bundle_size: u64,
    pub kernel_base: u64,
    pub kernel_size: u64,
    /// UTC from the firmware clock.
    pub unix_time: u64,
    /// UTF-8 command line from the boot entry.
    pub command_line: u64,
    pub command_line_len: u64,
    /// Entropy gathered from the firmware RNG, zero if unavailable.
    pub entropy: [u8; 32],
    /// Number of the booted system generation.
    pub generation: u32,
    pub _reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRegion {
    pub base: u64,
    pub size: u64,
    pub kind: u32,
    pub _reserved: u32,
}

pub mod memory_kind {
    pub const USABLE: u32 = 0;
    /// Kernel image, boot info, page tables, bundle: keep.
    pub const BOOT: u32 = 1;
    /// Loader code/stack: usable once the kernel runs on its own.
    pub const LOADER_RECLAIMABLE: u32 = 2;
    pub const ACPI_RECLAIMABLE: u32 = 3;
    pub const ACPI_NVS: u32 = 4;
    pub const RESERVED: u32 = 5;
    pub const MMIO: u32 = 6;
}

/// Linear framebuffer, 32 bits per pixel.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Framebuffer {
    pub base: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: u32,
    /// 0 = B8G8R8X8, 1 = R8G8B8X8.
    pub format: u32,
}

/// The kernel starts `init` with a startup channel holding one message: these
/// bytes plus the handles in the order of [`init_handle`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InitMessage {
    pub magic: u64,
    pub version: u32,
    pub generation: u32,
    pub framebuffer: Framebuffer,
    pub acpi_rsdp: u64,
    /// ACPI MCFG: PCI Express configuration space of segment 0.
    pub pcie_ecam_base: u64,
    pub pcie_first_bus: u32,
    pub pcie_last_bus: u32,
    pub command_line_len: u32,
    pub _reserved: u32,
    pub command_line: [u8; 256],
}

pub mod init_handle {
    /// Authority with all bits.
    pub const AUTHORITY: usize = 0;
    /// Read/execute memory with the system bundle.
    pub const BUNDLE: usize = 1;
    /// Write-combining memory over the framebuffer (invalid if headless).
    pub const FRAMEBUFFER: usize = 2;
    pub const COUNT: usize = 3;
}
