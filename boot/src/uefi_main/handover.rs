//! Page tables, `BootInfo` and the jump into Synordel Core.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::mem::size_of;
use core::slice;

use synordel_abi::boot::{
    BOOT_MAGIC, BOOT_VERSION, BootInfo, Framebuffer, KERNEL_BASE, MemoryRegion, PHYSICAL_MAP_BASE,
};
use synordel_boot::elf::{EXECUTE, Image, WRITE};
use synordel_boot::memory::{self, Range};
use synordel_boot::paging::{Frames, MapError, Mapper, NO_EXECUTE, Table, WRITABLE};
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::{MemoryMap, MemoryMapMut};

use super::serial::log;

const PAGE: usize = 4096;
const HUGE: usize = 2 * 1024 * 1024;
const STACK_SIZE: usize = 128 * 1024;
/// Frames for page tables are taken from the firmware in blocks.
const FRAME_BLOCK: usize = 64 * PAGE;

// Offsets inside the first page of the hand-over memory; the regions follow
// in the pages after it.
const GDT_AT: usize = 1024;
const GDT_POINTER_AT: usize = 1056;
const IDT_POINTER_AT: usize = 1072;
const COMMAND_LINE_AT: usize = 2048;
const REGION_PAGES: usize = 32;

/// Memory that must survive until the kernel takes over (`BOOT`).
#[derive(Default)]
pub struct Keep(Vec<Range>);

impl Keep {
    /// Zeroed, page-aligned memory that the kernel will find as `BOOT`.
    pub fn allocate(&mut self, size: usize) -> Result<&'static mut [u8], String> {
        let memory = allocate(size)?;
        self.0.push(Range {
            base: memory.as_ptr() as u64,
            size: memory.len() as u64,
        });
        Ok(memory)
    }
}

/// Zeroed pages; `LOADER_RECLAIMABLE` for the kernel unless kept.
fn allocate(size: usize) -> Result<&'static mut [u8], String> {
    let pages = size.div_ceil(PAGE).max(1);
    let memory = boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
        .map_err(|error| format!("not enough memory ({} KiB): {error}", pages * 4))?;
    // SAFETY: fresh allocation of `pages` pages, never freed, identity mapped
    // and writable while the boot services run.
    let memory = unsafe {
        memory.write_bytes(0, pages * PAGE);
        slice::from_raw_parts_mut(memory.as_ptr(), pages * PAGE)
    };
    Ok(memory)
}

struct UefiFrames<'a> {
    keep: &'a mut Keep,
    next: u64,
    end: u64,
}

impl Frames for UefiFrames<'_> {
    fn allocate(&mut self) -> Option<u64> {
        if self.next == self.end {
            let block = self.keep.allocate(FRAME_BLOCK).ok()?;
            self.next = block.as_ptr() as u64;
            self.end = self.next + block.len() as u64;
        }
        let frame = self.next;
        self.next += PAGE as u64;
        Some(frame)
    }

    fn table(&mut self, address: u64) -> &mut Table {
        // SAFETY: the mapper passes only addresses returned by `allocate`:
        // page aligned, exclusively owned, identity mapped.
        unsafe { &mut *(address as *mut Table) }
    }
}

/// A kernel image copied to its final place.
pub struct Kernel {
    physical: u64,
    size: u64,
    entry: u64,
    /// (virtual address, physical address, size, page flags)
    segments: Vec<(u64, u64, u64, u64)>,
}

impl Kernel {
    pub fn place(file: &[u8], keep: &mut Keep) -> Result<Self, String> {
        let image = Image::parse(file, KERNEL_BASE).map_err(|error| format!("core.elf: {error}"))?;
        let size = image.size as usize;
        // The firmware aligns to 4 KiB only.
        let memory = allocate(size + HUGE)?;
        let skip = memory.as_ptr().align_offset(HUGE);
        let memory = &mut memory[skip..skip + size];
        let physical = memory.as_ptr() as u64;
        keep.0.push(Range {
            base: physical,
            size: image.size,
        });
        let mut segments = Vec::new();
        for segment in image.segments() {
            let offset = (segment.address - image.base) as usize;
            let bytes = image
                .bytes(&segment)
                .map_err(|error| format!("core.elf: {error}"))?;
            memory[offset..offset + bytes.len()].copy_from_slice(bytes);
            let mut flags = 0;
            if segment.flags & WRITE != 0 {
                flags |= WRITABLE;
            }
            if segment.flags & EXECUTE == 0 {
                flags |= NO_EXECUTE;
            }
            segments.push((
                segment.address,
                physical + offset as u64,
                segment.memory_size.next_multiple_of(PAGE as u64),
                flags,
            ));
        }
        Ok(Kernel {
            physical,
            size: image.size,
            entry: image.entry,
            segments,
        })
    }
}

