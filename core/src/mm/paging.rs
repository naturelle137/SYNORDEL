//! Four-level page tables: the kernel half and primitives for ring 3 halves.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::boot::{MemoryRegion, PHYSICAL_MAP_BASE, memory_kind};
use synordel_abi::{CacheMode, Error, Result, USER_END};

use super::{LARGE_PAGE, PAGE, frames, physical_to_virtual, round_down, round_up};
use crate::arch::cpu;
use crate::sync::SpinLock;

pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
const WRITE_THROUGH: u64 = 1 << 3;
const CACHE_DISABLE: u64 = 1 << 4;
/// Set in advance: nothing reads them, and the processor saves the update.
const ACCESSED_DIRTY: u64 = 3 << 5;
const LARGE: u64 = 1 << 7;
const GLOBAL: u64 = 1 << 8;
pub const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

const KERNEL_DATA: u64 = PRESENT | WRITABLE | ACCESSED_DIRTY | GLOBAL | NO_EXECUTE;
const HUGE_PAGE: u64 = 1 << 30;

/// Kernel mappings created at run time: device registers and stacks. Each
/// area has its own top-level entry, which exists before the first address
/// space copies the kernel half.
const DEVICE_AREA: u64 = 0xffff_c000_0000_0000;
pub const STACK_AREA: u64 = 0xffff_c080_0000_0000;

static KERNEL_ROOT: AtomicU64 = AtomicU64::new(0);
/// Serialises changes of the kernel half; the value is the next free address
/// in the device area.
static KERNEL_HALF: SpinLock<u64> = SpinLock::new(DEVICE_AREA);

unsafe extern "C" {
    static __kernel_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __kernel_end: u8;
}

pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(Ordering::Relaxed)
}

/// Page attribute index as programmed in `cpu::init_control`.
pub fn cache_bits(mode: CacheMode) -> u64 {
    match mode {
        CacheMode::WriteBack => 0,
        CacheMode::WriteCombining => WRITE_THROUGH,
        CacheMode::Uncached => WRITE_THROUGH | CACHE_DISABLE,
    }
}

fn index(address: u64, level: u32) -> usize {
    (address >> (12 + 9 * (level - 1)) & 511) as usize
}

fn entry(table: u64, index: usize) -> *mut u64 {
    // Tables are frames in the physical map.
    physical_to_virtual(table).cast::<u64>().wrapping_add(index)
}

/// Finds the entry of `address` at `level`, creating tables with `allocate`
/// and splitting a large page that is in the way.
///
/// # Safety
/// `root` is a live table the caller may modify.
unsafe fn entry_for(
    root: u64,
    address: u64,
    level: u32,
    links: u64,
    allocate: &mut dyn FnMut() -> Result<u64>,
) -> Result<*mut u64> {
    let mut table = root;
    for current in (level + 1..=4).rev() {
        let slot = entry(table, index(address, current));
        // SAFETY: `table` is a live table.
        let value = unsafe { slot.read_volatile() };
        if value & PRESENT == 0 {
            table = allocate()?;
            // SAFETY: as above; the new table is cleared.
            unsafe { slot.write_volatile(table | links) };
        } else if value & LARGE != 0 {
            // SAFETY: as above.
            table = unsafe { split(slot, current, links, allocate)? };
        } else {
            table = value & ADDRESS;
        }
    }
    Ok(entry(table, index(address, level)))
}

/// Replaces a large page by a table with the same translation.
///
/// # Safety
/// `slot` points to a large page entry at `level` in a live table.
unsafe fn split(
    slot: *mut u64,
    level: u32,
    links: u64,
    allocate: &mut dyn FnMut() -> Result<u64>,
) -> Result<u64> {
    let table = allocate()?;
    let step = PAGE << (9 * (level - 2));
    // SAFETY: promise of the caller; the new table is private until linked.
    unsafe {
        let value = slot.read_volatile();
        let leaf = if level == 2 { value & !LARGE } else { value };
        for i in 0..512 {
            entry(table, i).write(leaf + i as u64 * step);
        }
        slot.write_volatile(table | links);
    }
    Ok(table)
}

/// Physical address behind `address` in the given tables.
pub fn translate(root: u64, address: u64) -> Option<u64> {
    let mut table = root & ADDRESS;
    for level in (1..=4).rev() {
        // SAFETY: tables reached through present entries are live.
        let value = unsafe { entry(table, index(address, level)).read_volatile() };
        if value & PRESENT == 0 {
            return None;
        }
        if level == 1 || value & LARGE != 0 {
            let span = PAGE << (9 * (level - 1));
            return Some((value & ADDRESS & !(span - 1)) + (address & (span - 1)));
        }
        table = value & ADDRESS;
    }
    None
}

fn kernel_table() -> Result<u64> {
    frames::allocate_zeroed().ok_or(Error::NoMemory)
}

