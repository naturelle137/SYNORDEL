//! ACPI tables, as far as the kernel needs them: processors, interrupt
//! controllers, timers, PCI Express configuration space, power off. There is
//! no interpreter for the byte code; the shutdown value is a constant that
//! can be found without one.

use alloc::vec::Vec;

use synordel_abi::CacheMode;
use synordel_abi::boot::PHYSICAL_MAP_BASE;

use crate::mm::{PAGE, paging, physical_to_virtual, round_down};

/// Everything found, copied out of the tables.
#[derive(Default)]
pub struct Platform {
    /// Identities of usable processors, the boot processor included.
    pub processors: Vec<u32>,
    pub local_apic: u64,
    /// Address and first global interrupt.
    pub io_apics: Vec<(u64, u32)>,
    pub hpet: Option<u64>,
    /// Port and whether it has 32 bits instead of 24.
    pub power_timer: Option<(u16, bool)>,
    /// Configuration space of segment 0: base, first and last bus.
    pub pcie: Option<(u64, u8, u8)>,
    pub power: PowerRegisters,
}

/// How to switch the machine off and reset it.
#[derive(Default)]
pub struct PowerRegisters {
    /// Control registers A and B of the fixed hardware.
    pub control: [Option<u16>; 2],
    /// Sleep types for "off" from the `_S5_` object.
    pub off: Option<(u8, u8)>,
    /// Port and value that hand control over from the firmware.
    pub enable: Option<(u16, u8)>,
    pub reset: Option<(Location, u8)>,
}

#[derive(Clone, Copy)]
pub enum Location {
    Port(u16),
    Memory(u64),
}

fn u16_at(table: &[u8], at: usize) -> u16 {
    table
        .get(at..at + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(table: &[u8], at: usize) -> u32 {
    table
        .get(at..)
        .and_then(|b| b.first_chunk())
        .map_or(0, |b| u32::from_le_bytes(*b))
}

fn u64_at(table: &[u8], at: usize) -> u64 {
    table
        .get(at..)
        .and_then(|b| b.first_chunk())
        .map_or(0, |b| u64::from_le_bytes(*b))
}

/// Makes a physical range readable. Tables usually are in the physical map;
/// some firmware puts them into reserved memory.
fn view(physical: u64, len: usize) -> &'static [u8] {
    let mapped = (round_down(physical, PAGE)..physical + len as u64)
        .step_by(PAGE as usize)
        .all(|page| paging::translate(paging::kernel_root(), PHYSICAL_MAP_BASE + page).is_some());
    let start = if mapped {
        physical_to_virtual(physical)
    } else {
        paging::map_device(physical, len as u64, CacheMode::WriteBack)
    };
    // SAFETY: mapped for good, and firmware tables do not change.
    unsafe { core::slice::from_raw_parts(start, len) }
}

fn is_intact(table: &[u8]) -> bool {
    table.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0
}

fn table(physical: u64) -> Option<&'static [u8]> {
    const HEADER: usize = 36;
    const LARGEST: usize = 16 << 20;
    if physical == 0 {
        return None;
    }
    let len = u32_at(view(physical, HEADER), 4) as usize;
    if !(HEADER..=LARGEST).contains(&len) {
        return None;
    }
    let table = view(physical, len);
    if !is_intact(table) {
        let name = core::str::from_utf8(&table[..4]).unwrap_or("?");
        crate::log!("acpi: table {name} has a wrong checksum, ignored");
        return None;
    }
    Some(table)
}

/// Finds and evaluates the tables.
pub fn read(rsdp: u64) -> Platform {
    let mut platform = Platform {
        local_apic: 0xfee0_0000,
        ..Default::default()
    };
    let root = view(rsdp, 36);
    if rsdp == 0 || &root[..8] != b"RSD PTR " || !is_intact(&root[..20]) {
        panic!("no ACPI tables");
    }
    let (address, width) = if root[15] >= 2 && u64_at(root, 24) != 0 {
        (u64_at(root, 24), 8)
    } else {
        (u64::from(u32_at(root, 16)), 4)
    };
    let list = table(address).expect("ACPI root table damaged");
    for entry in list[36..].chunks_exact(width) {
        let physical = if width == 8 {
            u64_at(entry, 0)
        } else {
            u32_at(entry, 0).into()
        };
        let Some(table) = table(physical) else {
            continue;
        };
        match &table[..4] {
            b"APIC" => read_interrupts(table, &mut platform),
            b"FACP" => read_fixed(table, &mut platform),
            b"HPET" if table.get(40) == Some(&0) => platform.hpet = Some(u64_at(table, 44)),
            b"MCFG" => {
                platform.pcie = table[36..]
                    .get(8..)
                    .unwrap_or_default()
                    .as_chunks::<16>()
                    .0
                    .iter()
                    .find(|e| u16_at(&e[..], 8) == 0)
                    .map(|e| (u64_at(e, 0), e[10], e[11]));
            }
            _ => {}
        }
    }
    platform
}

