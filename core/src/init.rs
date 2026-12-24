//! From the loader's data to the first component, and its end.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::boot::{BootInfo, InitMessage, MemoryRegion, init_handle, memory_kind};
use synordel_abi::bundle::{BUNDLE_MAGIC, BundleEntry, BundleHeader};
use synordel_abi::{CacheMode, Error, Result, Rights, authority, domain_state};

use crate::arch::acpi::Platform;
use crate::arch::power;
use crate::elf;
use crate::log::serial;
use crate::mm::aspace::{Placement, Protection};
use crate::mm::memory::Memory;
use crate::mm::{PAGE, physical_to_virtual, round_up};
use crate::object::Handle;
use crate::object::authority::Authority;
use crate::object::channel::{self, Message};
use crate::object::domain::{Domain, Name};
use crate::sched::budget::Effective;
use crate::sched::{Entry, Thread};
use crate::screen::Page;
use crate::sync::Once;

const PROGRAM: &str = "component/init";
const STACK: u64 = 256 * 1024;

/// What the loader has told, copied out of its memory.
pub struct Boot {
    pub info: BootInfo,
    pub regions: Vec<MemoryRegion>,
    pub command_line: String,
}

static BOOT: Once<Boot> = Once::new();
/// Page-sized or larger ranges of interrupt controllers.
static PRIVATE: Once<Vec<(u64, u64)>> = Once::new();
/// Identity of the first component's domain.
static INIT: AtomicU64 = AtomicU64::new(0);

pub fn set_boot(boot: Boot) -> &'static Boot {
    BOOT.set(boot)
}

/// Memory map of the loader.
pub fn regions() -> &'static [MemoryRegion] {
    BOOT.get().map_or(&[], |b| &b.regions)
}

pub fn has_word(word: &str) -> bool {
    BOOT.get()
        .is_some_and(|b| b.command_line.split_whitespace().any(|w| w == word))
}

/// Value of `name=value` on the command line.
pub fn value_of(name: &str) -> Option<&'static str> {
    BOOT.get()?
        .command_line
        .split_whitespace()
        .find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
}

/// The machine is there for a test and must not wait for a person.
pub fn is_test() -> bool {
    BOOT.get().is_some_and(|b| b.command_line.contains("test"))
}

/// Remembers the registers that only the kernel may touch.
pub fn protect_controllers(platform: &Platform) {
    let mut ranges = Vec::from([(0xfee0_0000, 0xfef0_0000)]);
    let page = |address: u64| (address & !(PAGE - 1), (address & !(PAGE - 1)) + PAGE);
    ranges.push(page(platform.local_apic));
    ranges.extend(platform.io_apics.iter().map(|(address, _)| page(*address)));
    PRIVATE.set(ranges);
}

/// Whether a component with the authority for device registers may map this
/// range: neither memory the kernel manages nor its interrupt controllers.
pub fn check_device_range(base: u64, size: u64) -> Result<()> {
    let end = base.checked_add(size).ok_or(Error::Invalid)?;
    let end = round_up(end, PAGE);
    if end > 1 << crate::arch::cpu::physical_bits() {
        return Err(Error::Invalid);
    }
    let overlaps = |start: u64, stop: u64| base < stop && start < end;
    let managed = |r: &MemoryRegion| {
        matches!(
            r.kind,
            memory_kind::USABLE | memory_kind::BOOT | memory_kind::LOADER_RECLAIMABLE
        )
    };
    let denied = BOOT
        .regions
        .iter()
        .any(|r| managed(r) && overlaps(r.base, r.base + r.size))
        || PRIVATE.iter().any(|(start, stop)| overlaps(*start, *stop));
    if denied { Err(Error::Denied) } else { Ok(()) }
}

/// Finds a program in the system bundle.
fn find<'a>(bundle: &'a [u8], name: &str) -> core::result::Result<&'a [u8], &'static str> {
    if bundle.len() < size_of::<BundleHeader>() {
        return Err("no system bundle");
    }
    // SAFETY: plain integers; the length was checked. Unaligned reads because
    // the loader promises page alignment only by contract.
    let header = unsafe { bundle.as_ptr().cast::<BundleHeader>().read_unaligned() };
    if header.magic != BUNDLE_MAGIC {
        return Err("system bundle damaged");
    }
    let entries = bundle[size_of::<BundleHeader>()..]
        .as_chunks::<{ size_of::<BundleEntry>() }>()
        .0;
    for bytes in entries.iter().take(header.count as usize) {
        // SAFETY: as above.
        let entry = unsafe { bytes.as_ptr().cast::<BundleEntry>().read_unaligned() };
        let end = entry
            .name
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(entry.name.len());
        if &entry.name[..end] == name.as_bytes() {
            return usize::try_from(entry.offset)
                .ok()
                .and_then(|start| bundle.get(start..)?.get(..entry.size as usize))
                .ok_or("bundle entry out of range");
        }
    }
    Err("the bundle has no component/init")
}

