//! Tree pages: immutable, prefix compressed, always packed.
//!
//! ```text
//! 0  magic "SYNT"   4 level (0 = leaf)   5 prefix length   6 count u16
//! 8  birth generation u64   16 reserved [u8; 8]
//! 24 common key prefix · offsets u16 × count · free · cells
//! cell: key length u8, value length u16, key without prefix, value
//! ```
//!
//! Inner pages hold 24-byte child pointers as values. The key of their first
//! cell is not stored; it stands for "smaller than everything".

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::error::{Error, Result};
use crate::io::BLOCK_SIZE;

const MAGIC: [u8; 4] = *b"SYNT";
const HEADER: usize = 24;
const CELL: usize = 3;
const POINTER: usize = 24;
pub(crate) const MAX_KEY: usize = 255;
pub(crate) const MAX_VALUE: usize = 1024;
/// Below this a page looks for a neighbour to merge with.
pub(crate) const UNDERFULL: usize = BLOCK_SIZE / 4;
/// A merged page keeps room, so that merge and split do not alternate.
pub(crate) const MERGED: usize = BLOCK_SIZE * 7 / 8;

pub(crate) type Sum = [u8; 16];

pub(crate) fn checksum(data: &[u8]) -> Sum {
    let mut sum = [0; 16];
    sum.copy_from_slice(&blake3::hash(data).as_bytes()[..16]);
    sum
}

/// Address and checksum of a page. During a transaction new pages have a
/// temporary address and no checksum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ptr {
    pub addr: u64,
    pub sum: Sum,
}

const TEMP: u64 = 1 << 63;

impl Ptr {
    pub const NULL: Ptr = Ptr {
        addr: 0,
        sum: [0; 16],
    };
    pub fn temp(n: u64) -> Self {
        Ptr {
            addr: TEMP | n,
            sum: [0; 16],
        }
    }
    pub fn is_null(&self) -> bool {
        self.addr == 0
    }
    pub fn is_temp(&self) -> bool {
        self.addr & TEMP != 0
    }
    pub fn encode(&self) -> [u8; POINTER] {
        let mut out = [0; POINTER];
        out[..8].copy_from_slice(&self.addr.to_le_bytes());
        out[8..].copy_from_slice(&self.sum);
        out
    }
    pub fn decode(raw: &[u8; POINTER]) -> Self {
        let mut addr = [0; 8];
        addr.copy_from_slice(&raw[..8]);
        let mut sum = [0; 16];
        sum.copy_from_slice(&raw[8..]);
        Ptr {
            addr: u64::from_le_bytes(addr),
            sum,
        }
    }
}

/// One entry, its key possibly split at the prefix of the page it comes from.
#[derive(Clone, Copy)]
pub(crate) struct Cell<'a> {
    pub prefix: &'a [u8],
    pub suffix: &'a [u8],
    pub value: &'a [u8],
}

impl<'a> Cell<'a> {
    pub fn new(key: &'a [u8], value: &'a [u8]) -> Self {
        Cell {
            prefix: &[],
            suffix: key,
            value,
        }
    }
    pub fn key_len(&self) -> usize {
        self.prefix.len() + self.suffix.len()
    }
    pub fn key(&self) -> Vec<u8> {
        [self.prefix, self.suffix].concat()
    }
    fn byte(&self, i: usize) -> u8 {
        match i.checked_sub(self.prefix.len()) {
            Some(i) => self.suffix[i],
            None => self.prefix[i],
        }
    }
    fn common(&self, other: &Cell) -> usize {
        let n = self.key_len().min(other.key_len());
        (0..n).find(|&i| self.byte(i) != other.byte(i)).unwrap_or(n)
    }
    /// Appends the key from byte `skip` on.
    fn write_key(&self, skip: usize, out: &mut [u8]) {
        let head = self.prefix.get(skip..).unwrap_or(&[]);
        out[..head.len()].copy_from_slice(head);
        let tail = &self.suffix[skip.saturating_sub(self.prefix.len())..];
        out[head.len()..].copy_from_slice(tail);
    }
}

pub(crate) struct Page(Box<[u8; BLOCK_SIZE]>);

fn u16_at(raw: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([raw[at], raw[at + 1]]))
}

impl Page {
    /// Accepts a page from the device after checking its structure, so that
    /// all accessors stay inside the page.
    pub fn parse(raw: Box<[u8; BLOCK_SIZE]>) -> Result<Self> {
        let page = Page(raw);
        let slots = HEADER + page.prefix().map_or(BLOCK_SIZE, <[u8]>::len);
        let count = page.len();
        if page.0[..4] != MAGIC || count == 0 || slots + 2 * count > BLOCK_SIZE {
            return Err(Error::Corrupt);
        }
        for i in 0..count {
            let at = u16_at(&page.0[..], slots + 2 * i);
            if at < slots + 2 * count || at + CELL > BLOCK_SIZE {
                return Err(Error::Corrupt);
            }
            let (key, value) = (usize::from(page.0[at]), u16_at(&page.0[..], at + 1));
            let whole_key = key + usize::from(page.0[5]);
            let bad = match page.level() {
                0 => value > MAX_VALUE || whole_key == 0,
                _ => value != POINTER,
            };
            if at + CELL + key + value > BLOCK_SIZE || bad || whole_key > MAX_KEY {
                return Err(Error::Corrupt);
            }
        }
        Ok(page)
    }