fn read_interrupts(table: &[u8], platform: &mut Platform) {
    platform.local_apic = u32_at(table, 36).into();
    let mut rest = table.get(44..).unwrap_or_default();
    while rest.len() >= 2 {
        let len = usize::from(rest[1]);
        if len < 2 || len > rest.len() {
            break;
        }
        let entry = &rest[..len];
        // Bit 0: enabled. Bit 1 alone means "may be plugged in later".
        match entry[0] {
            0 if len >= 8 && u32_at(entry, 4) & 1 != 0 => {
                platform.processors.push(entry[3].into());
            }
            1 if len >= 12 => {
                platform
                    .io_apics
                    .push((u32_at(entry, 4).into(), u32_at(entry, 8)));
            }
            5 if len >= 12 => platform.local_apic = u64_at(entry, 4),
            9 if len >= 16 && u32_at(entry, 8) & 1 != 0 => {
                platform.processors.push(u32_at(entry, 4));
            }
            _ => {}
        }
        rest = &rest[len..];
    }
    platform.processors.sort_unstable();
    platform.processors.dedup();
}

/// Generic address structure: port or memory.
fn location(table: &[u8], at: usize) -> Option<Location> {
    let address = u64_at(table, at + 4);
    if address == 0 {
        return None;
    }
    match table.get(at)? {
        0 => Some(Location::Memory(address)),
        1 => u16::try_from(address).ok().map(Location::Port),
        _ => None,
    }
}

fn read_fixed(fixed: &[u8], platform: &mut Platform) {
    let flags = u32_at(fixed, 112);
    // The extended field wins, but only if it names a port.
    let port = |old: usize, extended: usize| match location(fixed, extended) {
        Some(Location::Port(port)) => Some(port),
        _ => u16::try_from(u32_at(fixed, old)).ok().filter(|p| *p != 0),
    };
    platform.power_timer = port(76, 208).map(|p| (p, flags & 1 << 8 != 0));
    let power = &mut platform.power;
    power.control = [port(64, 172), port(68, 184)];
    if let (Ok(command), Some(&enable)) = (u16::try_from(u32_at(fixed, 48)), fixed.get(52))
        && command != 0
        && enable != 0
    {
        power.enable = Some((command, enable));
    }
    if flags & 1 << 10 != 0
        && let Some(&value) = fixed.get(128)
    {
        power.reset = location(fixed, 116).map(|l| (l, value));
    }
    let extended = u64_at(fixed, 140);
    let code = if extended != 0 {
        extended
    } else {
        u32_at(fixed, 40).into()
    };
    power.off = table(code).and_then(find_off);
}

/// Finds `Name (_S5, Package () { a, b, … })` in the byte code.
fn find_off(code: &[u8]) -> Option<(u8, u8)> {
    const PACKAGE: u8 = 0x12;
    let at = code
        .windows(5)
        .position(|w| w[..4] == *b"_S5_" && w[4] == PACKAGE)?;
    let mut rest = code.get(at + 5..)?;
    // Package length: the upper two bits count the bytes that follow.
    rest = rest.get(1 + usize::from(rest.first()? >> 6)..)?;
    // Number of elements.
    rest = rest.get(1..)?;
    let mut number = || {
        let (value, len) = match *rest.first()? {
            0x0a => (*rest.get(1)?, 2),
            // Constants 0 and 1.
            value @ (0 | 1) => (value, 1),
            _ => return None,
        };
        rest = rest.get(len..)?;
        Some(value)
    };
    Some((number()?, number()?))
}

/// In-kernel test of the byte code search.
pub fn self_test() -> bool {
    let sample = b"\x08_S5_\x12\x07\x04\x0a\x05\x01\x00\x00";
    let zeros = b"xx_S5_\x12\x06\x04\x00\x00\x00\x00";
    find_off(sample) == Some((5, 1))
        && find_off(zeros) == Some((0, 0))
        && find_off(b"_S5_").is_none()
        && find_off(b"_S5_\x12").is_none()
        && find_off(b"_S5_\x12\xc0").is_none()
}