pub struct Start<'a> {
    pub kernel: Kernel,
    pub bundle: &'static [u8],
    pub bundle_size: u64,
    pub framebuffer: Framebuffer,
    pub acpi_rsdp: u64,
    pub unix_time: u64,
    pub entropy: [u8; 32],
    pub generation: u32,
    pub command_line: &'a str,
    pub giant_pages: bool,
}

/// Leaves the firmware and enters the kernel. Returns only if something is
/// missing before the point of no return.
pub fn enter(start: Start, mut keep: Keep) -> Result<core::convert::Infallible, String> {
    let info = keep.allocate(PAGE * (1 + REGION_PAGES))?;
    let stack = allocate(STACK_SIZE)?;
    let stack_top = PHYSICAL_MAP_BASE + stack.as_ptr() as u64 + stack.len() as u64;
    let root = build_tables(&start, &mut keep)
        .map_err(|error| format!("cannot build page tables: {error:?}"))?;

    let info_address = info.as_ptr() as u64;
    let (first_page, regions) = info.split_at_mut(PAGE);
    write_descriptors(first_page, PHYSICAL_MAP_BASE + info_address);
    let command_line = start.command_line.as_bytes();
    first_page[COMMAND_LINE_AT..COMMAND_LINE_AT + command_line.len()].copy_from_slice(command_line);
    // SAFETY: page-aligned, zeroed, exclusively owned memory; all bit
    // patterns are valid for `MemoryRegion`.
    let regions = unsafe {
        slice::from_raw_parts_mut(
            regions.as_mut_ptr().cast::<MemoryRegion>(),
            regions.len() / size_of::<MemoryRegion>(),
        )
    };
    keep.0.sort_unstable();
    log!("entering core generation {}", start.generation);

    // SAFETY: no protocol, event or file is used after this point; `keep`,
    // `start` and the map are never dropped because this function does not
    // return any more.
    let mut map = unsafe { boot::exit_boot_services(Some(MemoryType::LOADER_DATA)) };
    map.sort();
    let entries = map
        .entries()
        .map(|entry| (entry.phys_start, entry.page_count * PAGE as u64, entry.ty.0));
    let Some(count) = memory::convert(entries, &keep.0, regions) else {
        // There is no firmware left to tell the user; the log has it.
        log!("error: memory map has too many entries");
        halt();
    };

    let boot_info = BootInfo {
        magic: BOOT_MAGIC,
        version: BOOT_VERSION,
        memory_region_count: count as u32,
        memory_regions: regions.as_ptr() as u64,
        framebuffer: start.framebuffer,
        acpi_rsdp: start.acpi_rsdp,
        bundle_base: start.bundle.as_ptr() as u64,
        bundle_size: start.bundle_size,
        kernel_base: start.kernel.physical,
        kernel_size: start.kernel.size,
        unix_time: start.unix_time,
        command_line: info_address + COMMAND_LINE_AT as u64,
        command_line_len: command_line.len() as u64,
        entropy: start.entropy,
        generation: start.generation,
        _reserved: 0,
    };
    const { assert!(size_of::<BootInfo>() <= GDT_AT) };
    // SAFETY: start of the page-aligned hand-over memory, checked size.
    unsafe {
        first_page
            .as_mut_ptr()
            .cast::<BootInfo>()
            .write(boot_info)
    };

    prepare_processor();
    // SAFETY: the tables map the kernel, the physical map with stack and
    // `BootInfo`, and the code of `synordel_handover` itself.
    unsafe {
        synordel_handover(
            PHYSICAL_MAP_BASE + info_address,
            root,
            stack_top,
            start.kernel.entry,
            info_address + GDT_POINTER_AT as u64,
            info_address + IDT_POINTER_AT as u64,
        )
    }
}

