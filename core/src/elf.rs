//! Loader for the first component: static position-independent ELF.

use synordel_abi::{Error, Rights, USER_BASE};

use crate::mm::aspace::{Placement, Protection};
use crate::mm::memory::{Account, Memory};
use crate::mm::{PAGE, round_down, round_up};
use crate::object::domain::Domain;
use crate::random;
use alloc::sync::Arc;

const LARGEST: u64 = 256 << 20;

const TYPE_SHARED: u16 = 3;
const MACHINE_X86_64: u16 = 62;
const SEGMENT_LOAD: u32 = 1;
const SEGMENT_DYNAMIC: u32 = 2;
const EXECUTABLE: u32 = 1;
const WRITABLE: u32 = 2;
const TAG_RELA: u64 = 7;
const TAG_RELA_SIZE: u64 = 8;
const RELATIVE: u64 = 8;

struct Segment {
    kind: u32,
    flags: u32,
    file: u64,
    address: u64,
    file_size: u64,
    memory_size: u64,
}

fn field<const N: usize>(bytes: &[u8], at: u64) -> Result<[u8; N], &'static str> {
    usize::try_from(at)
        .ok()
        .and_then(|at| bytes.get(at..)?.first_chunk())
        .copied()
        .ok_or("file too short")
}

fn half(bytes: &[u8], at: u64) -> Result<u16, &'static str> {
    field(bytes, at).map(u16::from_le_bytes)
}

fn word(bytes: &[u8], at: u64) -> Result<u32, &'static str> {
    field(bytes, at).map(u32::from_le_bytes)
}

fn long(bytes: &[u8], at: u64) -> Result<u64, &'static str> {
    field(bytes, at).map(u64::from_le_bytes)
}

fn segments(file: &[u8]) -> Result<alloc::vec::Vec<Segment>, &'static str> {
    let start = long(file, 32)?;
    let size = u64::from(half(file, 54)?);
    if size < 56 {
        return Err("bad program header size");
    }
    (0..u64::from(half(file, 56)?))
        .map(|index| {
            let at = start
                .checked_add(index * size)
                .ok_or("bad program headers")?;
            Ok(Segment {
                kind: word(file, at)?,
                flags: word(file, at + 4)?,
                file: long(file, at + 8)?,
                address: long(file, at + 16)?,
                file_size: long(file, at + 32)?,
                memory_size: long(file, at + 40)?,
            })
        })
        .collect()
}

fn failed(_: Error) -> &'static str {
    "out of memory"
}

/// Maps the program into an empty domain at a random address; returns the
/// address of its first instruction.
pub fn load(domain: &Domain, account: &Arc<Account>, file: &[u8]) -> Result<u64, &'static str> {
    if file.get(..6) != Some(&b"\x7fELF\x02\x01"[..]) {
        return Err("not a 64 bit ELF file");
    }
    if half(file, 16)? != TYPE_SHARED || half(file, 18)? != MACHINE_X86_64 {
        return Err("not a position-independent x86-64 program");
    }
    let entry = long(file, 24)?;
    let segments = segments(file)?;
    let mut end = 0;
    for s in segments.iter().filter(|s| s.kind == SEGMENT_LOAD) {
        let last = s.address.checked_add(s.memory_size).ok_or("bad segment")?;
        if s.file_size > s.memory_size || last > LARGEST {
            return Err("bad segment");
        }
        if s.flags & EXECUTABLE != 0 && s.flags & WRITABLE != 0 {
            return Err("segment both writable and executable");
        }
        // Rights are per page, so segments must not share one.
        if round_down(s.address, PAGE) < end {
            return Err("segments overlap or are not sorted");
        }
        end = round_up(last, PAGE);
    }
    if end == 0 || entry >= end {
        return Err("no code");
    }

    // The whole image in one memory object, mapped piece by piece.
    let image = Memory::new(end, false, account).map_err(failed)?;
    let base = USER_BASE + (0x5000_0000_0000 + random::u64() % (1 << 32) * PAGE);
    for s in segments.iter().filter(|s| s.kind == SEGMENT_LOAD) {
        let content = usize::try_from(s.file)
            .ok()
            .and_then(|start| file.get(start..)?.get(..s.file_size as usize))
            .ok_or("segment outside of the file")?;
        image.write(s.address, content).map_err(failed)?;
    }
    for dynamic in segments.iter().filter(|s| s.kind == SEGMENT_DYNAMIC) {
        relocate(&image, dynamic, base)?;
    }

    let limit = |rights: Rights| Protection {
        read: true,
        write: rights.contains(Rights::WRITE),
        execute: rights.contains(Rights::EXECUTE),
    };
    for s in segments
        .iter()
        .filter(|s| s.kind == SEGMENT_LOAD && s.memory_size != 0)
    {
        let start = round_down(s.address, PAGE);
        let protection = if s.flags & EXECUTABLE != 0 {
            limit(Rights::EXECUTE)
        } else if s.flags & WRITABLE != 0 {
            limit(Rights::WRITE)
        } else {
            limit(Rights::NONE)
        };
        domain
            .space
            .map(
                image.clone(),
                start,
                round_up(s.address + s.memory_size, PAGE) - start,
                Placement {
                    address: base + start,
                    fixed: true,
                },
                protection,
                protection,
                None,
            )
            .map_err(failed)?;
    }
    Ok(base + entry)
}

/// Applies the relative relocations, the only kind in static programs.
fn relocate(image: &Memory, dynamic: &Segment, base: u64) -> Result<(), &'static str> {
    let read = |at: u64| {
        let mut bytes = [0; 8];
        image
            .read(at, &mut bytes)
            .map_err(|_| "bad relocation table")?;
        Ok::<u64, &'static str>(u64::from_le_bytes(bytes))
    };
    let (mut table, mut size) = (0, 0);
    for index in 0..dynamic.memory_size / 16 {
        let at = dynamic.address + index * 16;
        match read(at)? {
            0 => break,
            TAG_RELA => table = read(at + 8)?,
            TAG_RELA_SIZE => size = read(at + 8)?,
            _ => {}
        }
    }
    for index in 0..size / 24 {
        let at = table
            .checked_add(index * 24)
            .ok_or("bad relocation table")?;
        let (target, info, addend) = (read(at)?, read(at + 8)?, read(at + 16)?);
        if info != RELATIVE {
            return Err("unsupported relocation");
        }
        image
            .write(target, &base.wrapping_add(addend).to_le_bytes())
            .map_err(|_| "relocation outside of the program")?;
    }
    Ok(())
}
