//! Finds partitions in a GUID partition table (UEFI Specification, chapter 5).
//! Nothing here writes: a damaged table is not repaired.

use alloc::vec::Vec;
use core::future::Future;

/// `7d1f7a5e-5e0c-4d6b-9c57-53594e4f5244`, see `docs/architecture.md`, in the
/// byte order of the table.
pub const SYNORDEL_STORE: [u8; 16] = [
    0x5e, 0x7a, 0x1f, 0x7d, 0x0c, 0x5e, 0x6b, 0x4d, 0x9c, 0x57, 0x53, 0x59, 0x4e, 0x4f, 0x52, 0x44,
];

/// Partition entries that are looked at; tables have 128.
const MAX_ENTRIES: u32 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    pub first: u64,
    pub blocks: u64,
}

/// Why there are no partitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GptError {
    /// No valid table at either end.
    NoTable,
    Device,
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 != 0 {
                value >> 1 ^ 0xedb8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
}

/// CRC-32 as in Ethernet.
pub fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = crc_table();
    !data.iter().fold(!0, |crc, &byte| {
        crc >> 8 ^ TABLE[((crc ^ u32::from(byte)) & 0xff) as usize]
    })
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes.map_or(0, |bytes| u32::from_le_bytes(*bytes))
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes.map_or(0, |bytes| u64::from_le_bytes(*bytes))
}

struct Header {
    /// Blocks that partitions may use, both inclusive.
    usable: (u64, u64),
    table: u64,
    entries: u32,
    entry_size: u32,
    table_crc: u32,
}

impl Header {
    /// Checks the block at `own` of a disk with `blocks` blocks.
    fn parse(block: &[u8], own: u64, blocks: u64) -> Option<Header> {
        if !block.starts_with(b"EFI PART") || u32_at(block, 8) != 0x1_0000 {
            return None;
        }
        let size = u32_at(block, 12) as usize;
        let mut covered = block.get(..size).filter(|_| size >= 92)?.to_vec();
        covered[16..20].fill(0);
        if crc32(&covered) != u32_at(block, 16) || u64_at(block, 24) != own {
            return None;
        }
        let header = Header {
            usable: (u64_at(block, 40), u64_at(block, 48)),
            table: u64_at(block, 72),
            entries: u32_at(block, 80),
            entry_size: u32_at(block, 84),
            table_crc: u32_at(block, 88),
        };
        let sound = header.usable.0 <= header.usable.1
            && header.usable.1 < blocks
            && header.entries <= MAX_ENTRIES
            && (128..=4096).contains(&header.entry_size)
            && header.entry_size.is_power_of_two();
        sound.then_some(header)
    }

    fn table_size(&self) -> usize {
        self.entries as usize * self.entry_size as usize
    }

    /// The partitions of a table whose checksum is right.
    fn partitions(&self, table: &[u8]) -> Option<Vec<([u8; 16], Partition)>> {
        let table = table.get(..self.table_size())?;
        if crc32(table) != self.table_crc {
            return None;
        }
        let mut found = Vec::new();
        for entry in table.chunks_exact(self.entry_size as usize) {
            let kind = *entry.first_chunk::<16>()?;
            let (first, last) = (u64_at(entry, 32), u64_at(entry, 40));
            if kind == [0; 16] {
                continue;
            }
            if first > last || first < self.usable.0 || last > self.usable.1 {
                return None;
            }
            let blocks = last - first + 1;
            found.push((kind, Partition { first, blocks }));
        }
        let mut order: Vec<&Partition> = found.iter().map(|(_, partition)| partition).collect();
        order.sort_unstable_by_key(|partition| partition.first);
        // Overlapping partitions: nobody knows whose data that is.
        let separate = order
            .windows(2)
            .all(|pair| pair[0].first + pair[0].blocks <= pair[1].first);
        separate.then_some(found)
    }
}

/// Whether the first block belongs to a disk with an older kind of partition
/// table. Such a disk may still have a forgotten GPT at its end.
fn is_legacy(block: &[u8]) -> bool {
    let entries = block.get(446..510).unwrap_or_default().as_chunks::<16>().0;
    let mut kinds = entries
        .iter()
        .map(|entry| entry[4])
        .filter(|&kind| kind != 0);
    let signed = block.get(510..512) == Some(&[0x55, 0xaa]);
    signed && kinds.clone().next().is_some() && kinds.all(|kind| kind != 0xee)
}