    fn prefix(&self) -> Option<&[u8]> {
        self.0.get(HEADER..HEADER + usize::from(self.0[5]))
    }

    pub fn raw(&self) -> &[u8; BLOCK_SIZE] {
        &self.0
    }
    pub fn level(&self) -> u8 {
        self.0[4]
    }
    pub fn len(&self) -> usize {
        u16_at(&self.0[..], 6)
    }
    pub fn birth(&self) -> u64 {
        let mut raw = [0; 8];
        raw.copy_from_slice(&self.0[8..16]);
        u64::from_le_bytes(raw)
    }

    pub fn cell(&self, i: usize) -> Cell<'_> {
        let prefix_len = usize::from(self.0[5]);
        let at = u16_at(&self.0[..], HEADER + prefix_len + 2 * i);
        let (key, value) = (usize::from(self.0[at]), u16_at(&self.0[..], at + 1));
        let body = &self.0[at + CELL..at + CELL + key + value];
        let first_inner = self.level() > 0 && i == 0;
        Cell {
            prefix: if first_inner {
                &[]
            } else {
                &self.0[HEADER..HEADER + prefix_len]
            },
            suffix: &body[..key],
            value: &body[key..],
        }
    }

    pub fn cells(&self) -> impl Iterator<Item = Cell<'_>> {
        (0..self.len()).map(|i| self.cell(i))
    }

    pub fn child(&self, i: usize) -> Ptr {
        let mut raw = [0; POINTER];
        raw.copy_from_slice(self.cell(i).value);
        Ptr::decode(&raw)
    }

    /// Points child `i` somewhere else without moving anything.
    pub fn set_child(&mut self, i: usize, ptr: Ptr) {
        let at = u16_at(&self.0[..], HEADER + usize::from(self.0[5]) + 2 * i);
        let at = at + CELL + usize::from(self.0[at]);
        self.0[at..at + POINTER].copy_from_slice(&ptr.encode());
    }

    /// Position of `key`, or where it belongs.
    pub fn find(&self, key: &[u8]) -> core::result::Result<usize, usize> {
        let from = usize::from(self.level() > 0);
        let prefix = &self.0[HEADER..HEADER + usize::from(self.0[5])];
        let rest = match key.get(..prefix.len()) {
            Some(head) => match head.cmp(prefix) {
                Ordering::Equal => &key[prefix.len()..],
                Ordering::Less => return Err(from),
                Ordering::Greater => return Err(self.len()),
            },
            None if key < prefix => return Err(from),
            None => return Err(self.len()),
        };
        let (mut lo, mut hi) = (from, self.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.cell(mid).suffix.cmp(rest) {
                Ordering::Equal => return Ok(mid),
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
            }
        }
        Err(lo)
    }

    /// Whether a leaf must contain `key` if the tree does.
    pub fn spans(&self, key: &[u8]) -> bool {
        let at = self.find(key);
        at != Err(0) && at != Err(self.len())
    }

    /// Child whose range includes `key`.
    pub fn child_for(&self, key: &[u8]) -> usize {
        match self.find(key) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// Bytes `cells` take in one page.
    pub fn size_of(level: u8, cells: &[Cell]) -> usize {
        let prefix = common_prefix(level, cells);
        let mut size = HEADER + prefix;
        for (i, cell) in cells.iter().enumerate() {
            let key = if level > 0 && i == 0 {
                0
            } else {
                cell.key_len() - prefix
            };
            size += 2 + CELL + key + cell.value.len();
        }
        size
    }

    /// Packs `cells`; they must fit.
    pub fn build(level: u8, birth: u64, cells: &[Cell]) -> Page {
        let prefix = common_prefix(level, cells);
        let mut raw = Box::new([0u8; BLOCK_SIZE]);
        raw[..4].copy_from_slice(&MAGIC);
        raw[4] = level;
        raw[5] = prefix as u8;
        raw[6..8].copy_from_slice(&(cells.len() as u16).to_le_bytes());
        raw[8..16].copy_from_slice(&birth.to_le_bytes());
        if let (Some(cell), true) = (cells.last(), prefix > 0) {
            for i in 0..prefix {
                raw[HEADER + i] = cell.byte(i);
            }
        }
        let mut end = BLOCK_SIZE;
        for (i, cell) in cells.iter().enumerate() {
            let skip = if level > 0 && i == 0 {
                cell.key_len()
            } else {
                prefix
            };
            let key = cell.key_len() - skip;
            end -= CELL + key + cell.value.len();
            raw[end] = key as u8;
            raw[end + 1..end + 3].copy_from_slice(&(cell.value.len() as u16).to_le_bytes());
            cell.write_key(skip, &mut raw[end + CELL..end + CELL + key]);
            raw[end + CELL + key..end + CELL + key + cell.value.len()].copy_from_slice(cell.value);
            let slot = HEADER + prefix + 2 * i;
            raw[slot..slot + 2].copy_from_slice(&(end as u16).to_le_bytes());
        }
        Page(raw)
    }

    /// Packs `cells` into as few pages as sensible, each with the key that
    /// separates it from its left neighbour. `edited` is the position of the
    /// change: at the edges the page is cut there, so that ascending keys
    /// fill pages completely.
    pub fn build_all(
        level: u8,
        birth: u64,
        cells: &[Cell],
        edited: usize,
        out: &mut Vec<(Vec<u8>, Page)>,
    ) {
        if Self::size_of(level, cells) <= BLOCK_SIZE || cells.len() < 2 {
            let separator = match out.is_empty() {
                true => Vec::new(),
                false => cells[0].key(),
            };
            out.push((separator, Page::build(level, birth, cells)));
            return;
        }
        let cut = if edited.checked_add(1) == Some(cells.len()) {
            cells.len() - 1
        } else if edited == 0 {
            1
        } else {
            let weight = |c: &Cell| c.suffix.len() + c.value.len() + CELL + 2;
            let half = cells.iter().map(weight).sum::<usize>() / 2;
            let mut sum = 0;
            let cut = cells.iter().take_while(|c| {
                sum += weight(c);
                sum <= half
            });
            cut.count().clamp(1, cells.len() - 1)
        };
        let (left, right) = cells.split_at(cut);
        // The halves are cut in the middle if they still do not fit.
        Self::build_all(level, birth, left, left.len() / 2, out);
        let first = out.len();
        Self::build_all(level, birth, right, right.len() / 2, out);
        if level == 0 {
            // Any key above the left page separates; the shortest keeps inner
            // pages wide.
            let keep = left[left.len() - 1].common(&right[0]) + 1;
            out[first].0.truncate(keep);
        }
    }
}

