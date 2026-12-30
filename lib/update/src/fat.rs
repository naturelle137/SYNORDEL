//! The parts of FAT32 the system partition needs: read files, add files and
//! directories, remove entries, free what nothing refers to. Long names, one
//! volume, sectors of 512 bytes.
//!
//! The volume is never trusted: every number is checked, chains and
//! directories cannot run in circles.
//!
//! Order of writes is the caller's business: nothing is durable before
//! [`Volume::sync`]. What is allocated reaches the FATs with `sync`, so a
//! loss of power leaves at worst clusters that nothing refers to, which
//! [`Volume::collect_garbage`] frees.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::{Broken, Disk, SECTOR};

/// Why the volume cannot be read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Disk,
    /// Not the FAT32 this module knows, or in disorder.
    Damaged,
    NotFound,
    /// No free cluster left.
    Full,
}

impl From<Broken> for Error {
    fn from(_: Broken) -> Self {
        Error::Disk
    }
}

const END: u32 = 0x0fff_fff8;
const MASK: u32 = 0x0fff_ffff;
const ENTRY: usize = 32;
const DIRECTORY: u8 = 0x10;
const LONG_NAME: u8 = 0x0f;
const DELETED: u8 = 0xe5;
/// Bytes of one transfer.
const RUN: usize = 64 << 10;
/// Entries in one directory; far more than the partition ever has.
const ENTRIES_MAX: usize = 4096;
const DEPTH_MAX: usize = 8;

/// One entry of a directory.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub cluster: u32,
    pub size: u32,
    /// Sector and offset of each slot, the long name first.
    slots: Vec<(u64, usize)>,
}

pub struct Volume<'a, D: Disk> {
    disk: &'a D,
    per_cluster: u32,
    fat_start: u64,
    fat_sectors: u32,
    fats: u32,
    data_start: u64,
    pub root: u32,
    /// Clusters are numbered from 2 to `count + 1`.
    count: u32,
    info_sector: u64,
    fat: Vec<u32>,
    dirty: BTreeSet<usize>,
}

