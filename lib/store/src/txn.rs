//! Write transactions on the tree.
//!
//! A transaction copies every page it changes into memory. Commit order:
//! new pages and the changed space map go to unused blocks, then a flush,
//! then the superblock, then a flush. Until the last step a crash finds the
//! previous generation untouched, because no block it refers to is reused.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::codec::{Dec, Enc};
use crate::error::{Error, Result};
use crate::inner::{Inner, State};
use crate::io::{BLOCK_SIZE, BlockIo};
use crate::keys::{self, Key};
use crate::lock::Permit;
use crate::page::{Cell, MAX_KEY, MAX_VALUE, MERGED, Page, Ptr, UNDERFULL, checksum};
use crate::space::{Class, Extent, Reservation};
use crate::superblock::{COPIES, Counters, SLOTS, Superblock};
use crate::tree::{Dirty, SEGMENT, Tree};
use crate::types::ObjectId;
use crate::undo::UndoEntry;

/// Extents per record in the list of blocks only snapshots need.
const DEAD_PER_RECORD: usize = 48;
/// Position of an edit that removed entries: the page may be merged.
const SHRUNK: usize = usize::MAX;
/// Largest single write.
const MAX_TRANSFER: usize = 1 << 20;

pub(crate) struct Txn<B: BlockIo> {
    pub inner: Rc<Inner<B>>,
    _permit: Permit,
    /// Generation this transaction becomes.
    pub generation: u64,
    pub now: i64,
    pub root: Ptr,
    dirty: Dirty,
    next_temp: u64,
    /// Blocks no generation from this one on needs.
    freed: Vec<Extent>,
    /// Blocks a snapshot still needs, with their birth.
    dead: Vec<(Extent, u64)>,
    dead_records: u32,
    /// Reserved chunk extents that become part of this generation.
    pub taken: BTreeSet<Extent>,
    /// Reservations made by the transaction itself.
    pub own: Vec<Reservation<B>>,
    pub counters: Counters,
    /// May use the emergency reserve: only what frees space.
    pub privileged: bool,
    pub changed: BTreeSet<ObjectId>,
    pub created: BTreeSet<ObjectId>,
    pub undo: Vec<UndoEntry>,
}

/// New pages in place of the cells `lo..hi` of their parent.
struct Edit {
    lo: usize,
    hi: usize,
    with: Vec<(Vec<u8>, Ptr)>,
}

/// Marks the store as failed unless the commit gets to its end; also when
/// the future is dropped half way.
struct Outcome<'a>(&'a core::cell::Cell<bool>, bool);

impl Drop for Outcome<'_> {
    fn drop(&mut self) {
        if !self.1 {
            self.0.set(true);
        }
    }
}

impl<B: BlockIo> Inner<B> {
    /// Waits for the writer lock and starts on the newest generation.
    pub async fn write(self: &Rc<Self>, privileged: bool) -> Result<Txn<B>> {
        let permit = self.writer.acquire().await;
        if self.failed.get() {
            return Err(Error::Device);
        }
        let state = self.state.get();
        Ok(Txn {
            inner: self.clone(),
            _permit: permit,
            generation: state.generation + 1,
            now: self.env.now(),
            root: state.root,
            dirty: BTreeMap::new(),
            next_temp: 1,
            freed: Vec::new(),
            dead: Vec::new(),
            dead_records: 0,
            taken: BTreeSet::new(),
            own: Vec::new(),
            counters: state.counters,
            privileged,
            changed: BTreeSet::new(),
            created: BTreeSet::new(),
            undo: Vec::new(),
        })
    }
}

