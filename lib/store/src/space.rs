//! Free space.
//!
//! One bit per block, in groups of 32768 blocks (128 MiB). Every map page has
//! two fixed places on the device; a commit writes the changed pages to the
//! place that is not in use and the parent entry says which one counts. The
//! top level lives in the superblock, so changing the map never needs space
//! and a crash always finds the map of the last generation.
//!
//! The persistent map only changes at a commit. What is reserved for data
//! that is not committed yet, or freed but still visible to a reader, is kept
//! in memory (`busy`) and vanishes with a crash, as it should.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::inner::Inner;
use crate::io::{BLOCK_SIZE, BlockIo};
use crate::page::{Sum, checksum};

/// Blocks in one bitmap page.
pub(crate) const GROUP: u64 = (BLOCK_SIZE * 8) as u64;
const FANOUT: u64 = (BLOCK_SIZE / Entry::SIZE) as u64;
pub(crate) const TOP_ENTRIES: usize = 128;
/// Superblocks and room for future fixed structures.
const RESERVED: u64 = 32;
/// Smallest store: 1 MiB.
pub(crate) const MIN_BLOCKS: u64 = 256;
/// Clean map pages kept in memory.
const CACHED_MAP_PAGES: usize = 256;

pub(crate) type Block = Box<[u8; BLOCK_SIZE]>;

/// A run of blocks. Never crosses a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Extent {
    pub start: u64,
    pub blocks: u32,
}

impl Extent {
    pub fn end(&self) -> u64 {
        self.start + u64::from(self.blocks)
    }
}

/// Where a map page is and what is free below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    sum: Sum,
    pub free: u32,
    /// Place 0 or 1; `UNWRITTEN` = still in the state after formatting,
    /// which is computed instead of stored.
    side: u8,
}

const UNWRITTEN: u8 = 2;

impl Entry {
    pub const SIZE: usize = 24;

    pub fn write(&self, out: &mut [u8]) {
        out[..16].copy_from_slice(&self.sum);
        out[16..20].copy_from_slice(&self.free.to_le_bytes());
        out[20] = self.side;
        out[21..24].fill(0);
    }

    pub fn read(raw: &[u8]) -> Result<Self> {
        let mut sum = [0; 16];
        sum.copy_from_slice(&raw[..16]);
        if raw[20] > UNWRITTEN {
            return Err(Error::Corrupt);
        }
        Ok(Entry {
            sum,
            free: u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]),
            side: raw[20],
        })
    }
}