fn u16_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16::from_le_bytes([data[at], data[at + 1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

impl<'a, D: Disk> Volume<'a, D> {
    /// The volume in `sectors` sectors from `start`.
    pub async fn open(disk: &'a D, start: u64, sectors: u64) -> Result<Self, Error> {
        let mut boot = [0; SECTOR];
        disk.read(start, &mut boot).await?;
        let per_cluster = u32::from(boot[13]);
        let reserved = u16_at(&boot, 14);
        let fats = u32::from(boot[16]);
        let total = u64::from(u32_at(&boot, 32));
        let fat_sectors = u32_at(&boot, 36);
        let root = u32_at(&boot, 44);
        let info = u16_at(&boot, 48);
        let data = u64::from(reserved) + u64::from(fats) * u64::from(fat_sectors);
        let valid = boot[510..] == [0x55, 0xaa]
            && u16_at(&boot, 11) == SECTOR as u32
            && per_cluster.is_power_of_two()
            && reserved > 0
            && (1..=2).contains(&fats)
            // FAT32 has neither a fixed root nor 16 bit sizes.
            && u16_at(&boot, 17) == 0
            && u16_at(&boot, 22) == 0
            && fat_sectors > 0
            && total <= sectors
            && data < total;
        if !valid {
            return Err(Error::Damaged);
        }
        let count = (total - data) / u64::from(per_cluster);
        // The FAT has to hold them all; a larger volume than this is not ours.
        if count + 2 > u64::from(fat_sectors) * (SECTOR as u64 / 4) || count > 4 << 20 {
            return Err(Error::Damaged);
        }
        let count = count as u32;
        if root < 2 || root > count + 1 {
            return Err(Error::Damaged);
        }
        let mut volume = Volume {
            disk,
            per_cluster,
            fat_start: start + u64::from(reserved),
            fat_sectors,
            fats,
            data_start: start + data,
            root,
            count,
            info_sector: if info > 0 && info < reserved {
                start + u64::from(info)
            } else {
                0
            },
            fat: Vec::new(),
            dirty: BTreeSet::new(),
        };
        volume.read_fat().await?;
        Ok(volume)
    }

    async fn read_fat(&mut self) -> Result<(), Error> {
        let length = (self.count as usize + 2) * 4;
        let mut bytes = vec![0; length.next_multiple_of(SECTOR)];
        for (index, part) in bytes.chunks_mut(RUN).enumerate() {
            let at = self.fat_start + (index * RUN / SECTOR) as u64;
            self.disk.read(at, part).await?;
        }
        let entries = bytes.as_chunks::<4>().0.iter();
        self.fat = entries
            .take(self.count as usize + 2)
            .map(|entry| u32::from_le_bytes(*entry))
            .collect();
        Ok(())
    }

    pub fn cluster_bytes(&self) -> usize {
        self.per_cluster as usize * SECTOR
    }

    fn sector_of(&self, cluster: u32) -> u64 {
        self.data_start + u64::from(cluster - 2) * u64::from(self.per_cluster)
    }

    fn valid(&self, cluster: u32) -> bool {
        (2..=self.count + 1).contains(&cluster)
    }

    /// The clusters of the chain from `first`.
    fn chain(&self, first: u32) -> Result<Vec<u32>, Error> {
        let mut chain = Vec::new();
        let mut next = first;
        loop {
            if !self.valid(next) || chain.len() as u32 > self.count {
                return Err(Error::Damaged);
            }
            chain.push(next);
            next = self.fat[next as usize] & MASK;
            if next >= END {
                return Ok(chain);
            }
        }
    }

    pub fn free_clusters(&self) -> u32 {
        let entries = self.fat.iter().skip(2);
        entries.filter(|&&entry| entry & MASK == 0).count() as u32
    }

    /// Clusters that `bytes` of content take.
    pub fn clusters_for(&self, bytes: usize) -> u32 {
        bytes.div_ceil(self.cluster_bytes()) as u32
    }

    fn set(&mut self, cluster: u32, value: u32) {
        let entry = &mut self.fat[cluster as usize];
        *entry = *entry & !MASK | value & MASK;
        self.dirty.insert(cluster as usize / (SECTOR / 4));
    }

    /// A new chain of `length` clusters, in the FAT in memory.
    fn allocate(&mut self, length: u32) -> Result<Vec<u32>, Error> {
        let mut chain = Vec::with_capacity(length as usize);
        for cluster in 2..self.count + 2 {
            if chain.len() as u32 == length {
                break;
            }
            if self.fat[cluster as usize] & MASK == 0 {
                chain.push(cluster);
            }
        }
        if (chain.len() as u32) < length {
            return Err(Error::Full);
        }
        for (index, &cluster) in chain.iter().enumerate() {
            let next = chain.get(index + 1).copied().unwrap_or(MASK);
            self.set(cluster, next);
        }
        Ok(chain)
    }

    /// Writes the changed parts of the FATs and waits until everything written
    /// so far is durable.
    pub async fn sync(&mut self) -> Result<(), Error> {
        for &index in &self.dirty {
            let mut sector = [0; SECTOR];
            let entries = self.fat.iter().skip(index * (SECTOR / 4));
            let (words, _) = sector.as_chunks_mut::<4>();
            let mut known = 0;
            for (word, entry) in words.iter_mut().zip(entries) {
                *word = entry.to_le_bytes();
                known += 4;
            }
            if known < SECTOR {
                // The FAT ends in the middle of this sector; keep the rest.
                let mut old = [0; SECTOR];
                let at = self.fat_start + index as u64;
                self.disk.read(at, &mut old).await?;
                sector[known..].copy_from_slice(&old[known..]);
            }
            for copy in 0..self.fats {
                let at = self.fat_start + u64::from(copy) * u64::from(self.fat_sectors);
                self.disk.write(at + index as u64, &sector).await?;
            }
        }
        self.disk.flush().await?;
        self.dirty.clear();
        Ok(())
    }

    /// Marks the count of free clusters as unknown, which it is as soon as
    /// this module allocates.
    pub async fn forget_free_count(&mut self) -> Result<(), Error> {
        if self.info_sector == 0 {
            return Ok(());
        }
        let mut sector = [0; SECTOR];
        self.disk.read(self.info_sector, &mut sector).await?;
        if sector[..4] == *b"RRaA" && sector[484..488] == *b"rrAa" {
            sector[488..496].fill(0xff);
            self.disk.write(self.info_sector, &sector).await?;
        }
        Ok(())
    }

    // ---- reading ------------------------------------------------------------

    pub async fn read_directory(&self, cluster: u32) -> Result<Vec<Entry>, Error> {
        let mut entries = Vec::new();
        let mut name = LongName::default();
        let mut sector = [0; SECTOR];
        for cluster in self.chain(cluster)? {
            for index in 0..u64::from(self.per_cluster) {
                let at = self.sector_of(cluster) + index;
                self.disk.read(at, &mut sector).await?;
                for offset in (0..SECTOR).step_by(ENTRY) {
                    let slot = &sector[offset..offset + ENTRY];
                    match slot[0] {
                        0 => return Ok(entries),
                        DELETED => name = LongName::default(),
                        _ if slot[11] == LONG_NAME => name.add(slot, (at, offset)),
                        _ => {
                            let long = core::mem::take(&mut name);
                            // The volume label and the entries of itself and
                            // of the parent are not for this module.
                            if slot[11] & 0x08 != 0 || slot[0] == b'.' {
                                continue;
                            }
                            entries.push(long.finish(slot, (at, offset)));
                            if entries.len() > ENTRIES_MAX {
                                return Err(Error::Damaged);
                            }
                        }
                    }
                }
            }
        }
        Ok(entries)
    }

    /// The entry of `name` in the directory at `cluster`; letters count in
    /// either case.
    pub async fn find(&self, cluster: u32, name: &str) -> Result<Entry, Error> {
        let entries = self.read_directory(cluster).await?;
        let mut found = entries.into_iter();
        found
            .find(|entry| entry.name.eq_ignore_ascii_case(name))
            .ok_or(Error::NotFound)
    }

    /// The entry at `path`, such as `synordel/boot.conf`.
    pub async fn lookup(&self, path: &str) -> Result<Entry, Error> {
        let (parents, name) = match path.rsplit_once('/') {
            Some((parents, name)) => (parents, name),
            None => ("", path),
        };
        let mut cluster = self.root;
        for part in parents.split('/').filter(|part| !part.is_empty()) {
            let entry = self.find(cluster, part).await?;
            if !entry.directory {
                return Err(Error::NotFound);
            }
            cluster = entry.cluster;
        }
        self.find(cluster, name).await
    }

    /// The content of a file of at most `limit` bytes.
    pub async fn read_file(&self, entry: &Entry, limit: usize) -> Result<Vec<u8>, Error> {
        let size = entry.size as usize;
        if entry.directory || size > limit {
            return Err(Error::Damaged);
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let chain = self.chain(entry.cluster)?;
        if chain.len() as u32 != self.clusters_for(size) {
            return Err(Error::Damaged);
        }
        let mut data = vec![0; chain.len() * self.cluster_bytes()];
        let mut done = 0;
        for (first, length) in runs(&chain, RUN / self.cluster_bytes()) {
            let bytes = length * self.cluster_bytes();
            let target = &mut data[done..done + bytes];
            self.disk.read(self.sector_of(first), target).await?;
            done += bytes;
        }
        data.truncate(size);
        Ok(data)
    }

    // ---- writing ------------------------------------------------------------

    /// Puts `data` into new clusters and returns the first one, 0 for nothing.
    /// `progress` receives the bytes of each step.
    pub async fn write_data(
        &mut self,
        data: &[u8],
        progress: &mut impl FnMut(usize),
    ) -> Result<u32, Error> {
        if data.is_empty() {
            return Ok(0);
        }
        let chain = self.allocate(self.clusters_for(data.len()))?;
        let mut done = 0;
        let mut piece = Vec::new();
        for (first, length) in runs(&chain, RUN / self.cluster_bytes()) {
            let bytes = length * self.cluster_bytes();
            let part = &data[done..data.len().min(done + bytes)];
            piece.clear();
            piece.extend_from_slice(part);
            piece.resize(bytes, 0);
            self.disk.write(self.sector_of(first), &piece).await?;
            done += part.len();
            progress(part.len());
        }
        Ok(chain[0])
    }

    async fn write_zeros(&self, cluster: u32) -> Result<(), Error> {
        let zeros = vec![0; self.cluster_bytes()];
        self.disk.write(self.sector_of(cluster), &zeros).await?;
        Ok(())
    }

    /// A new directory with `files` in it, not yet entered anywhere. The
    /// caller enters it into `parent` after [`Volume::sync`].
    pub async fn create_directory(
        &mut self,
        parent: u32,
        files: &[(&str, u32, u32)],
    ) -> Result<u32, Error> {
        let cluster = self.allocate(1)?[0];
        self.write_zeros(cluster).await?;
        let mut dots = [[b' '; ENTRY]; 2];
        let above = if parent == self.root { 0 } else { parent };
        for (slot, (name, target)) in dots
            .iter_mut()
            .zip([(&b"."[..], cluster), (&b".."[..], above)])
        {
            slot[11..].fill(0);
            slot[..name.len()].copy_from_slice(name);
            slot[11] = DIRECTORY;
            set_cluster(slot, target);
        }
        let mut sector = [0; SECTOR];
        sector[..ENTRY].copy_from_slice(&dots[0]);
        sector[ENTRY..2 * ENTRY].copy_from_slice(&dots[1]);
        self.disk.write(self.sector_of(cluster), &sector).await?;
        for &(name, first, size) in files {
            self.add_entry(cluster, name, false, first, size).await?;
        }
        Ok(cluster)
    }

    /// Enters a file or directory, which must not be there yet. A directory
    /// that has to grow is synced before the entry is written.
    pub async fn add_entry(
        &mut self,
        directory: u32,
        name: &str,
        is_directory: bool,
        cluster: u32,
        size: u32,
    ) -> Result<(), Error> {
        let taken: BTreeSet<[u8; 11]> = self.short_names(directory).await?;
        let short = short_name(name, &taken).ok_or(Error::Full)?;
        let slots = entry_slots(name, short, is_directory, cluster, size);
        let places = self.free_slots(directory, slots.len()).await?;

        let mut changed: BTreeMap<u64, [u8; SECTOR]> = BTreeMap::new();
        for (slot, &(at, offset)) in slots.iter().zip(&places) {
            if let alloc::collections::btree_map::Entry::Vacant(vacant) = changed.entry(at) {
                let mut sector = [0; SECTOR];
                self.disk.read(at, &mut sector).await?;
                vacant.insert(sector);
            }
            if let Some(sector) = changed.get_mut(&at) {
                sector[offset..offset + ENTRY].copy_from_slice(slot);
            }
        }
        // In the order of the slots: the long name before what it names.
        let mut written = BTreeSet::new();
        for &(at, _) in &places {
            if written.insert(at)
                && let Some(sector) = changed.get(&at)
            {
                self.disk.write(at, sector).await?;
            }
        }
        Ok(())
    }

    async fn short_names(&self, directory: u32) -> Result<BTreeSet<[u8; 11]>, Error> {
        let mut taken = BTreeSet::new();
        let mut sector = [0; SECTOR];
        for entry in self.read_directory(directory).await? {
            if let Some(&(at, offset)) = entry.slots.last() {
                self.disk.read(at, &mut sector).await?;
                let mut name = [0; 11];
                name.copy_from_slice(&sector[offset..offset + 11]);
                taken.insert(name);
            }
        }
        Ok(taken)
    }

    /// `count` free slots in a row, growing the directory if there are none.
    async fn free_slots(
        &mut self,
        directory: u32,
        count: usize,
    ) -> Result<Vec<(u64, usize)>, Error> {
        let mut free: Vec<(u64, usize)> = Vec::new();
        let mut sector = [0; SECTOR];
        let chain = self.chain(directory)?;
        for &cluster in &chain {
            for index in 0..u64::from(self.per_cluster) {
                let at = self.sector_of(cluster) + index;
                self.disk.read(at, &mut sector).await?;
                for offset in (0..SECTOR).step_by(ENTRY) {
                    if matches!(sector[offset], 0 | DELETED) {
                        free.push((at, offset));
                        if free.len() == count {
                            return Ok(free);
                        }
                    } else {
                        free.clear();
                    }
                }
            }
        }
        // The rest goes into a new cluster.
        let new = self.allocate(1)?[0];
        self.write_zeros(new).await?;
        self.sync().await?;
        if let Some(&last) = chain.last() {
            self.set(last, new);
        }
        self.sync().await?;
        let at = self.sector_of(new);
        let needed = (0..SECTOR)
            .step_by(ENTRY)
            .take(count - free.len())
            .map(|offset| (at, offset));
        free.extend(needed);
        match free.len() == count {
            true => Ok(free),
            false => Err(Error::Full),
        }
    }

    /// Takes an entry away. What it referred to stays allocated until
    /// [`Volume::collect_garbage`].
    pub async fn remove_entry(&mut self, entry: &Entry) -> Result<(), Error> {
        let mut sector = [0; SECTOR];
        // The entry itself first: a long name without one is ignored.
        for &(at, offset) in entry.slots.iter().rev() {
            self.disk.read(at, &mut sector).await?;
            sector[offset] = DELETED;
            self.disk.write(at, &sector).await?;
        }
        Ok(())
    }

    /// Overwrites a file with as many bytes as it has; one sector is one
    /// atomic write.
    pub async fn rewrite_sector(
        &mut self,
        entry: &Entry,
        data: &[u8; SECTOR],
    ) -> Result<(), Error> {
        if entry.directory || entry.size as usize != SECTOR || !self.valid(entry.cluster) {
            return Err(Error::Damaged);
        }
        self.disk.write(self.sector_of(entry.cluster), data).await?;
        Ok(())
    }

    /// Frees every cluster that no directory refers to: what an interrupted
    /// update or removal leaves behind. Fails without a change if any part of
    /// the tree cannot be read.
    pub async fn collect_garbage(&mut self) -> Result<(), Error> {
        let mut used = BTreeSet::new();
        used.extend(self.chain(self.root)?);
        let mut pending = vec![(self.root, 0)];
        while let Some((directory, depth)) = pending.pop() {
            for entry in self.read_directory(directory).await? {
                if entry.cluster == 0 && !entry.directory {
                    continue;
                }
                let chain = self.chain(entry.cluster)?;
                // Two chains that share a cluster: better keep our hands off.
                let new = chain.iter().all(|&cluster| used.insert(cluster));
                if !new {
                    return Err(Error::Damaged);
                }
                if entry.directory {
                    if depth >= DEPTH_MAX {
                        return Err(Error::Damaged);
                    }
                    pending.push((entry.cluster, depth + 1));
                }
            }
        }
        for cluster in 2..self.count + 2 {
            let value = self.fat[cluster as usize] & MASK;
            // Bad clusters stay marked.
            if value != 0 && value != 0x0fff_fff7 && !used.contains(&cluster) {
                self.set(cluster, 0);
            }
        }
        self.sync().await
    }
}

/// Neighbouring clusters of a chain, at most `limit` at once: (first, length).
fn runs(chain: &[u32], limit: usize) -> impl Iterator<Item = (u32, usize)> {
    let mut rest = chain;
    core::iter::from_fn(move || {
        let &first = rest.first()?;
        let length = rest
            .iter()
            .enumerate()
            .take(limit.max(1))
            .take_while(|&(index, &cluster)| cluster == first + index as u32)
            .count();
        rest = &rest[length..];
        Some((first, length))
    })
}

fn set_cluster(slot: &mut [u8; ENTRY], cluster: u32) {
    slot[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    slot[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
}

fn checksum(short: &[u8]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte))
}

/// Characters of a slot of a long name.
const AT: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

#[derive(Default)]
struct LongName {
    units: Vec<u16>,
    /// Number of the piece that comes next, counting down to 0.
    next: u8,
    checksum: u8,
    slots: Vec<(u64, usize)>,
}

impl LongName {
    fn add(&mut self, slot: &[u8], place: (u64, usize)) {
        let order = slot[0] & 0x3f;
        if slot[0] & 0x40 != 0 && (1..=20).contains(&order) {
            *self = LongName {
                units: vec![0; usize::from(order) * AT.len()],
                next: order,
                checksum: slot[13],
                slots: Vec::new(),
            };
        }
        if order == 0 || order != self.next || slot[13] != self.checksum {
            *self = LongName::default();
            return;
        }
        let from = usize::from(order - 1) * AT.len();
        for (unit, &at) in self.units[from..].iter_mut().zip(&AT) {
            *unit = u16::from_le_bytes([slot[at], slot[at + 1]]);
        }
        self.next -= 1;
        self.slots.push(place);
    }

    fn finish(mut self, slot: &[u8], place: (u64, usize)) -> Entry {
        let complete = self.next == 0 && !self.units.is_empty();
        let name = if complete && self.checksum == checksum(&slot[..11]) {
            let end = self.units.iter().position(|&unit| unit == 0);
            String::from_utf16_lossy(&self.units[..end.unwrap_or(self.units.len())])
        } else {
            self.slots.clear();
            let part = |range: core::ops::Range<usize>| {
                let text: String = slot[range].iter().map(|&byte| char::from(byte)).collect();
                String::from(text.trim_end())
            };
            let (base, extension) = (part(0..8), part(8..11));
            match extension.is_empty() {
                true => base,
                false => alloc::format!("{base}.{extension}"),
            }
        };
        self.slots.push(place);
        Entry {
            name,
            directory: slot[11] & DIRECTORY != 0,
            cluster: u16_at(slot, 20) << 16 | u16_at(slot, 26),
            size: u32_at(slot, 28),
            slots: self.slots,
        }
    }
}

/// An 8.3 name for `name` that is not taken.
fn short_name(name: &str, taken: &BTreeSet<[u8; 11]>) -> Option<[u8; 11]> {
    let (base, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let clean = |text: &str| -> Vec<u8> {
        text.bytes()
            .filter(|byte| byte.is_ascii_alphanumeric() || *byte == b'-' || *byte == b'_')
            .map(|byte| byte.to_ascii_uppercase())
            .collect()
    };
    let (base, extension) = (clean(base), clean(extension));
    (1..100u32).find_map(|number| {
        let tail = alloc::format!("~{number}");
        let mut short = [b' '; 11];
        let keep = base.len().min(8 - tail.len());
        short[..keep].copy_from_slice(&base[..keep]);
        short[keep..keep + tail.len()].copy_from_slice(tail.as_bytes());
        let length = extension.len().min(3);
        short[8..8 + length].copy_from_slice(&extension[..length]);
        (!taken.contains(&short)).then_some(short)
    })
}

/// The slots of an entry: the long name from its end, then the short entry.
fn entry_slots(
    name: &str,
    short: [u8; 11],
    directory: bool,
    cluster: u32,
    size: u32,
) -> Vec<[u8; ENTRY]> {
    let mut units: Vec<u16> = name.encode_utf16().collect();
    let pieces = units.len().div_ceil(AT.len()).max(1);
    if units.len() < pieces * AT.len() {
        units.push(0);
    }
    units.resize(pieces * AT.len(), 0xffff);
    let mut slots = Vec::with_capacity(pieces + 1);
    for (index, piece) in units.chunks(AT.len()).enumerate().rev() {
        let mut slot = [0; ENTRY];
        slot[0] = index as u8 + 1;
        if index + 1 == pieces {
            slot[0] |= 0x40;
        }
        slot[11] = LONG_NAME;
        slot[13] = checksum(&short);
        for (&unit, &at) in piece.iter().zip(&AT) {
            slot[at..at + 2].copy_from_slice(&unit.to_le_bytes());
        }
        slots.push(slot);
    }
    let mut entry = [0; ENTRY];
    entry[..11].copy_from_slice(&short);
    entry[11] = if directory { DIRECTORY } else { 0x20 };
    // 2026-01-01, the date of every file of an image.
    let date: u16 = (46 << 9) | (1 << 5) | 1;
    for at in [16, 18, 24] {
        entry[at..at + 2].copy_from_slice(&date.to_le_bytes());
    }
    set_cluster(&mut entry, cluster);
    entry[28..32].copy_from_slice(&size.to_le_bytes());
    slots.push(entry);
    slots
}