/// Maps a kernel range with the largest pages that fit.
fn map_kernel(root: u64, mut address: u64, mut physical: u64, size: u64, flags: u64) {
    let end = address + size;
    let huge = cpu::has_huge_pages();
    while address < end {
        let both = address | physical;
        let left = end - address;
        let (level, step) = if huge && both.is_multiple_of(HUGE_PAGE) && left >= HUGE_PAGE {
            (3, HUGE_PAGE)
        } else if both.is_multiple_of(LARGE_PAGE) && left >= LARGE_PAGE {
            (2, LARGE_PAGE)
        } else {
            (1, PAGE)
        };
        let large = if level > 1 { LARGE } else { 0 };
        // SAFETY: the kernel half is changed only during boot or under
        // `KERNEL_HALF`.
        unsafe {
            entry_for(root, address, level, PRESENT | WRITABLE, &mut kernel_table)
                .expect("memory for kernel page tables")
                .write_volatile(physical | flags | large);
        }
        address += step;
        physical += step;
    }
}

/// Builds the kernel's own tables and switches to them: RAM at the physical
/// map, the image with separate rights per section, nothing else.
pub fn init(regions: &[MemoryRegion]) {
    let root = kernel_table().expect("memory for the root table");
    let is_ram = |r: &&MemoryRegion| !matches!(r.kind, memory_kind::RESERVED | memory_kind::MMIO);
    let mut pending: Option<(u64, u64)> = None;
    for region in regions.iter().filter(is_ram) {
        let (start, end) = (
            round_down(region.base, PAGE),
            round_up(region.base + region.size, PAGE),
        );
        // Neighbours share large pages.
        pending = match pending {
            Some((s, e)) if e >= start => Some((s, end.max(e))),
            Some((s, e)) => {
                map_kernel(root, PHYSICAL_MAP_BASE + s, s, e - s, KERNEL_DATA);
                Some((start, end))
            }
            None => Some((start, end)),
        };
    }
    if let Some((s, e)) = pending {
        map_kernel(root, PHYSICAL_MAP_BASE + s, s, e - s, KERNEL_DATA);
    }

    let address = |symbol: *const u8| symbol as u64;
    let start = address(&raw const __kernel_start);
    let text_end = address(&raw const __text_end);
    let rodata_end = address(&raw const __rodata_end);
    let end = address(&raw const __kernel_end);
    let old = cpu::read_cr3();
    for page in (start..end).step_by(PAGE as usize) {
        let physical = translate(old, page).expect("the loader maps the whole image");
        let flags = if page < text_end {
            PRESENT | ACCESSED_DIRTY | GLOBAL
        } else if page < rodata_end {
            PRESENT | ACCESSED_DIRTY | GLOBAL | NO_EXECUTE
        } else {
            KERNEL_DATA
        };
        map_kernel(root, page, physical, PAGE, flags);
    }

    for area in [DEVICE_AREA, STACK_AREA] {
        // SAFETY: private table under construction.
        unsafe {
            entry_for(root, area, 3, PRESENT | WRITABLE, &mut kernel_table)
                .expect("memory for kernel page tables");
        }
    }
    KERNEL_ROOT.store(root, Ordering::Relaxed);
    load_kernel();
}

/// Switches the calling processor to the kernel's tables.
pub fn load_kernel() {
    // SAFETY: the tables contain everything the kernel uses.
    unsafe { cpu::write_cr3(kernel_root()) };
}

/// Maps device registers (or firmware tables outside of RAM) for the kernel.
/// Such mappings stay for the life of the system.
pub fn map_device(physical: u64, size: u64, mode: CacheMode) -> *mut u8 {
    let start = round_down(physical, PAGE);
    let end = round_up(physical + size, PAGE);
    let mut next = KERNEL_HALF.lock();
    let address = *next;
    // One unmapped page between neighbours.
    *next += end - start + PAGE;
    map_kernel(
        kernel_root(),
        address,
        start,
        end - start,
        KERNEL_DATA | cache_bits(mode),
    );
    (address + (physical - start)) as *mut u8
}

/// Maps the memory of a kernel stack.
pub fn map_stack(address: u64, physical: u64, size: u64) {
    let _guard = KERNEL_HALF.lock();
    map_kernel(kernel_root(), address, physical, size, KERNEL_DATA);
}

// ---- ring 3 halves --------------------------------------------------------

const USER_LINKS: u64 = PRESENT | WRITABLE | USER | ACCESSED_DIRTY;

/// Creates a root table that shares the kernel half.
pub fn new_user_root() -> Result<u64> {
    let root = kernel_table()?;
    // SAFETY: both are live root tables; the kernel's top-level entries never
    // change after boot.
    unsafe {
        core::ptr::copy_nonoverlapping(entry(kernel_root(), 256), entry(root, 256), 256);
    }
    Ok(root)
}

/// Flags of a ring 3 page.
pub fn user_flags(write: bool, execute: bool, mode: CacheMode) -> u64 {
    PRESENT
        | USER
        | ACCESSED_DIRTY
        | cache_bits(mode)
        | if write { WRITABLE } else { 0 }
        | if execute { 0 } else { NO_EXECUTE }
}