impl<B: BlockIo> Txn<B> {
    pub fn tree(&self) -> Tree<'_, B> {
        Tree {
            inner: &self.inner,
            root: self.root,
            dirty: Some(&self.dirty),
        }
    }

    fn add_page(&mut self, page: Page) -> Result<Ptr> {
        if self.dirty.len() >= self.inner.options.max_transaction_pages {
            return Err(Error::TooLarge);
        }
        let ptr = Ptr::temp(self.next_temp);
        self.next_temp += 1;
        self.dirty.insert(ptr.addr, Rc::new(page));
        Ok(ptr)
    }

    fn drop_page(&mut self, ptr: Ptr, page: &Page) {
        if ptr.is_temp() {
            self.dirty.remove(&ptr.addr);
        } else {
            let e = Extent {
                start: ptr.addr,
                blocks: 1,
            };
            self.free(e, page.birth());
        }
    }

    /// Gives up an extent of the committed state or of this transaction.
    pub fn free(&mut self, e: Extent, birth: u64) {
        if birth >= self.generation && self.taken.remove(&e) {
            // Never became visible; its reservation ends with the transaction.
            return;
        }
        if birth > self.counters.last_snapshot {
            self.freed.push(e);
        } else {
            self.dead.push((e, birth));
        }
    }

    /// Frees an extent taken from a deleted snapshot, whatever its birth.
    pub fn free_now(&mut self, e: Extent) {
        self.freed.push(e);
    }

    pub async fn put(&mut self, key: &[u8], value: &[u8]) -> Result<()> {
        if key.len() > MAX_KEY || value.len() > MAX_VALUE {
            return Err(Error::Invalid);
        }
        if self.root.is_null() {
            let page = Page::build(0, self.generation, &[Cell::new(key, value)]);
            self.root = self.add_page(page)?;
            return Ok(());
        }
        let (path, ptr, leaf) = self.descend(key).await?;
        let (at, replace) = match leaf.find(key) {
            Ok(i) if leaf.cell(i).value == value => return Ok(()),
            Ok(i) => (i, 1),
            Err(i) => (i, 0),
        };
        let mut cells: Vec<Cell> = Vec::with_capacity(leaf.len() + 1);
        cells.extend((0..at).map(|i| leaf.cell(i)));
        cells.push(Cell::new(key, value));
        cells.extend((at + replace..leaf.len()).map(|i| leaf.cell(i)));
        self.replace(path, ptr, &leaf, cells, at).await
    }

    /// Returns whether the key existed.
    pub async fn delete(&mut self, key: &[u8]) -> Result<bool> {
        if self.root.is_null() {
            return Ok(false);
        }
        let (path, ptr, leaf) = self.descend(key).await?;
        let Ok(at) = leaf.find(key) else {
            return Ok(false);
        };
        let cells = (0..leaf.len())
            .filter(|i| *i != at)
            .map(|i| leaf.cell(i))
            .collect();
        self.replace(path, ptr, &leaf, cells, SHRUNK).await?;
        Ok(true)
    }

    #[allow(clippy::type_complexity, reason = "one private use")]
    async fn descend(&self, key: &[u8]) -> Result<(Vec<(Rc<Page>, Ptr, usize)>, Ptr, Rc<Page>)> {
        let tree = self.tree();
        let mut path = Vec::new();
        let mut ptr = self.root;
        let mut page = tree.page(ptr).await?;
        while page.level() > 0 {
            let i = page.child_for(key);
            let next = page.child(i);
            let child = tree.child(&page, i).await?;
            path.push((page, ptr, i));
            (ptr, page) = (next, child);
        }
        Ok((path, ptr, page))
    }

    /// Replaces the content of `page` and carries the consequences up to the
    /// root: new addresses, splits, merges, empty pages.
    async fn replace(
        &mut self,
        mut path: Vec<(Rc<Page>, Ptr, usize)>,
        ptr: Ptr,
        page: &Rc<Page>,
        cells: Vec<Cell<'_>>,
        edited: usize,
    ) -> Result<()> {
        let parent = path.last().map(|(p, _, i)| (p.clone(), *i));
        let mut edit = self.settle(ptr, page, cells, edited, parent).await?;
        let mut level = page.level();
        while let Some((page, ptr, at)) = path.pop() {
            level = page.level();
            // Same child at the same temporary address: nothing to change.
            if let [(_, only)] = edit.with[..]
                && edit.hi - edit.lo == 1
                && page.child(at) == only
            {
                return Ok(());
            }
            let pointers: Vec<[u8; 24]> = edit.with.iter().map(|(_, p)| p.encode()).collect();
            let mut cells: Vec<Cell> = Vec::with_capacity(page.len() + pointers.len());
            cells.extend((0..edit.lo).map(|i| page.cell(i)));
            for (i, ((key, _), pointer)) in edit.with.iter().zip(&pointers).enumerate() {
                // The first one takes over the lower bound of the range.
                let bound = page.cell(edit.lo);
                cells.push(match i {
                    0 => Cell {
                        value: pointer,
                        ..bound
                    },
                    _ => Cell::new(key, pointer),
                });
            }
            cells.extend((edit.hi..page.len()).map(|i| page.cell(i)));
            let edited = edit.lo + edit.with.len().saturating_sub(1);
            let edited = if edit.with.len() < edit.hi - edit.lo {
                SHRUNK
            } else {
                edited
            };
            let parent = path.last().map(|(p, _, i)| (p.clone(), *i));
            edit = self.settle(ptr, &page, cells, edited, parent).await?;
        }
        // At the root: grow, shrink or become empty.
        self.root = match &edit.with[..] {
            [] => Ptr::NULL,
            [(_, only)] => *only,
            several => {
                let pointers: Vec<[u8; 24]> = several.iter().map(|(_, p)| p.encode()).collect();
                let cells: Vec<Cell> = several
                    .iter()
                    .zip(&pointers)
                    .map(|((key, _), p)| Cell::new(key, p))
                    .collect();
                let root = Page::build(level + 1, self.generation, &cells);
                self.add_page(root)?
            }
        };
        while !self.root.is_null() {
            let page = self.tree().page(self.root).await?;
            if page.level() == 0 || page.len() > 1 {
                break;
            }
            let child = page.child(0);
            self.drop_page(self.root, &page);
            self.root = child;
        }
        Ok(())
    }

    /// Writes `cells` as the new content of one page, merging it with a
    /// neighbour when little is left.
    async fn settle(
        &mut self,
        ptr: Ptr,
        page: &Rc<Page>,
        cells: Vec<Cell<'_>>,
        edited: usize,
        parent: Option<(Rc<Page>, usize)>,
    ) -> Result<Edit> {
        let level = page.level();
        let at = parent.as_ref().map_or(0, |(_, i)| *i);
        let mut edit = Edit {
            lo: at,
            hi: at + 1,
            with: Vec::new(),
        };
        if cells.is_empty() {
            self.drop_page(ptr, page);
            return Ok(edit);
        }
        if let Some((parent, _)) = &parent
            && edited == SHRUNK
            && parent.len() > 1
            && Page::size_of(level, &cells) < UNDERFULL
        {
            let (lo, other) = if at + 1 < parent.len() {
                (at, at + 1)
            } else {
                (at - 1, at - 1)
            };
            let neighbour = self.tree().child(parent, other).await?;
            // The first key of an inner page is only known to its parent.
            let bound = parent.cell(lo + 1);
            let mut merged: Vec<Cell> = Vec::with_capacity(cells.len() + neighbour.len());
            let (left, right): (Vec<Cell>, Vec<Cell>) = if other > at {
                (cells.clone(), neighbour.cells().collect())
            } else {
                (neighbour.cells().collect(), cells.clone())
            };
            merged.extend(left);
            for (i, cell) in right.into_iter().enumerate() {
                merged.push(if level > 0 && i == 0 {
                    Cell {
                        value: cell.value,
                        ..bound
                    }
                } else {
                    cell
                });
            }
            if Page::size_of(level, &merged) <= MERGED {
                let new = Page::build(level, self.generation, &merged);
                self.drop_page(ptr, page);
                self.drop_page(parent.child(other), &neighbour);
                edit.lo = lo;
                edit.hi = lo + 2;
                edit.with.push((Vec::new(), self.add_page(new)?));
                return Ok(edit);
            }
        }
        let mut pages = Vec::new();
        Page::build_all(level, self.generation, &cells, edited, &mut pages);
        for (i, (key, new)) in pages.into_iter().enumerate() {
            let target = if i == 0 && ptr.is_temp() {
                self.dirty.insert(ptr.addr, Rc::new(new));
                ptr
            } else {
                if i == 0 {
                    self.drop_page(ptr, page);
                }
                self.add_page(new)?
            };
            edit.with.push((key, target));
        }
        Ok(edit)
    }

    /// Stores a record of any length under `prefix`, replacing an older one.
    pub async fn put_long(&mut self, prefix: &[u8], record: &[u8]) -> Result<()> {
        let segments = record.len() / SEGMENT + 1;
        if segments > usize::from(u16::MAX) {
            return Err(Error::Invalid);
        }
        let mut key = prefix.to_vec();
        for n in 0..segments {
            key.truncate(prefix.len());
            key.extend_from_slice(&(n as u16).to_be_bytes());
            let end = record.len().min((n + 1) * SEGMENT);
            self.put(&key, &record[n * SEGMENT..end]).await?;
        }
        self.delete_segments(prefix, segments).await
    }

    pub async fn delete_long(&mut self, prefix: &[u8]) -> Result<()> {
        self.delete_segments(prefix, 0).await
    }

    async fn delete_segments(&mut self, prefix: &[u8], from: usize) -> Result<()> {
        let mut key = prefix.to_vec();
        for n in from..=usize::from(u16::MAX) {
            key.truncate(prefix.len());
            key.extend_from_slice(&(n as u16).to_be_bytes());
            if !self.delete(&key).await? {
                break;
            }
        }
        Ok(())
    }

    /// Moves dead extents into the tree. Writing the records makes further
    /// pages dead, but each page only once, so this ends.
    async fn store_dead(&mut self) -> Result<()> {
        while !self.dead.is_empty() {
            let snapshot = self.counters.last_snapshot;
            let mut dead = core::mem::take(&mut self.dead);
            // A snapshot deleted in this transaction may have been the reason.
            dead.retain(|(e, birth)| {
                let needed = *birth <= snapshot;
                if !needed {
                    self.freed.push(*e);
                }
                needed
            });
            self.put_dead(snapshot, &dead).await?;
        }
        Ok(())
    }

    pub async fn put_dead(&mut self, snapshot: u64, dead: &[(Extent, u64)]) -> Result<()> {
        for part in dead.chunks(DEAD_PER_RECORD) {
            let mut record = Enc::default();
            for (e, birth) in part {
                record.uint(e.start).uint(u64::from(e.blocks)).uint(*birth);
            }
            let key = Key::new(keys::DEAD)
                .u64(snapshot)
                .u64(self.generation)
                .u32(self.dead_records);
            self.dead_records += 1;
            self.put(&key.done(), &record.0).await?;
        }
        Ok(())
    }

    /// Makes the transaction durable. Returns its generation. When it fails
    /// before the superblock is written, the store is as before.
    pub async fn commit(&mut self) -> Result<u64> {
        self.store_dead().await?;
        let inner = self.inner.clone();
        if inner.failed.get() {
            return Err(Error::Device);
        }

        // Real addresses for all new pages, close together.
        let mut blocks = Vec::new();
        let mut missing = self.dirty.len();
        while missing > 0 {
            let want = missing.min(4096) as u32;
            let r = inner
                .reserve(want, Class::Meta, self.privileged, false)
                .await?;
            blocks.extend(r.runs.iter().flat_map(|e| e.start..e.end()));
            self.taken.extend(r.runs.iter().copied());
            self.own.push(r);
            missing -= want as usize;
        }
        blocks.sort_unstable();

        // Children first: a parent contains the checksums of its children.
        let mut order: Vec<(u8, u64)> = self.dirty.iter().map(|(t, p)| (p.level(), *t)).collect();
        order.sort_unstable();
        let mut placed: BTreeMap<u64, Ptr> = BTreeMap::new();
        let mut pages: Vec<(Ptr, Rc<Page>)> = Vec::with_capacity(order.len());
        for ((level, temp), addr) in order.into_iter().zip(blocks) {
            let mut page = self.dirty.remove(&temp).ok_or(Error::Corrupt)?;
            if level > 0 {
                let new = Rc::get_mut(&mut page).ok_or(Error::Corrupt)?;
                for i in 0..new.len() {
                    let child = new.child(i);
                    if child.is_temp() {
                        new.set_child(i, *placed.get(&child.addr).ok_or(Error::Corrupt)?);
                    }
                }
            }
            let ptr = Ptr {
                addr,
                sum: checksum(page.raw()),
            };
            placed.insert(temp, ptr);
            pages.push((ptr, page));
        }
        if self.root.is_temp() {
            self.root = *placed.get(&self.root.addr).ok_or(Error::Corrupt)?;
        }

        let taken: Vec<Extent> = self.taken.iter().copied().collect();
        let map = inner.update_map(&taken, &self.freed).await?;
        let mut run: Vec<u8> = Vec::new();
        let mut start = 0;
        let map_writes = map.writes(&inner.space.borrow().geometry);
        let raw_pages = pages.iter().map(|(ptr, page)| (ptr.addr, page.raw()));
        let raw_map = map_writes.iter().map(|(at, page)| (*at, &***page));
        for (addr, raw) in raw_pages.chain(raw_map) {
            let end = start + (run.len() / BLOCK_SIZE) as u64;
            if addr != end || run.len() >= MAX_TRANSFER {
                if !run.is_empty() {
                    inner.io.write(start, &run).await?;
                }
                run.clear();
                start = addr;
            }
            run.extend_from_slice(raw);
        }
        if !run.is_empty() {
            inner.io.write(start, &run).await?;
        }
        inner.io.flush().await?;

        let sb = Superblock {
            uuid: inner.uuid,
            label: inner.label.clone(),
            capacity: inner.space.borrow().geometry.capacity,
            generation: self.generation,
            time: self.now,
            root: self.root,
            counters: self.counters,
            map: map.top.clone(),
        };
        let sb = Box::new(sb.encode());
        // From here on the device may hold either generation.
        let mut outcome = Outcome(&inner.failed, false);
        let pair = (self.generation % 2) as usize;
        inner.io.write(SLOTS[pair], &sb[..]).await?;
        inner.io.write(COPIES[pair], &sb[..]).await?;
        inner.io.flush().await?;
        outcome.1 = true;

        {
            let mut cache = inner.pages.borrow_mut();
            for (ptr, page) in pages {
                cache.insert(ptr, page);
            }
        }
        inner.state.set(State {
            generation: self.generation,
            time: self.now,
            root: self.root,
            counters: self.counters,
        });
        let freed = core::mem::take(&mut self.freed);
        inner
            .space
            .borrow_mut()
            .install(map, &taken, freed, self.generation);
        inner.release_held();
        for r in &mut self.own {
            r.consume(&self.taken);
        }
        Ok(self.generation)
    }
}

pub(crate) fn decode_dead(raw: &[u8]) -> Result<Vec<(Extent, u64)>> {
    let mut dec = Dec(raw);
    let mut out = Vec::new();
    while !dec.0.is_empty() {
        let e = Extent {
            start: dec.uint()?,
            blocks: dec.u32()?,
        };
        if e.start >> 48 != 0 {
            return Err(Error::Corrupt);
        }
        out.push((e, dec.uint()?));
    }
    Ok(out)
}