/// All partitions of type `kind`. `read` gets the first block and the number
/// of blocks to read.
pub async fn find<F, R, E>(
    kind: [u8; 16],
    block_size: usize,
    blocks: u64,
    read: F,
) -> Result<Vec<Partition>, GptError>
where
    F: Fn(u64, usize) -> R,
    R: Future<Output = Result<Vec<u8>, E>>,
{
    if blocks < 3 || block_size < 512 {
        return Err(GptError::NoTable);
    }
    let read = async |first, count| read(first, count).await.map_err(|_| GptError::Device);
    if is_legacy(&read(0, 1).await?) {
        return Err(GptError::NoTable);
    }
    for own in [1, blocks - 1] {
        // An unreadable block at one end does not matter if the other is fine.
        let Ok(block) = read(own, 1).await else {
            continue;
        };
        let Some(header) = Header::parse(&block, own, blocks) else {
            continue;
        };
        let count = header.table_size().div_ceil(block_size);
        let end = header.table.checked_add(count as u64);
        if end.is_none_or(|end| end > blocks) {
            continue;
        }
        let Ok(table) = read(header.table, count).await else {
            continue;
        };
        if let Some(found) = header.partitions(&table) {
            let ours = found.into_iter().filter(|(found, _)| *found == kind);
            return Ok(ours.map(|(_, partition)| partition).collect());
        }
    }
    Err(GptError::NoTable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use synordel_store::run_ready;

    const OTHER: [u8; 16] = [7; 16];

    struct Disk {
        block_size: usize,
        data: Vec<u8>,
    }

    impl Disk {
        fn blocks(&self) -> u64 {
            (self.data.len() / self.block_size) as u64
        }

        /// A disk with a table of 128 entries, as tools write it.
        fn new(block_size: usize, partitions: &[([u8; 16], u64, u64)]) -> Disk {
            let blocks = 200u64;
            let mut disk = Disk {
                block_size,
                data: vec![0; blocks as usize * block_size],
            };
            disk.data[446 + 4] = 0xee;
            disk.data[510..512].copy_from_slice(&[0x55, 0xaa]);
            let mut table = vec![0; 128 * 128];
            for (entry, (kind, first, last)) in table.chunks_mut(128).zip(partitions) {
                entry[..16].copy_from_slice(kind);
                entry[16..32].fill(1);
                entry[32..40].copy_from_slice(&first.to_le_bytes());
                entry[40..48].copy_from_slice(&last.to_le_bytes());
            }
            let length = (table.len() / block_size) as u64;
            for (own, other, at) in [(1, blocks - 1, 2), (blocks - 1, 1, blocks - 1 - length)] {
                let mut header = vec![0; block_size];
                header[..8].copy_from_slice(b"EFI PART");
                header[8..12].copy_from_slice(&0x1_0000u32.to_le_bytes());
                header[12..16].copy_from_slice(&92u32.to_le_bytes());
                for (place, value) in [
                    (24, own),
                    (32, other),
                    (40, 2 + length),
                    (48, blocks - 2 - length),
                    (72, at),
                ] {
                    header[place..place + 8].copy_from_slice(&value.to_le_bytes());
                }
                header[80..84].copy_from_slice(&128u32.to_le_bytes());
                header[84..88].copy_from_slice(&128u32.to_le_bytes());
                header[88..92].copy_from_slice(&crc32(&table).to_le_bytes());
                let sum = crc32(&header[..92]);
                header[16..20].copy_from_slice(&sum.to_le_bytes());
                let place = own as usize * block_size;
                disk.data[place..place + block_size].copy_from_slice(&header);
                let place = at as usize * block_size;
                disk.data[place..place + table.len()].copy_from_slice(&table);
            }
            disk
        }

        fn find(&self) -> Result<Vec<Partition>, GptError> {
            run_ready(find(
                SYNORDEL_STORE,
                self.block_size,
                self.blocks(),
                async |first: u64, count: usize| {
                    let at = first as usize * self.block_size;
                    let part = self.data.get(at..at + count * self.block_size);
                    part.map(<[u8]>::to_vec).ok_or(())
                },
            ))
            .unwrap()
        }
    }

    #[test]
    fn checksum() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn finds_partitions() {
        for block_size in [512, 4096] {
            let disk = Disk::new(
                block_size,
                &[
                    (OTHER, 40, 49),
                    (SYNORDEL_STORE, 50, 99),
                    (SYNORDEL_STORE, 100, 100),
                ],
            );
            let expected = [
                Partition {
                    first: 50,
                    blocks: 50,
                },
                Partition {
                    first: 100,
                    blocks: 1,
                },
            ];
            assert_eq!(disk.find().unwrap(), expected);
        }
        let disk = Disk::new(512, &[(OTHER, 40, 49)]);
        assert_eq!(disk.find(), Ok(Vec::new()));
        assert_eq!(Disk::new(512, &[]).find(), Ok(Vec::new()));
    }

    #[test]
    fn uses_the_backup() {
        let good = Disk::new(512, &[(SYNORDEL_STORE, 50, 99)]);
        // Header, table, everything at the start
        for damage in [512..520, 1024..1025, 0..17408] {
            let mut disk = Disk::new(512, &[(SYNORDEL_STORE, 50, 99)]);
            disk.data[damage].fill(0);
            assert_eq!(disk.find(), good.find());
        }
        // Both
        let mut disk = Disk::new(512, &[(SYNORDEL_STORE, 50, 99)]);
        disk.data[512..1024].fill(0);
        let end = disk.data.len();
        disk.data[end - 512..].fill(0);
        assert_eq!(disk.find(), Err(GptError::NoTable));
    }

    #[test]
    fn refuses_doubtful_tables() {
        for partitions in [
            // Overlapping, behind the end, inside of the table, backwards
            [(SYNORDEL_STORE, 50, 99), (OTHER, 99, 120)],
            [(SYNORDEL_STORE, 50, 1000), (OTHER, 40, 41)],
            [(SYNORDEL_STORE, 2, 99), (OTHER, 120, 121)],
            [(SYNORDEL_STORE, 99, 50), (OTHER, 120, 121)],
        ] {
            assert_eq!(Disk::new(512, &partitions).find(), Err(GptError::NoTable));
        }
        // An old table was written over the new one.
        let mut disk = Disk::new(512, &[(SYNORDEL_STORE, 50, 99)]);
        disk.data[446 + 4] = 0x83;
        assert_eq!(disk.find(), Err(GptError::NoTable));
    }

    #[test]
    fn any_damage_is_harmless() {
        let good = Disk::new(512, &[(SYNORDEL_STORE, 50, 99)]);
        let expected = good.find();
        for at in 0..512 * 40 {
            let mut disk = Disk {
                block_size: 512,
                data: good.data.clone(),
            };
            disk.data[at] ^= 0x5a;
            let found = disk.find();
            // One end is always intact.
            assert!(found == expected || at < 512, "{at}: {found:?}");
        }
    }
}