fn common_prefix(level: u8, cells: &[Cell]) -> usize {
    let keyed = if level > 0 { &cells[1..] } else { cells };
    match keyed {
        [] => 0,
        [_] => 0,
        [first, .., last] => first.common(last),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn finds_every_key_with_and_without_prefix() {
        let keys: Vec<Vec<u8>> = (0..40)
            .map(|i| format!("common/{:03}", i * 2).into_bytes())
            .collect();
        let cells: Vec<Cell> = keys.iter().map(|k| Cell::new(k, b"v")).collect();
        let page = Page::parse(Page::build(0, 9, &cells).0).unwrap();
        assert_eq!((page.birth(), page.len()), (9, 40));
        assert_eq!(page.0[5] as usize, "common/0".len());
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(page.find(key), Ok(i));
            assert_eq!(page.cell(i).key(), *key);
        }
        assert_eq!(page.find(b"common/001"), Err(1));
        assert_eq!(page.find(b"a"), Err(0));
        assert_eq!(page.find(b"commo"), Err(0));
        assert_eq!(page.find(b"d"), Err(40));
    }

    #[test]
    fn splits_keep_order_and_separate() {
        let keys: Vec<Vec<u8>> = (0..300u32)
            .map(|i| [&[1u8; 16][..], &i.to_be_bytes()].concat())
            .collect();
        let value = [7; 40];
        let cells: Vec<Cell> = keys.iter().map(|k| Cell::new(k, &value)).collect();
        let mut pages = vec![];
        Page::build_all(0, 1, &cells, 100, &mut pages);
        assert!(pages.len() > 1);
        let mut n = 0;
        let mut last: Vec<u8> = vec![];
        for (separator, page) in &pages {
            assert!(*separator <= page.cell(0).key() && (n == 0 || *separator > last));
            for cell in page.cells() {
                assert_eq!(cell.key(), keys[n]);
                n += 1;
            }
            last = page.cell(page.len() - 1).key();
        }
        assert_eq!(n, 300);
    }

    #[test]
    fn damaged_pages_are_rejected_or_harmless() {
        let keys: Vec<Vec<u8>> = (0..50u8).map(|i| vec![3, 3, i]).collect();
        let cells: Vec<Cell> = keys.iter().map(|k| Cell::new(k, b"value")).collect();
        let good = Page::build(0, 1, &cells);
        for at in 0..BLOCK_SIZE {
            for bit in 0..8 {
                let mut raw = Box::new(*good.raw());
                raw[at] ^= 1 << bit;
                if let Ok(page) = Page::parse(raw) {
                    let _ = page.find(&[3, 3, 20]);
                    page.cells().for_each(|c| drop(c.key()));
                }
            }
        }
    }
}
