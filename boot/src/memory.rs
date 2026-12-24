//! Turns the firmware memory map into the regions of `BootInfo`.
//!
//! Runs after the boot services are gone, so it must not allocate.

use synordel_abi::boot::{MemoryRegion, memory_kind};

const PAGE: u64 = 4096;

/// Physical range `[base, base + size)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range {
    pub base: u64,
    pub size: u64,
}

impl Range {
    pub const fn end(&self) -> u64 {
        self.base + self.size
    }
}

/// Region kind for a UEFI memory type.
pub const fn kind_of(uefi_type: u32) -> u32 {
    match uefi_type {
        // Loader code and data
        1 | 2 => memory_kind::LOADER_RECLAIMABLE,
        // Boot services code and data, conventional memory
        3 | 4 | 7 => memory_kind::USABLE,
        9 => memory_kind::ACPI_RECLAIMABLE,
        10 => memory_kind::ACPI_NVS,
        11 | 12 => memory_kind::MMIO,
        // Reserved, runtime services (never called by Synordel), unusable,
        // persistent, unaccepted, OEM types
        _ => memory_kind::RESERVED,
    }
}

/// Is memory of this kind part of the physical map?
pub const fn is_mapped(kind: u32) -> bool {
    !matches!(kind, memory_kind::MMIO | memory_kind::RESERVED)
}

/// Writes sorted, disjoint, merged regions to `out` and returns their number,
/// `None` if `out` is too small. `map` yields (base, size, UEFI type) sorted
/// by base, `boot` is sorted and disjoint.
pub fn convert(
    map: impl Iterator<Item = (u64, u64, u32)>,
    boot: &[Range],
    out: &mut [MemoryRegion],
) -> Option<usize> {
    let mut writer = Writer { out, count: 0 };
    let mut covered = 0;
    for (base, size, uefi_type) in map {
        // Broken firmware reports overlaps; the first entry wins.
        let end = base.checked_add(size)? & !(PAGE - 1);
        let mut start = base.max(covered);
        if start >= end {
            continue;
        }
        covered = end;
        let kind = kind_of(uefi_type);
        if start == 0 {
            // A null physical address must never come out of an allocator.
            writer.push(0, PAGE, memory_kind::RESERVED)?;
            start = PAGE;
        }
        for range in boot {
            let (from, to) = (range.base.max(start), range.end().min(end));
            if from < to {
                writer.push(start, from, kind)?;
                writer.push(from, to, memory_kind::BOOT)?;
                start = to;
            }
        }
        writer.push(start, end, kind)?;
    }
    Some(writer.count)
}

struct Writer<'a> {
    out: &'a mut [MemoryRegion],
    count: usize,
}

impl Writer<'_> {
    fn push(&mut self, start: u64, end: u64, kind: u32) -> Option<()> {
        if start >= end {
            return Some(());
        }
        if let Some(last) = self.count.checked_sub(1).map(|last| &mut self.out[last])
            && last.kind == kind
            && last.base + last.size == start
        {
            last.size = end - last.base;
            return Some(());
        }
        *self.out.get_mut(self.count)? = MemoryRegion {
            base: start,
            size: end - start,
            kind,
            _reserved: 0,
        };
        self.count += 1;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: MemoryRegion = MemoryRegion {
        base: 0,
        size: 0,
        kind: 0,
        _reserved: 0,
    };

    fn run(map: &[(u64, u64, u32)], boot: &[Range]) -> Vec<(u64, u64, u32)> {
        let mut out = [EMPTY; 32];
        let count = convert(map.iter().copied(), boot, &mut out).unwrap();
        out[..count]
            .iter()
            .map(|region| (region.base, region.size, region.kind))
            .collect()
    }

    #[test]
    fn splits_and_merges() {
        let map = [
            (0, 0xa_0000, 7),
            (0x10_0000, 0x10_0000, 7),
            (0x20_0000, 0x10_0000, 4),
            (0x30_0000, 0x10_0000, 2),
            (0x40_0000, 0x1_0000, 9),
            (0xfee0_0000, 0x1000, 11),
        ];
        let boot = [
            // Starts in one descriptor and ends in the next
            Range {
                base: 0x2f_f000,
                size: 0x2000,
            },
            Range {
                base: 0x30_1000,
                size: 0x1000,
            },
        ];
        use memory_kind::*;
        assert_eq!(
            run(&map, &boot),
            [
                (0, 0x1000, RESERVED),
                (0x1000, 0x9_f000, USABLE),
                (0x10_0000, 0x1f_f000, USABLE),
                (0x2f_f000, 0x3000, BOOT),
                (0x30_2000, 0xf_e000, LOADER_RECLAIMABLE),
                (0x40_0000, 0x1_0000, ACPI_RECLAIMABLE),
                (0xfee0_0000, 0x1000, MMIO),
            ]
        );
    }

    #[test]
    fn overlaps_and_overflow() {
        let regions = run(
            &[(0x1000, 0x3000, 7), (0x2000, 0x4000, 0), (0x2000, 0, 7)],
            &[],
        );
        assert_eq!(
            regions,
            [
                (0x1000, 0x3000, memory_kind::USABLE),
                (0x4000, 0x2000, memory_kind::RESERVED)
            ]
        );
        let map = [(0x1000, 0x1000, 7), (0x3000, 0x1000, 7)];
        assert_eq!(convert(map.into_iter(), &[], &mut [EMPTY; 1]), None);
    }
}
