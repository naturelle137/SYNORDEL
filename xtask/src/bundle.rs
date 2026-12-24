//! Writes a system bundle, see `abi/src/bundle.rs`.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use synordel_abi::PAGE_SIZE;
use synordel_abi::bundle::{BUNDLE_MAGIC, BundleEntry, BundleHeader};

const HEADER: usize = size_of::<BundleHeader>();
const ENTRY: usize = size_of::<BundleEntry>();
const NAME: usize = 64;

/// Entry name → content. Sorted, so equal input gives equal bytes.
pub type Contents = BTreeMap<String, Vec<u8>>;

pub fn write(generation: u32, contents: &Contents) -> Result<Vec<u8>> {
    // Written field by field: the layout is fixed by `repr(C)` without gaps.
    const { assert!(HEADER == 24 && ENTRY == 112) };
    let mut table = Vec::new();
    let mut data = Vec::new();
    let start = (HEADER + ENTRY * contents.len()).next_multiple_of(PAGE_SIZE);
    for (name, content) in contents {
        ensure!(
            !name.is_empty() && name.len() < NAME,
            "bundle entry `{name}`: 1 to 63 bytes are possible"
        );
        let mut padded = [0; NAME];
        padded[..name.len()].copy_from_slice(name.as_bytes());
        table.extend_from_slice(&padded);
        table.extend_from_slice(&((start + data.len()) as u64).to_le_bytes());
        table.extend_from_slice(&(content.len() as u64).to_le_bytes());
        table.extend_from_slice(blake3::hash(content).as_bytes());
        data.extend_from_slice(content);
        data.resize(data.len().next_multiple_of(PAGE_SIZE), 0);
    }
    let mut bundle = Vec::with_capacity(start + data.len());
    bundle.extend_from_slice(&BUNDLE_MAGIC);
    bundle.extend_from_slice(&u32::try_from(contents.len())?.to_le_bytes());
    bundle.extend_from_slice(&generation.to_le_bytes());
    bundle.extend_from_slice(&((start + data.len()) as u64).to_le_bytes());
    bundle.extend_from_slice(&table);
    bundle.resize(start, 0);
    bundle.extend_from_slice(&data);
    Ok(bundle)
}

/// Contents of a bundle written by [`write`].
pub fn read(bundle: &[u8]) -> Result<Contents> {
    let field = |at: usize| -> Result<usize> {
        let bytes = bundle.get(at..).and_then(|rest| rest.first_chunk::<8>());
        let bytes = bytes.context("bundle is truncated")?;
        Ok(usize::try_from(u64::from_le_bytes(*bytes))?)
    };
    ensure!(bundle.starts_with(&BUNDLE_MAGIC), "not a bundle");
    let count = field(8)? & 0xffff_ffff;
    let mut contents = Contents::new();
    for index in 0..count {
        let at = HEADER + index * ENTRY;
        let (offset, size) = (field(at + NAME)?, field(at + NAME + 8)?);
        let name = bundle[at..at + NAME].split(|&byte| byte == 0).next();
        let name = std::str::from_utf8(name.unwrap_or_default())?;
        let content = offset
            .checked_add(size)
            .and_then(|end| bundle.get(offset..end))
            .context("bundle is truncated")?;
        contents.insert(name.to_owned(), content.to_vec());
    }
    Ok(contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn layout_matches_the_interface() {
        let contents = Contents::from([
            ("component/init".to_owned(), vec![1; 5000]),
            ("font/inter".to_owned(), vec![2; 10]),
        ]);
        let bundle = write(9, &contents).unwrap();
        let u64_at = |at: usize| u64::from_le_bytes(bundle[at..at + 8].try_into().unwrap());
        assert_eq!(bundle[..8], BUNDLE_MAGIC);
        assert_eq!(bundle[offset_of!(BundleHeader, count)], 2);
        assert_eq!(bundle[offset_of!(BundleHeader, generation)], 9);
        assert_eq!(u64_at(offset_of!(BundleHeader, size)), bundle.len() as u64);

        let second = HEADER + ENTRY;
        assert_eq!(&bundle[second..second + 11], b"font/inter\0");
        let offset = u64_at(second + offset_of!(BundleEntry, offset)) as usize;
        assert_eq!(offset, 4096 + 8192);
        assert_eq!(u64_at(second + offset_of!(BundleEntry, size)), 10);
        assert_eq!(bundle[offset..offset + 10], [2; 10]);
        let hash = second + offset_of!(BundleEntry, hash);
        assert_eq!(&bundle[hash..hash + 32], blake3::hash(&[2; 10]).as_bytes());
        assert!(bundle.len().is_multiple_of(PAGE_SIZE));
        assert_eq!(bundle, write(9, &contents).unwrap());

        assert_eq!(read(&bundle).unwrap(), contents);
        assert!(read(&bundle[..bundle.len() - 4096]).is_err());
        assert!(read(&bundle[..100]).is_err());
    }

    #[test]
    fn long_names_are_refused() {
        let contents = Contents::from([("x".repeat(64), Vec::new())]);
        assert!(write(1, &contents).is_err());
    }
}
