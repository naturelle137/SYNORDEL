//! The two superblocks. A generation is written to slot `generation % 2`,
//! after everything it refers to is durable.

use alloc::string::String;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::io::BLOCK_SIZE;
use crate::page::Ptr;
use crate::space::{Entry, Geometry, TOP_ENTRIES};

pub(crate) const MAGIC: [u8; 8] = *b"SYNSTORE";
/// Format version this code writes. See `docs/store-format.md`.
pub const FORMAT_VERSION: u32 = 1;
/// Slots lie apart, so that one bad sector or erase block does not hit both.
pub(crate) const SLOTS: [u64; 2] = [0, 16];
/// A second place for what each slot holds, in the reserved blocks behind it.
/// Without it an unreadable slot leaves open whether it held the newest
/// generation.
pub(crate) const COPIES: [u64; 2] = [8, 24];
/// Compatible feature: this superblock was written with its copy.
const HAS_COPY: u32 = 1;
/// Longest label in bytes.
pub const MAX_LABEL: usize = 64;

const ENTRIES_AT: usize = 256;
const SUM_AT: usize = BLOCK_SIZE - 32;

/// Totals kept with every generation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub objects: u64,
    pub versions: u64,
    pub chunks: u64,
    /// Bytes not stored again thanks to deduplication.
    pub saved: u64,
    /// Generation of the newest snapshot, 0 = none.
    pub last_snapshot: u64,
    /// Source of numbers for uploads.
    pub next_upload: u64,
    /// Undo records kept.
    pub undo: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct Superblock {
    pub uuid: [u8; 16],
    pub label: String,
    pub capacity: u64,
    pub generation: u64,
    pub time: i64,
    pub root: Ptr,
    pub counters: Counters,
    /// Top level of the space map.
    pub map: Vec<Entry>,
}

fn u64_at(raw: &[u8; BLOCK_SIZE], at: usize) -> u64 {
    let mut v = [0; 8];
    v.copy_from_slice(&raw[at..at + 8]);
    u64::from_le_bytes(v)
}

fn u32_at(raw: &[u8; BLOCK_SIZE], at: usize) -> u32 {
    let mut v = [0; 4];
    v.copy_from_slice(&raw[at..at + 4]);
    u32::from_le_bytes(v)
}

impl Superblock {
    pub fn encode(&self) -> [u8; BLOCK_SIZE] {
        let mut raw = [0; BLOCK_SIZE];
        raw[..8].copy_from_slice(&MAGIC);
        raw[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        // 12: incompatible feature flags, none yet. 16: compatible ones.
        raw[16..20].copy_from_slice(&HAS_COPY.to_le_bytes());
        raw[20..24].copy_from_slice(&(self.map.len() as u32).to_le_bytes());
        raw[24..40].copy_from_slice(&self.uuid);
        raw[40..40 + self.label.len()].copy_from_slice(self.label.as_bytes());
        let c = &self.counters;
        let numbers = [
            self.capacity,
            self.generation,
            self.time as u64,
            c.objects,
            c.versions,
            c.chunks,
            c.saved,
            c.last_snapshot,
            c.next_upload,
            c.undo,
        ];
        for (i, n) in numbers.iter().enumerate() {
            raw[104 + 8 * i..112 + 8 * i].copy_from_slice(&n.to_le_bytes());
        }
        raw[184..208].copy_from_slice(&self.root.encode());
        for (i, entry) in self.map.iter().enumerate() {
            entry.write(&mut raw[ENTRIES_AT + Entry::SIZE * i..][..Entry::SIZE]);
        }
        let sum = blake3::hash(&raw[..SUM_AT]);
        raw[SUM_AT..].copy_from_slice(sum.as_bytes());
        raw
    }

    /// `NotAStore` without the magic, `Corrupt` when torn or damaged,
    /// `Unsupported` when intact but newer. Magic, version and checksum keep
    /// their places in every format version.
    pub fn decode(raw: &[u8; BLOCK_SIZE]) -> Result<Self> {
        if raw[..8] != MAGIC {
            return Err(Error::NotAStore);
        }
        if raw[SUM_AT..] != *blake3::hash(&raw[..SUM_AT]).as_bytes() {
            return Err(Error::Corrupt);
        }
        if u32_at(raw, 8) != FORMAT_VERSION || u32_at(raw, 12) != 0 {
            return Err(Error::Unsupported);
        }
        let label = raw[40..104].split(|b| *b == 0).next().unwrap_or(&[]);
        let label = core::str::from_utf8(label).map_err(|_| Error::Corrupt)?;
        let number = |i: usize| u64_at(raw, 104 + 8 * i);
        let mut uuid = [0; 16];
        uuid.copy_from_slice(&raw[24..40]);
        let mut root = [0; 24];
        root.copy_from_slice(&raw[184..208]);
        // Far beyond anything real, and low enough to count on from.
        if (0..10).any(|i| i != 2 && number(i) >> 60 != 0) {
            return Err(Error::Corrupt);
        }
        let capacity = number(0);
        let geometry = Geometry::new(capacity)?;
        let entries = u32_at(raw, 20) as usize;
        if entries > TOP_ENTRIES || entries as u64 != geometry.top().count {
            return Err(Error::Corrupt);
        }
        Ok(Superblock {
            uuid,
            label: label.into(),
            capacity,
            generation: number(1),
            time: number(2) as i64,
            root: Ptr::decode(&root),
            counters: Counters {
                objects: number(3),
                versions: number(4),
                chunks: number(5),
                saved: number(6),
                last_snapshot: number(7),
                next_upload: number(8),
                undo: number(9),
            },
            map: (0..entries)
                .map(|i| Entry::read(&raw[ENTRIES_AT + Entry::SIZE * i..][..Entry::SIZE]))
                .collect::<Result<_>>()?,
        })
    }
}
