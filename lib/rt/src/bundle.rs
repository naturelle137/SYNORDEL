//! Reader for the system bundle, see `abi::bundle`.

use core::fmt;

use synordel_sys::abi::PAGE_SIZE;
use synordel_sys::abi::bundle::{BUNDLE_MAGIC, BundleEntry, BundleHeader};
use synordel_sys::{Access, Error, Memory, Result};

const HEADER_SIZE: usize = size_of::<BundleHeader>();
const ENTRY_SIZE: usize = size_of::<BundleEntry>();

/// The table of a bundle and its content. The loader has checked the hashes;
/// this only makes sure that no offset leaves the bundle.
#[derive(Clone, Copy)]
pub struct Bundle<'a> {
    bytes: &'a [u8],
    count: usize,
    generation: u32,
}

/// One file of the bundle.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    /// Page-aligned offset in the bundle.
    pub offset: usize,
    pub data: &'a [u8],
    /// BLAKE3 of the content.
    pub hash: [u8; 32],
}

impl fmt::Debug for Entry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({} bytes)", self.name, self.data.len())
    }
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..)?.first_chunk().copied()
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    field(bytes, offset).map(u32::from_le_bytes)
}

fn size_at(bytes: &[u8], offset: usize) -> Option<usize> {
    usize::try_from(field(bytes, offset).map(u64::from_le_bytes)?).ok()
}

impl<'a> Bundle<'a> {
    /// Checks header and table; `None` if this is not a bundle.
    pub fn parse(bytes: &'a [u8]) -> Option<Bundle<'a>> {
        if field(bytes, 0)? != BUNDLE_MAGIC {
            return None;
        }
        let count = u32_at(bytes, 8)? as usize;
        let generation = u32_at(bytes, 12)?;
        // The mapping may be longer because it ends with a page.
        let bytes = bytes.get(..size_at(bytes, 16)?)?;
        let table_end = count.checked_mul(ENTRY_SIZE)?.checked_add(HEADER_SIZE)?;
        if table_end > bytes.len() {
            return None;
        }
        let bundle = Bundle {
            bytes,
            count,
            generation,
        };
        (0..count)
            .all(|index| bundle.entry(index).is_some())
            .then_some(bundle)
    }

    fn entry(&self, index: usize) -> Option<Entry<'a>> {
        let start = HEADER_SIZE + index * ENTRY_SIZE;
        let entry = self.bytes.get(start..start + ENTRY_SIZE)?;
        let name = &entry[..64];
        let length = name.iter().position(|&byte| byte == 0).unwrap_or(64);
        let offset = size_at(entry, 64)?;
        let size = size_at(entry, 72)?;
        if !offset.is_multiple_of(PAGE_SIZE) {
            return None;
        }
        Some(Entry {
            name: core::str::from_utf8(&name[..length]).ok()?,
            offset,
            data: self.bytes.get(offset..offset.checked_add(size)?)?,
            hash: field(entry, 80)?,
        })
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn entries(&self) -> impl Iterator<Item = Entry<'a>> + use<'a> {
        let bundle = *self;
        (0..bundle.count).filter_map(move |index| bundle.entry(index))
    }

    /// Entry such as `component/storage`.
    pub fn find(&self, name: &str) -> Option<Entry<'a>> {
        self.entries().find(|entry| entry.name == name)
    }
}

impl fmt::Debug for Bundle<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.entries()).finish()
    }
}

/// Maps a bundle for good and reads its table.
pub fn open(memory: &Memory) -> Result<Bundle<'static>> {
    Bundle::parse(memory.map(Access::Read)?.leak()).ok_or(Error::Invalid)
}

/// Memory object over one entry of the bundle in `memory`, for a component
/// with a `Bundle` grant. It ends with a page; the exact size is in `entry`.
pub fn entry_memory(memory: &Memory, entry: &Entry<'_>) -> Result<Memory> {
    memory.slice(entry.offset, entry.data.len().max(1))
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;

    fn sample(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut table = Vec::new();
        let mut data = Vec::new();
        let start = (HEADER_SIZE + entries.len() * ENTRY_SIZE).next_multiple_of(PAGE_SIZE);
        for (name, content) in entries {
            let mut padded = [0; 64];
            padded[..name.len()].copy_from_slice(name.as_bytes());
            table.extend(padded);
            table.extend((start + data.len()).to_le_bytes());
            table.extend(content.len().to_le_bytes());
            table.extend([7; 32]);
            data.extend_from_slice(content);
            data.resize(data.len().next_multiple_of(PAGE_SIZE), 0);
        }
        let mut bundle = BUNDLE_MAGIC.to_vec();
        bundle.extend((entries.len() as u32).to_le_bytes());
        bundle.extend(3u32.to_le_bytes());
        bundle.extend((start + data.len()).to_le_bytes());
        bundle.extend(table);
        bundle.resize(start, 0);
        bundle.extend(data);
        bundle
    }

    #[test]
    fn entries_are_found_and_shared() {
        let bytes = sample(&[
            ("component/a", b"aaaa"),
            ("font/x", &[1; 5000]),
            ("empty", b""),
        ]);
        let memory = Memory::create(bytes.len()).unwrap();
        memory.write(0, &bytes).unwrap();
        let bundle = open(&memory).unwrap();
        assert_eq!(bundle.generation(), 3);
        assert_eq!(bundle.entries().count(), 3);
        assert_eq!(bundle.find("component/a").unwrap().data, b"aaaa");
        assert!(bundle.find("component").is_none());
        let font = bundle.find("font/x").unwrap();
        assert_eq!(font.hash, [7; 32]);
        let shared = entry_memory(&memory, &font).unwrap();
        let mapping = shared.map_range(0, font.data.len(), Access::Read).unwrap();
        assert_eq!(mapping.as_slice(), [1; 5000]);
    }

    #[test]
    fn damaged_bundles_are_refused() {
        let good = sample(&[("a", b"content"), ("b", b"more")]);
        assert!(Bundle::parse(&good).is_some());
        assert!(Bundle::parse(&good[..good.len() - 1]).is_none());
        assert!(Bundle::parse(&vec![0; 4096]).is_none());
        // Offset, size and count pointing outside.
        for (at, value) in [(24 + 64, 1 << 40), (24 + 72, u64::MAX), (8, 0xffff_ffff)] {
            let mut bad = good.clone();
            bad[at..at + 8].copy_from_slice(&u64::to_le_bytes(value));
            assert!(Bundle::parse(&bad).is_none(), "{at}");
        }
        for at in 0..HEADER_SIZE + 2 * ENTRY_SIZE {
            for value in [0, 0x7f, 0xff] {
                let mut bad = good.clone();
                bad[at] = value;
                if let Some(bundle) = Bundle::parse(&bad) {
                    let _ = bundle
                        .entries()
                        .map(|entry| entry.data.len())
                        .sum::<usize>();
                }
            }
        }
    }
}
