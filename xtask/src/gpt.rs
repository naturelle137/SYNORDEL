//! GUID partition table with a single partition.
//!
//! Written here instead of with a crate because the bytes must be the same
//! for the same input, down to the identifiers.

use std::io::{Read, Seek, SeekFrom, Write};

use anyhow::{Context, Result, ensure};

pub const SECTOR: u64 = 512;
/// First sector of the partition: 1 MiB, aligned for every disk.
pub const FIRST: u64 = 2048;

/// The sector of the data disk at which block `block` of the store begins.
pub fn store_sector(block: u64) -> u64 {
    FIRST + block * (4096 / SECTOR)
}
/// Sectors for the backup table at the end.
const TAIL: u64 = 33;
const ENTRIES: usize = 128;
const ENTRY: usize = 128;

pub type Guid = [u8; 16];

/// `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`
pub const EFI_SYSTEM: Guid = guid(0xc12a7328, 0xf81f, 0x11d2, 0xba4b_00a0_c93e_c93b);
/// `7d1f7a5e-5e0c-4d6b-9c57-53594e4f5244`, see `docs/architecture.md`.
pub const SYNORDEL_STORE: Guid = guid(0x7d1f7a5e, 0x5e0c, 0x4d6b, 0x9c57_5359_4e4f_5244);

/// Mixed-endian encoding of a GUID.
const fn guid(a: u32, b: u16, c: u16, d: u64) -> Guid {
    let (a, b, c, d) = (
        a.to_le_bytes(),
        b.to_le_bytes(),
        c.to_le_bytes(),
        d.to_be_bytes(),
    );
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

/// Turns 16 arbitrary bytes into a valid (version 4) GUID.
pub fn unique(mut bytes: Guid) -> Guid {
    bytes[7] = bytes[7] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    bytes
}

pub struct Layout<'a> {
    pub disk: Guid,
    pub partition_type: Guid,
    pub partition: Guid,
    pub name: &'a str,
    /// Size of the whole disk in sectors.
    pub sectors: u64,
}

impl Layout<'_> {
    /// Sectors of a disk whose partition has `partition` sectors.
    pub fn disk_sectors(partition: u64) -> u64 {
        // Whole MiB, what every virtual disk can represent
        (FIRST + partition + TAIL).next_multiple_of(2048)
    }

    fn last(&self) -> u64 {
        self.sectors - TAIL - 1
    }

    /// Writes protective MBR, table and backup table.
    pub fn write(&self, disk: &mut (impl Write + Seek)) -> Result<()> {
        ensure!(self.sectors > FIRST + TAIL, "disk is too small");
        let mut entries = vec![0; ENTRIES * ENTRY];
        entries[..16].copy_from_slice(&self.partition_type);
        entries[16..32].copy_from_slice(&self.partition);
        entries[32..40].copy_from_slice(&FIRST.to_le_bytes());
        entries[40..48].copy_from_slice(&self.last().to_le_bytes());
        for (target, unit) in entries[56..128]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(self.name.encode_utf16())
        {
            target.copy_from_slice(&unit.to_le_bytes());
        }

        let backup = self.sectors - 1;
        disk.seek(SeekFrom::Start(0))?;
        disk.write_all(&self.protective_mbr())?;
        disk.write_all(&self.header(1, backup, 2, &entries))?;
        disk.write_all(&entries)?;
        disk.seek(SeekFrom::Start((backup - 32) * SECTOR))?;
        disk.write_all(&entries)?;
        disk.write_all(&self.header(backup, 1, backup - 32, &entries))?;
        Ok(())
    }

    fn protective_mbr(&self) -> [u8; 512] {
        let mut sector = [0; 512];
        let size = u32::try_from(self.sectors - 1).unwrap_or(u32::MAX);
        sector[446..462]
            .copy_from_slice(&[0, 0, 2, 0, 0xee, 0xff, 0xff, 0xff, 1, 0, 0, 0, 0, 0, 0, 0]);
        sector[458..462].copy_from_slice(&size.to_le_bytes());
        sector[510..].copy_from_slice(&[0x55, 0xaa]);
        sector
    }

    fn header(&self, own: u64, other: u64, table: u64, entries: &[u8]) -> [u8; 512] {
        let mut sector = [0; 512];
        sector[..8].copy_from_slice(b"EFI PART");
        sector[8..12].copy_from_slice(&0x1_0000u32.to_le_bytes());
        sector[12..16].copy_from_slice(&92u32.to_le_bytes());
        for (at, value) in [
            (24, own),
            (32, other),
            (40, FIRST),
            (48, self.last()),
            (72, table),
        ] {
            sector[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        sector[56..72].copy_from_slice(&self.disk);
        sector[80..84].copy_from_slice(&(ENTRIES as u32).to_le_bytes());
        sector[84..88].copy_from_slice(&(ENTRY as u32).to_le_bytes());
        sector[88..92].copy_from_slice(&crc32fast::hash(entries).to_le_bytes());
        let checksum = crc32fast::hash(&sector[..92]);
        sector[16..20].copy_from_slice(&checksum.to_le_bytes());
        sector
    }
}

/// First partition of a disk written by [`Layout::write`]:
/// (type, offset in bytes, size in bytes).
pub fn first_partition(disk: &mut (impl Read + Seek)) -> Result<(Guid, u64, u64)> {
    let mut sectors = [0; 2 * 512];
    disk.seek(SeekFrom::Start(SECTOR))?;
    disk.read_exact(&mut sectors).context("disk is too small")?;
    ensure!(sectors.starts_with(b"EFI PART"), "disk has no GPT");
    let entry = &sectors[512..];
    let field = |at: usize| u64::from_le_bytes(entry[at..at + 8].try_into().expect("8 bytes"));
    let (first, last) = (field(32), field(40));
    ensure!(first > 0 && last >= first, "disk has no partition");
    let kind = entry[..16].try_into().expect("16 bytes");
    Ok((kind, first * SECTOR, (last + 1 - first) * SECTOR))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn written_table_is_consistent() {
        let sectors = Layout::disk_sectors(100);
        assert_eq!(sectors, 4096);
        let layout = Layout {
            disk: unique([1; 16]),
            partition_type: SYNORDEL_STORE,
            partition: unique([2; 16]),
            name: "Synordel data",
            sectors,
        };
        let mut disk = Cursor::new(vec![0; (sectors * SECTOR) as usize]);
        layout.write(&mut disk).unwrap();
        let data = disk.get_ref();
        for header in [1, sectors as usize - 1] {
            let mut sector = data[header * 512..][..92].to_vec();
            let stored = u32::from_le_bytes(sector[16..20].try_into().unwrap());
            sector[16..20].fill(0);
            assert_eq!(crc32fast::hash(&sector), stored);
            let table = u64::from_le_bytes(sector[72..80].try_into().unwrap()) as usize;
            let entries = crc32fast::hash(&data[table * 512..][..ENTRIES * ENTRY]);
            assert_eq!(sector[88..92], entries.to_le_bytes());
        }
        let size = (sectors - FIRST - TAIL) * SECTOR;
        assert_eq!(
            first_partition(&mut disk).unwrap(),
            (SYNORDEL_STORE, FIRST * SECTOR, size)
        );
    }

    #[test]
    fn guid_encoding() {
        assert_eq!(
            EFI_SYSTEM[..8],
            [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11]
        );
        assert_eq!(&SYNORDEL_STORE[10..], b"SYNORD");
    }
}