fn entry_at(page: &[u8; BLOCK_SIZE], i: u64) -> Result<Entry> {
    Entry::read(&page[i as usize * Entry::SIZE..][..Entry::SIZE])
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Level {
    start: u64,
    pub count: u64,
}

/// Fixed places of all map pages, computed from the capacity.
#[derive(Clone, Debug)]
pub(crate) struct Geometry {
    pub capacity: u64,
    levels: Vec<Level>,
    pub first_data: u64,
}

impl Geometry {
    pub fn new(capacity: u64) -> Result<Self> {
        if !(MIN_BLOCKS..1 << 48).contains(&capacity) {
            return Err(Error::Invalid);
        }
        let mut levels = Vec::new();
        let mut start = RESERVED;
        let mut count = capacity.div_ceil(GROUP);
        loop {
            levels.push(Level { start, count });
            start += 2 * count;
            if count <= TOP_ENTRIES as u64 {
                break;
            }
            count = count.div_ceil(FANOUT);
        }
        Ok(Geometry {
            capacity,
            levels,
            first_data: start,
        })
    }

    pub fn groups(&self) -> u64 {
        self.levels[0].count
    }

    pub fn top(&self) -> Level {
        self.levels[self.levels.len() - 1]
    }

    /// Free blocks below page `index` of `level` right after formatting.
    fn initial_free(&self, level: usize, index: u64) -> u32 {
        let span = GROUP * FANOUT.pow(level as u32);
        let from = (index * span).max(self.first_data);
        let to = ((index + 1) * span).min(self.capacity);
        to.saturating_sub(from) as u32
    }

    fn initial_entry(&self, level: usize, index: u64) -> Entry {
        Entry {
            sum: [0; 16],
            free: self.initial_free(level, index),
            side: UNWRITTEN,
        }
    }

    pub fn initial_map(&self) -> Vec<Entry> {
        let top = self.levels.len() - 1;
        (0..self.top().count)
            .map(|i| self.initial_entry(top, i))
            .collect()
    }

    fn initial_page(&self, level: usize, index: u64) -> Block {
        let mut page = Box::new([0u8; BLOCK_SIZE]);
        if level == 0 {
            let base = index * GROUP;
            for bit in 0..GROUP {
                let block = base + bit;
                if block < self.first_data || block >= self.capacity {
                    page[(bit / 8) as usize] |= 1 << (bit % 8);
                }
            }
        } else {
            let children = self.levels[level - 1].count;
            for i in 0..FANOUT {
                let child = index * FANOUT + i;
                if child < children {
                    self.initial_entry(level - 1, child)
                        .write(&mut page[i as usize * Entry::SIZE..][..Entry::SIZE]);
                }
            }
        }
        page
    }

    fn place(&self, level: usize, index: u64, side: u8) -> u64 {
        self.levels[level].start + 2 * index + u64::from(side)
    }

    /// Whether a data extent read from the device lies in the data area.
    pub fn holds(&self, e: Extent) -> bool {
        e.blocks > 0
            && e.start >= self.first_data
            && e.start < self.capacity
            && e.end() <= self.capacity
            && e.start / GROUP == (e.end() - 1) / GROUP
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Tree pages: taken from the upper end of a group.
    Meta,
    /// Chunks: taken from the lower end, so both stay contiguous.
    Data,
}

pub(crate) struct Space {
    pub geometry: Geometry,
    /// Current top level, as in the superblock.
    pub top: Vec<Entry>,
    /// Changes with every commit; map pages read before may be outdated.
    epoch: u64,
    cache: BTreeMap<(usize, u64), (Entry, Rc<Block>)>,
    /// Free in the map but not available: start → blocks.
    busy: BTreeMap<u64, u32>,
    busy_blocks: u64,
    /// Freed in a generation that readers of older ones may still see.
    held: Vec<(u64, Vec<Extent>)>,
    /// Longest free run a search has left in a group.
    longest: BTreeMap<u64, u32>,
    cursor: [u64; 2],
}

/// Map changes of one commit, written but not in effect yet.
pub(crate) struct MapUpdate {
    pages: Vec<((usize, u64), Entry, Rc<Block>)>,
    pub top: Vec<Entry>,
}

impl MapUpdate {
    /// Pages with the place they have to be written to.
    pub fn writes(&self, geometry: &Geometry) -> Vec<(u64, Rc<Block>)> {
        self.pages
            .iter()
            .map(|((level, index), entry, page)| {
                (geometry.place(*level, *index, entry.side), page.clone())
            })
            .collect()
    }
}

impl Space {
    pub fn new(geometry: Geometry, top: Vec<Entry>) -> Self {
        Space {
            geometry,
            top,
            epoch: 0,
            cache: BTreeMap::new(),
            busy: BTreeMap::new(),
            busy_blocks: 0,
            held: Vec::new(),
            longest: BTreeMap::new(),
            cursor: [0; 2],
        }
    }

    /// Free blocks in the map.
    pub fn free(&self) -> u64 {
        self.top.iter().map(|e| u64::from(e.free)).sum()
    }

    pub fn available(&self) -> u64 {
        self.free().saturating_sub(self.busy_blocks)
    }

    /// Kept back from ordinary changes, so that deleting always works.
    pub fn reserve(&self) -> u64 {
        (self.geometry.capacity / 32).clamp(48, 16384)
    }

    fn take(&mut self, e: Extent) {
        self.busy.insert(e.start, e.blocks);
        self.busy_blocks += u64::from(e.blocks);
    }

    /// Makes a reserved or held extent available again.
    pub fn release(&mut self, e: Extent) {
        if self.busy.remove(&e.start).is_some() {
            self.busy_blocks -= u64::from(e.blocks);
            self.longest.remove(&(e.start / GROUP));
        }
    }

    /// Releases what no reader of generation `oldest` or later can see.
    pub fn release_held(&mut self, oldest: u64) {
        let (free, keep) = core::mem::take(&mut self.held)
            .into_iter()
            .partition(|(generation, _)| *generation <= oldest);
        self.held = keep;
        let free: Vec<(u64, Vec<Extent>)> = free;
        for e in free.into_iter().flat_map(|(_, list)| list) {
            self.release(e);
        }
    }

    /// The commit is durable: the new map counts. `taken` was reserved and is
    /// now in the map; `freed` waits until readers before `generation` are gone.
    pub fn install(
        &mut self,
        update: MapUpdate,
        taken: &[Extent],
        freed: Vec<Extent>,
        generation: u64,
    ) {
        self.epoch += 1;
        self.top = update.top;
        for (place, entry, page) in update.pages {
            self.cache.insert(place, (entry, page));
        }
        self.trim();
        for e in taken {
            self.release(*e);
        }
        for e in &freed {
            self.take(*e);
        }
        self.held.push((generation, freed));
    }

    fn trim(&mut self) {
        while self.cache.len() > CACHED_MAP_PAGES {
            self.cache.pop_first();
        }
    }

    /// Best free run of at least `want` blocks in a group, or the longest one
    /// there is as error. `each` sees every run.
    fn search(&self, page: &[u8; BLOCK_SIZE], group: u64, mut each: impl FnMut(Extent) -> bool) {
        let base = group * GROUP;
        let word = |i: usize| {
            let mut raw = [0; 8];
            raw.copy_from_slice(&page[i * 8..i * 8 + 8]);
            u64::from_le_bytes(raw)
        };
        // Next position >= `from` whose bit is `set`.
        let next = |from: u64, set: bool| {
            let mut at = from;
            while at < GROUP {
                let w = word((at / 64) as usize);
                let w = (if set { w } else { !w }) >> (at % 64);
                if w != 0 {
                    return at + u64::from(w.trailing_zeros());
                }
                at = (at / 64 + 1) * 64;
            }
            GROUP
        };
        let mut at = next(0, false);
        while at < GROUP {
            let end = next(at, true);
            // Cut the busy parts out of the free run.
            let (mut from, to) = (base + at, base + end);
            let before = self.busy.range(..from).next_back();
            if let Some((start, blocks)) = before {
                from = from.max(start + u64::from(*blocks)).min(to);
            }
            for (start, blocks) in self.busy.range(from..to) {
                if *start > from && !each(run(from, *start)) {
                    return;
                }
                from = start + u64::from(*blocks);
            }
            if from < to && !each(run(from, to)) {
                return;
            }
            at = next(end, false);
        }
    }

    fn find(
        &self,
        page: &[u8; BLOCK_SIZE],
        group: u64,
        want: u32,
        class: Class,
    ) -> core::result::Result<Extent, u32> {
        let mut longest = 0;
        let mut best = None;
        self.search(page, group, |free| {
            longest = longest.max(free.blocks);
            if free.blocks >= want {
                best = Some(free);
            }
            best.is_none() || class == Class::Meta
        });
        let best = best.ok_or(longest)?;
        Ok(Extent {
            start: match class {
                Class::Data => best.start,
                Class::Meta => best.end() - u64::from(want),
            },
            blocks: want,
        })
    }
}

fn run(from: u64, to: u64) -> Extent {
    Extent {
        start: from,
        blocks: (to - from) as u32,
    }
}

fn mark(page: &mut Block, e: Extent, used: bool) -> Result<()> {
    for block in e.start..e.end() {
        let bit = block % GROUP;
        let (byte, mask) = (&mut page[(bit / 8) as usize], 1u8 << (bit % 8));
        if (*byte & mask != 0) == used {
            // Double allocation or double free: the map or the tree is wrong.
            return Err(Error::Corrupt);
        }
        *byte ^= mask;
    }
    Ok(())
}

/// Extents reserved in memory; released when dropped without a commit.
pub(crate) struct Reservation<B: BlockIo> {
    inner: Rc<Inner<B>>,
    pub runs: Vec<Extent>,
}

impl<B: BlockIo> Reservation<B> {
    /// Lets go of the runs that belong to a committed generation now.
    pub fn consume(&mut self, taken: &BTreeSet<Extent>) {
        self.runs.retain(|e| !taken.contains(e));
    }
}

impl<B: BlockIo> Drop for Reservation<B> {
    fn drop(&mut self) {
        let mut space = self.inner.space.borrow_mut();
        for e in &self.runs {
            space.release(*e);
        }
    }
}

impl<B: BlockIo> Inner<B> {
    /// Reads a page of the space map as of now.
    async fn map_page(&self, level: usize, index: u64) -> Result<Rc<Block>> {
        'again: loop {
            let (epoch, top) = {
                let space = self.space.borrow();
                (space.epoch, space.geometry.levels.len() - 1)
            };
            let mut at = top;
            let mut i = index / FANOUT.pow((top - level) as u32);
            let mut entry = *self
                .space
                .borrow()
                .top
                .get(i as usize)
                .ok_or(Error::Corrupt)?;
            loop {
                let page = match self.load_map_page(at, i, entry).await {
                    Ok(page) => page,
                    // Commits since then may have reused the place.
                    Err(_) if self.space.borrow().epoch != epoch => continue 'again,
                    Err(e) => return Err(e),
                };
                if at == level {
                    return Ok(page);
                }
                at -= 1;
                i = index / FANOUT.pow((at - level) as u32);
                entry = entry_at(&page, i % FANOUT)?;
            }
        }
    }

    async fn load_map_page(&self, level: usize, index: u64, entry: Entry) -> Result<Rc<Block>> {
        let place = {
            let space = self.space.borrow();
            if let Some((known, page)) = space.cache.get(&(level, index))
                && *known == entry
            {
                return Ok(page.clone());
            }
            (entry.side != UNWRITTEN).then(|| space.geometry.place(level, index, entry.side))
        };
        let page = match place {
            Some(place) => {
                let mut page = Box::new([0; BLOCK_SIZE]);
                self.io.read(place, &mut page[..]).await?;
                if checksum(&page[..]) != entry.sum {
                    return Err(Error::Corrupt);
                }
                page
            }
            None => self.space.borrow().geometry.initial_page(level, index),
        };
        let page = Rc::new(page);
        let mut space = self.space.borrow_mut();
        space.cache.insert((level, index), (entry, page.clone()));
        space.trim();
        Ok(page)
    }

    async fn group_free(&self, group: u64) -> Result<u32> {
        let single = {
            let space = self.space.borrow();
            (space.geometry.levels.len() == 1).then(|| space.top[group as usize].free)
        };
        match single {
            Some(free) => Ok(free),
            None => {
                let page = self.map_page(1, group / FANOUT).await?;
                Ok(entry_at(&page, group % FANOUT)?.free)
            }
        }
    }

    /// Reserves `want` blocks (at most a group): one run if possible, else
    /// pieces unless `contiguous`. Without `privileged` the emergency reserve
    /// stays untouched.
    pub(crate) async fn reserve(
        self: &Rc<Self>,
        want: u32,
        class: Class,
        privileged: bool,
        contiguous: bool,
    ) -> Result<Reservation<B>> {
        let mut reservation = Reservation {
            inner: self.clone(),
            runs: Vec::new(),
        };
        let (groups, start) = {
            let space = self.space.borrow();
            let keep = if privileged { 0 } else { space.reserve() };
            if space.available() < u64::from(want) + keep {
                return Err(Error::NoSpace);
            }
            (space.geometry.groups(), space.cursor[class as usize])
        };
        let order = move || (0..groups).map(move |i| (start + i) % groups);
        for group in order() {
            if self
                .space
                .borrow()
                .longest
                .get(&group)
                .is_some_and(|l| *l < want)
                || self.group_free(group).await? < want
            {
                continue;
            }
            if self
                .take_from(group, want, class, &mut reservation.runs, false)
                .await?
            {
                return Ok(reservation);
            }
        }
        if contiguous {
            return Err(Error::NoSpace);
        }
        for group in order() {
            if self.group_free(group).await? > 0
                && self
                    .take_from(group, want, class, &mut reservation.runs, true)
                    .await?
            {
                return Ok(reservation);
            }
        }
        Err(Error::NoSpace)
    }

    /// Takes one run, or with `pieces` whatever is there. True when complete.
    async fn take_from(
        &self,
        group: u64,
        want: u32,
        class: Class,
        runs: &mut Vec<Extent>,
        pieces: bool,
    ) -> Result<bool> {
        loop {
            let epoch = self.space.borrow().epoch;
            let page = self.map_page(0, group).await?;
            let mut space = self.space.borrow_mut();
            if space.epoch != epoch {
                continue;
            }
            // No await from here on: finding and reserving is one step.
            if !pieces {
                return Ok(match space.find(&page, group, want, class) {
                    Ok(e) => {
                        space.take(e);
                        space.cursor[class as usize] = group;
                        runs.push(e);
                        true
                    }
                    Err(longest) => {
                        space.longest.insert(group, longest);
                        false
                    }
                });
            }
            let mut missing = want - runs.iter().map(|e| e.blocks).sum::<u32>();
            let mut found = Vec::new();
            space.search(&page, group, |free| {
                let blocks = free.blocks.min(missing);
                found.push(Extent {
                    start: free.start,
                    blocks,
                });
                missing -= blocks;
                missing > 0
            });
            for e in found {
                space.take(e);
                runs.push(e);
            }
            return Ok(missing == 0);
        }
    }

    /// Computes the map after a commit. Only the committing task calls it, so
    /// the current map cannot change meanwhile.
    pub(crate) async fn update_map(&self, taken: &[Extent], freed: &[Extent]) -> Result<MapUpdate> {
        let geometry = self.space.borrow().geometry.clone();
        let mut changes: BTreeMap<u64, Vec<(Extent, bool)>> = BTreeMap::new();
        for (list, used) in [(taken, true), (freed, false)] {
            for e in list {
                if !geometry.holds(*e) {
                    return Err(Error::Corrupt);
                }
                changes.entry(e.start / GROUP).or_default().push((*e, used));
            }
        }
        let mut top = self.space.borrow().top.clone();
        let mut pages = Vec::new();
        // Entries that changed on the level below: index → entry.
        let mut changed: BTreeMap<u64, Entry> = BTreeMap::new();
        for level in 0..geometry.levels.len() {
            let indices: Vec<u64> = match level {
                0 => changes.keys().copied().collect(),
                _ => {
                    let mut parents: Vec<u64> = changed.keys().map(|i| i / FANOUT).collect();
                    parents.dedup();
                    parents
                }
            };
            let mut next = BTreeMap::new();
            for index in indices {
                let old = self.entry(level, index).await?;
                let mut page = Box::new(**self.load_map_page(level, index, old).await?);
                let mut free = i64::from(old.free);
                if level == 0 {
                    for (e, used) in changes.get(&index).into_iter().flatten() {
                        mark(&mut page, *e, *used)?;
                        free += i64::from(e.blocks) * if *used { -1 } else { 1 };
                    }
                } else {
                    for (child, entry) in changed.range(index * FANOUT..(index + 1) * FANOUT) {
                        let i = child % FANOUT;
                        free += i64::from(entry.free) - i64::from(entry_at(&page, i)?.free);
                        entry.write(&mut page[i as usize * Entry::SIZE..][..Entry::SIZE]);
                    }
                }
                let entry = Entry {
                    sum: checksum(&page[..]),
                    free: u32::try_from(free).map_err(|_| Error::Corrupt)?,
                    side: if old.side == 0 { 1 } else { 0 },
                };
                next.insert(index, entry);
                pages.push(((level, index), entry, Rc::new(page)));
            }
            changed = next;
        }
        for (index, entry) in changed {
            *top.get_mut(index as usize).ok_or(Error::Corrupt)? = entry;
        }
        Ok(MapUpdate { pages, top })
    }

    async fn entry(&self, level: usize, index: u64) -> Result<Entry> {
        let top = self.space.borrow().geometry.levels.len() - 1;
        if level == top {
            let entry = self.space.borrow().top.get(index as usize).copied();
            return entry.ok_or(Error::Corrupt);
        }
        let page = self.map_page(level + 1, index / FANOUT).await?;
        entry_at(&page, index % FANOUT)
    }

    /// Bitmap of one group, for checks.
    pub(crate) async fn group_bitmap(&self, group: u64) -> Result<Rc<Block>> {
        self.map_page(0, group).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_covers_small_and_huge_devices() {
        let small = Geometry::new(MIN_BLOCKS).unwrap();
        assert_eq!((small.levels.len(), small.first_data), (1, 34));
        // 64 TiB: two levels below the superblock.
        let huge = Geometry::new(1 << 34).unwrap();
        assert!(huge.levels.len() >= 2 && huge.top().count <= TOP_ENTRIES as u64);
        for g in [&small, &huge] {
            let free: u64 = g.initial_map().iter().map(|e| u64::from(e.free)).sum();
            assert_eq!(free, g.capacity - g.first_data);
        }
        assert!(Geometry::new(10).is_err() && Geometry::new(u64::MAX).is_err());
    }

    #[test]
    fn search_skips_used_and_busy_blocks() {
        let geometry = Geometry::new(4096).unwrap();
        let first = geometry.first_data;
        let page = geometry.initial_page(0, 0);
        let mut space = Space::new(geometry.clone(), geometry.initial_map());
        let find = |s: &Space, want, class| s.find(&page, 0, want, class);
        let e = find(&space, 10, Class::Data).unwrap();
        assert_eq!(e.start, first);
        space.take(e);
        assert_eq!(find(&space, 1, Class::Data).unwrap().start, first + 10);
        assert_eq!(find(&space, 6, Class::Meta).unwrap().end(), 4096);
        space.take(run(first + 12, 4096));
        assert_eq!(find(&space, 3, Class::Data), Err(2));
        space.release(e);
        assert_eq!(find(&space, 12, Class::Data).unwrap().start, first);
    }
}