/// Starts the first component.
pub fn start(platform: &Platform) -> core::result::Result<(), &'static str> {
    let boot = &*BOOT;
    let info = &boot.info;
    // SAFETY: the loader has put the bundle there, in memory of kind BOOT,
    // which is never given to anybody else.
    let bundle = unsafe {
        core::slice::from_raw_parts(
            physical_to_virtual(info.bundle_base),
            info.bundle_size as usize,
        )
    };
    let program = find(bundle, PROGRAM)?;
    let failed = |_: Error| "out of memory";

    let ceiling = Effective::ceiling(false);
    let domain = Domain::new(Name::new("init"), 0, 0, ceiling).map_err(failed)?;
    INIT.store(domain.header.koid, Ordering::Relaxed);
    let entry = elf::load(&domain, &domain.account, program)?;
    let stack = Memory::new(STACK, false, &domain.account).map_err(failed)?;
    // Automatic placement keeps an unmapped page on both sides.
    let read_write = Protection {
        read: true,
        write: true,
        execute: false,
    };
    let anywhere = Placement {
        address: 0,
        fixed: false,
    };
    let bottom = domain
        .space
        .map(stack, 0, STACK, anywhere, read_write, read_write, None)
        .map_err(failed)?;

    let [ours, theirs] = channel::create().map_err(failed)?;
    let ours = Handle::new(ours, Rights::ALL, None);
    let theirs = Handle::new(theirs, Rights::ALL, None);
    let message = Message::from_kernel(
        crate::arch::usercopy::bytes_of(&message(boot, platform)),
        handles(info).map_err(failed)?,
    )
    .map_err(failed)?;
    let end: channel::End = ours.typed().map_err(failed)?;
    end.write(message, None)
        .map_err(|(error, _)| failed(error))?;
    // Closing our end leaves the message readable.
    drop((end, ours));

    let thread = Thread::new_user(Name::new("main"), &domain).map_err(failed)?;
    let entry = Entry {
        address: entry,
        stack: bottom + STACK - 8,
        arguments: [0; 2],
    };
    crate::log!("starting init, {} KiB", program.len() / 1024);
    domain
        .start(&thread, entry, Some(theirs))
        .map_err(|(error, _)| failed(error))
}

fn message(boot: &Boot, platform: &Platform) -> InitMessage {
    let info = &boot.info;
    let mut command_line = [0; 256];
    let text = &boot.command_line[..boot.command_line.floor_char_boundary(256)];
    command_line[..text.len()].copy_from_slice(text.as_bytes());
    let (ecam, first, last) = platform.pcie.unwrap_or_default();
    InitMessage {
        magic: synordel_abi::boot::BOOT_MAGIC,
        version: synordel_abi::boot::BOOT_VERSION,
        generation: info.generation,
        framebuffer: info.framebuffer,
        acpi_rsdp: info.acpi_rsdp,
        pcie_ecam_base: ecam,
        pcie_first_bus: first.into(),
        pcie_last_bus: last.into(),
        command_line_len: text.len() as u32,
        _reserved: 0,
        command_line,
    }
}

fn handles(info: &BootInfo) -> Result<Vec<Option<Handle>>> {
    let without = |right: Rights| Rights(Rights::ALL.0 & !right.0);
    let mut handles: Vec<Option<Handle>> = Vec::from([const { None }; init_handle::COUNT]);
    handles[init_handle::AUTHORITY] = Some(Handle::new(
        Authority::new(authority::ALL)?,
        Rights::ALL,
        None,
    ));
    let bundle = Memory::new_physical(
        info.bundle_base,
        info.bundle_size,
        CacheMode::WriteBack,
        true,
    )?;
    handles[init_handle::BUNDLE] = Some(Handle::new(bundle, without(Rights::WRITE), None));
    let frame = &info.framebuffer;
    if frame.base != 0 && frame.size != 0 {
        let memory =
            Memory::new_physical(frame.base, frame.size, CacheMode::WriteCombining, false)?;
        handles[init_handle::FRAMEBUFFER] =
            Some(Handle::new(memory, without(Rights::EXECUTE), None));
    }
    Ok(handles)
}

/// Called at the end of every domain; reacts to that of `init`.
pub fn domain_ended(domain: &Domain) {
    if domain.header.koid != INIT.load(Ordering::Relaxed) {
        return;
    }
    let (state, code) = domain.state();
    let how = match state {
        domain_state::EXITED => "exited",
        domain_state::KILLED => "was ended",
        _ => "failed",
    };
    crate::log!("init {how} with code {code}");
    serial::flush();
    if is_test() {
        power::exit_test(state == domain_state::EXITED && code == 0);
    }
    if let Some(mut page) = Page::open("Synordel has ended") {
        let _ = writeln!(page, "The first component {how} with code {code}.");
        let _ = writeln!(page, "Switch the computer off and on again to restart.");
    }
}