fn build_tables(start: &Start, keep: &mut Keep) -> Result<u64, MapError> {
    let frames = UefiFrames {
        keep,
        next: 0,
        end: 0,
    };
    let mut mapper = Mapper::new(frames, start.giant_pages)?;
    for &(virt, phys, size, flags) in &start.kernel.segments {
        mapper.map(virt, phys, size, flags)?;
    }
    for range in physical_ranges().ok_or(MapError::NoMemory)? {
        mapper.map(
            PHYSICAL_MAP_BASE + range.base,
            range.base,
            range.size,
            WRITABLE | NO_EXECUTE,
        )?;
    }
    let from = synordel_handover as *const () as u64 & !(PAGE as u64 - 1);
    // SAFETY: only the address of the symbol is used.
    let to = (&raw const synordel_handover_end as u64).next_multiple_of(PAGE as u64);
    mapper.map(from, from, to - from, 0)?;
    Ok(mapper.root)
}

/// Memory for the physical map, neighbours merged so that large pages fit.
/// Later allocations change the type of memory but not this union.
fn physical_ranges() -> Option<Vec<Range>> {
    let mut map = boot::memory_map(MemoryType::LOADER_DATA).ok()?;
    map.sort();
    let mut ranges: Vec<Range> = Vec::new();
    for entry in map.entries() {
        if !memory::is_mapped(memory::kind_of(entry.ty.0)) {
            continue;
        }
        let end = entry.phys_start + entry.page_count * PAGE as u64;
        match ranges.last_mut() {
            Some(last) if entry.phys_start <= last.end() => {
                last.size = end.max(last.end()) - last.base;
            }
            _ => ranges.push(Range {
                base: entry.phys_start,
                size: end - entry.phys_start,
            }),
        }
    }
    Some(ranges)
}

/// Flat 64 bit GDT and an empty IDT, addressed through the physical map.
fn write_descriptors(page: &mut [u8], mapped: u64) {
    let gdt: [u64; 3] = [0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff];
    for (index, entry) in gdt.iter().enumerate() {
        let at = GDT_AT + index * 8;
        page[at..at + 8].copy_from_slice(&entry.to_le_bytes());
    }
    let limit = size_of::<[u64; 3]>() as u16 - 1;
    page[GDT_POINTER_AT..GDT_POINTER_AT + 2].copy_from_slice(&limit.to_le_bytes());
    page[GDT_POINTER_AT + 2..GDT_POINTER_AT + 10]
        .copy_from_slice(&(mapped + GDT_AT as u64).to_le_bytes());
    // The IDT pointer stays zero: limit 0, any fault resets the machine
    // instead of running firmware code that is gone.
}

/// NX, write protection in kernel mode, no global pages of the firmware.
fn prepare_processor() {
    // SAFETY: interrupts are turned off first; the bits only enable
    // protection that the current mapping does not violate, and clearing
    // CR4.PGE only flushes the TLB.
    unsafe {
        asm!(
            "cli",
            "mov ecx, 0xc0000080",
            "rdmsr",
            "or eax, 1 << 11",
            "wrmsr",
            "mov rax, cr0",
            "or rax, 1 << 16",
            "mov cr0, rax",
            "mov rax, cr4",
            "and rax, {no_pge}",
            "mov cr4, rax",
            no_pge = const !(1i32 << 7),
            out("rax") _, out("rcx") _, out("rdx") _,
            options(nostack),
        );
    }
}

pub fn halt() -> ! {
    loop {
        // SAFETY: stops the processor; the loop covers NMI and SMI.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
    }
}

unsafe extern "sysv64" {
    fn synordel_handover(
        info: u64,
        root: u64,
        stack_top: u64,
        entry: u64,
        gdt_pointer: u64,
        idt_pointer: u64,
    ) -> !;
    static synordel_handover_end: u8;
}

// Position independent; its pages are identity mapped in the new tables.
global_asm!(
    ".global synordel_handover",
    ".global synordel_handover_end",
    "synordel_handover:",
    "lgdt [r8]",
    "lidt [r9]",
    "mov cr3, rsi",
    "mov rsp, rdx",
    "mov eax, 0x10",
    "mov ds, eax",
    "mov es, eax",
    "mov ss, eax",
    "xor eax, eax",
    "mov fs, eax",
    "mov gs, eax",
    "push 0x08",
    "lea rax, [rip + 2f]",
    "push rax",
    "retfq",
    "2:",
    "xor ebp, ebp",
    // Return address 0: the entry point is an ordinary function that never
    // returns, and back traces end here.
    "push 0",
    "jmp rcx",
    "synordel_handover_end:",
);