/// Installs one 4 KiB or 2 MiB translation.
///
/// # Safety
/// The caller has exclusive access to the ring 3 half of `root`, and the
/// frame stays allocated while the translation exists.
pub unsafe fn map_user(
    root: u64,
    address: u64,
    physical: u64,
    flags: u64,
    large: bool,
    allocate: &mut dyn FnMut() -> Result<u64>,
) -> Result<()> {
    debug_assert!(address < USER_END);
    let (level, large) = if large { (2, LARGE) } else { (1, 0) };
    // SAFETY: promise of the caller.
    unsafe {
        entry_for(root, address, level, USER_LINKS, allocate)?
            .write_volatile(physical | flags | large);
    }
    Ok(())
}

/// Entry value of a mapped 4 KiB page or the large page around it.
///
/// # Safety
/// `root` is live and not modified concurrently.
pub unsafe fn user_entry(root: u64, address: u64) -> u64 {
    let mut table = root;
    for level in (1..=4).rev() {
        // SAFETY: promise of the caller.
        let value = unsafe { entry(table, index(address, level)).read_volatile() };
        if value & PRESENT == 0 || level == 1 || value & LARGE != 0 {
            return value;
        }
        table = value & ADDRESS;
    }
    0
}

/// Makes sure that no large page crosses `address`.
///
/// # Safety
/// As [`map_user`].
pub unsafe fn split_user(
    root: u64,
    address: u64,
    allocate: &mut dyn FnMut() -> Result<u64>,
) -> Result<()> {
    if address.is_multiple_of(LARGE_PAGE) || address >= USER_END {
        return Ok(());
    }
    // SAFETY: promise of the caller.
    unsafe {
        let value = user_entry(root, address);
        if value & PRESENT != 0 && value & LARGE != 0 {
            entry_for(root, address, 1, USER_LINKS, allocate)?;
        }
    }
    Ok(())
}

/// Removes all translations in a range. Tables that become empty are unlinked
/// and collected in `empty`: they may be freed after the TLB shootdown.
///
/// # Safety
/// As [`map_user`]; large pages must not cross the borders.
pub unsafe fn unmap_user(root: u64, start: u64, end: u64, empty: &mut Vec<u64>) {
    // SAFETY: promise of the caller.
    unsafe { unmap_level(root, 4, start, end, empty) };
}

unsafe fn unmap_level(table: u64, level: u32, start: u64, end: u64, empty: &mut Vec<u64>) -> bool {
    let span = PAGE << (9 * (level - 1));
    for i in index(start, level)..=index(end - 1, level) {
        let slot = entry(table, i);
        // SAFETY: `table` is live and ours.
        let value = unsafe { slot.read_volatile() };
        if value & PRESENT == 0 {
            continue;
        }
        if level == 1 || value & LARGE != 0 {
            // SAFETY: as above.
            unsafe { slot.write_volatile(0) };
            continue;
        }
        let base = round_down(start, span * 512) + i as u64 * span;
        let (low, high) = (start.max(base), end.min(base + span));
        let child = value & ADDRESS;
        // Without room to remember it, the empty table simply stays.
        // SAFETY: as above.
        unsafe {
            if unmap_level(child, level - 1, low, high, empty) && empty.try_reserve(1).is_ok() {
                slot.write_volatile(0);
                empty.push(child);
            }
        }
    }
    // SAFETY: as above.
    level < 4 && (0..512).all(|i| unsafe { entry(table, i).read_volatile() } == 0)
}

/// Rewrites the rights of all present translations in a range.
///
/// # Safety
/// As [`unmap_user`].
pub unsafe fn protect_user(root: u64, start: u64, end: u64, flags: u64) {
    let mut address = start;
    while address < end {
        let mut table = root;
        for level in (1..=4).rev() {
            let span = PAGE << (9 * (level - 1));
            let slot = entry(table, index(address, level));
            // SAFETY: promise of the caller.
            let value = unsafe { slot.read_volatile() };
            if value & PRESENT == 0 {
                address = round_down(address, span) + span;
                break;
            }
            if level == 1 || value & LARGE != 0 {
                // SAFETY: as above.
                unsafe { slot.write_volatile(value & (ADDRESS | LARGE) | flags) };
                address += span;
                break;
            }
            table = value & ADDRESS;
        }
    }
}

/// Frees all tables of a ring 3 half including the root; returns their count.
///
/// # Safety
/// No processor uses `root` any more.
pub unsafe fn free_user_root(root: u64) -> u64 {
    unsafe fn free_level(table: u64, level: u32, count: usize) -> u64 {
        let mut freed = 1;
        if level > 1 {
            for i in 0..count {
                // SAFETY: the tables are live and no longer used by anybody.
                unsafe {
                    let value = entry(table, i).read();
                    if value & PRESENT != 0 && value & LARGE == 0 {
                        freed += free_level(value & ADDRESS, level - 1, 512);
                    }
                }
            }
        }
        // SAFETY: allocated by `allocate_zeroed`, unreachable now.
        unsafe { frames::free(table, 0) };
        freed
    }
    // SAFETY: only the lower half belongs to this address space.
    unsafe { free_level(root, 4, 256) }
}
