//! Shared state of a mounted store: the last committed generation, caches,
//! readers and the writer lock.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::{Cell, RefCell};

use crate::cache::{ChunkCache, PageCache};
use crate::error::{Error, Result};
use crate::io::{BLOCK_SIZE, BlockIo, Environment, IoError};
use crate::lock::Lock;
use crate::page::{Page, Ptr, checksum};
use crate::space::{Geometry, Space};
use crate::superblock::{COPIES, Counters, MAX_LABEL, SLOTS, Superblock};
use crate::types::ContentHash;

/// Memory budgets. The defaults fit a service with about 100 MiB.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Tree pages (4 KiB each) kept in memory.
    pub cached_pages: usize,
    /// Bytes of content chunks kept in memory.
    pub cached_content: usize,
    /// Tree pages one transaction may change; more fails with `TooLarge`.
    pub max_transaction_pages: usize,
    /// Transactions that can be undone.
    pub undo_records: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            cached_pages: 4096,
            cached_content: 8 << 20,
            max_transaction_pages: 16384,
            undo_records: 1000,
        }
    }
}

/// Identity of a new store.
#[derive(Clone, Debug, Default)]
pub struct FormatOptions {
    /// At most 64 bytes.
    pub label: String,
    /// Random when absent.
    pub uuid: Option<[u8; 16]>,
}

/// What `probe` finds without mounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub uuid: [u8; 16],
    pub label: String,
    /// Blocks the store uses.
    pub capacity: u64,
    pub generation: u64,
    /// Time of the last commit.
    pub time: i64,
}

/// What a mount had to do about the superblocks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Condition {
    #[default]
    Sound,
    /// A superblock sector could not be read. Nothing is missing, but the
    /// device is not to be relied on.
    Repaired,
    /// The superblocks could not be written: the store can only be read.
    ReadOnly,
}

/// The last committed generation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct State {
    pub generation: u64,
    pub time: i64,
    pub root: Ptr,
    pub counters: Counters,
}

pub(crate) struct Inner<B: BlockIo> {
    pub io: B,
    pub env: Box<dyn Environment>,
    pub options: Options,
    pub uuid: [u8; 16],
    pub label: String,
    pub state: Cell<State>,
    pub space: RefCell<Space>,
    pub pages: RefCell<PageCache>,
    pub chunks: RefCell<ChunkCache>,
    pub writer: Lock,
    /// Generation → number of readers on it.
    readers: RefCell<BTreeMap<u64, u32>>,
    /// Uploads whose chunks the garbage collection must not touch.
    pub uploads: RefCell<BTreeSet<u64>>,
    /// The outcome of a commit is unknown; only a new mount can tell.
    pub failed: Cell<bool>,
    /// What the mount found.
    pub condition: Condition,
    /// Where the next compaction step continues.
    pub compaction: Cell<Option<ContentHash>>,
}

/// Keeps everything visible in one generation from being overwritten.
pub(crate) struct ReadGuard<B: BlockIo> {
    pub inner: Rc<Inner<B>>,
    pub generation: u64,
}

impl<B: BlockIo> Clone for ReadGuard<B> {
    fn clone(&self) -> Self {
        self.inner.guard(self.generation)
    }
}

impl<B: BlockIo> Drop for ReadGuard<B> {
    fn drop(&mut self) {
        {
            let mut readers = self.inner.readers.borrow_mut();
            if let Some(count) = readers.get_mut(&self.generation) {
                *count -= 1;
                if *count == 0 {
                    readers.remove(&self.generation);
                }
            }
        }
        self.inner.release_held();
    }
}

/// One place a superblock is kept in.
enum Place {
    /// The device cannot read it.
    Unreadable,
    Valid(Box<[u8; BLOCK_SIZE]>, Superblock),
    Invalid(Error),
}

impl Place {
    async fn read<B: BlockIo>(io: &B, block: u64) -> Place {
        let mut raw = Box::new([0; BLOCK_SIZE]);
        match io.read(block, &mut raw[..]).await {
            Err(_) => Place::Unreadable,
            Ok(()) => match Superblock::decode(&raw) {
                Ok(sb) => Place::Valid(raw, sb),
                Err(error) => Place::Invalid(error),
            },
        }
    }

    fn generation(&self) -> Option<u64> {
        match self {
            Place::Valid(_, sb) => Some(sb.generation),
            _ => None,
        }
    }
}

/// What the two slots and their copies hold.
struct Found {
    /// The superblock that counts, as read and decoded.
    raw: Box<[u8; BLOCK_SIZE]>,
    newest: Superblock,
    slots: [Place; 2],
    copies: [Place; 2],
}

/// The valid superblock with the highest generation.
///
/// An unreadable slot is passed over only if its copy shows that nothing newer
/// than what is used can have been in it: a commit is reported after both are
/// durable, so the copy holds either the generation used or the one before it.
/// A damaged slot next to an unreadable copy says nothing either. In both cases
/// this fails with `Device`, and the store is left as it is.
async fn read_superblocks<B: BlockIo>(io: &B) -> Result<Found> {
    let mut slots = [Place::Unreadable, Place::Unreadable];
    let mut copies = [Place::Unreadable, Place::Unreadable];
    for i in 0..2 {
        slots[i] = Place::read(io, SLOTS[i]).await;
        copies[i] = Place::read(io, COPIES[i]).await;
    }
    let all = || slots.iter().chain(&copies);
    // A newer version left it; never fall back behind it.
    if all().any(|place| matches!(place, Place::Invalid(Error::Unsupported))) {
        return Err(Error::Unsupported);
    }
    let newest = all()
        .filter_map(|place| match place {
            Place::Valid(raw, sb) => Some((raw, sb)),
            _ => None,
        })
        .max_by_key(|(_, sb)| sb.generation);
    let Some((raw, newest)) = newest.map(|(raw, sb)| (raw.clone(), sb.clone())) else {
        if all().any(|place| matches!(place, Place::Unreadable)) {
            return Err(Error::Device);
        }
        let damaged = all().find_map(|place| match place {
            Place::Invalid(error) if *error != Error::NotAStore => Some(*error),
            _ => None,
        });
        return Err(damaged.unwrap_or(Error::NotAStore));
    };
    for (slot, copy) in slots.iter().zip(&copies) {
        let known = copy
            .generation()
            .is_some_and(|generation| newest.generation - generation <= 1);
        let blind = match (slot, copy) {
            (Place::Unreadable, _) => !known,
            (Place::Invalid(Error::Corrupt), Place::Unreadable) => true,
            _ => false,
        };
        if blind {
            return Err(Error::Device);
        }
    }
    Ok(Found {
        raw,
        newest,
        slots,
        copies,
    })
}

/// Puts the superblocks in order before anything else is written.
///
/// A place that cannot be read is made invalid first, so that whatever it
/// holds cannot come back once newer generations have reused the blocks. Then
/// the superblock in use is written again, one place after the other: a flush
/// that failed earlier may have left it in a cache only, from where a later
/// flush does not write it any more. The other generation gets the copy it may
/// lack.
async fn repair<B: BlockIo>(io: &B, found: &Found) -> core::result::Result<(), IoError> {
    let zero = [0; BLOCK_SIZE];
    let mut zeroed = false;
    for (place, block) in found
        .slots
        .iter()
        .zip(SLOTS)
        .chain(found.copies.iter().zip(COPIES))
    {
        if matches!(place, Place::Unreadable) {
            io.write(block, &zero).await?;
            zeroed = true;
        }
    }
    if zeroed {
        io.flush().await?;
    }
    let generation = found.newest.generation;
    let pair = (generation % 2) as usize;
    // First the place that does not hold it yet: the other must stay whole.
    let mut places = [COPIES[pair], SLOTS[pair]];
    if found.slots[pair].generation() != Some(generation) {
        places.reverse();
    }
    for block in places {
        io.write(block, &found.raw[..]).await?;
        io.flush().await?;
    }
    let other = 1 - pair;
    if let Place::Valid(raw, sb) = &found.slots[other]
        && found.copies[other].generation() < Some(sb.generation)
    {
        io.write(COPIES[other], &raw[..]).await?;
        io.flush().await?;
    }
    Ok(())
}

/// Reads the identity of a store without mounting it.
pub async fn probe<B: BlockIo>(io: &B) -> Result<DeviceInfo> {
    if io.blocks() < crate::space::MIN_BLOCKS {
        return Err(Error::NotAStore);
    }
    let sb = read_superblocks(io).await?.newest;
    Ok(DeviceInfo {
        uuid: sb.uuid,
        label: sb.label,
        capacity: sb.capacity,
        generation: sb.generation,
        time: sb.time,
    })
}

impl<B: BlockIo> Inner<B> {
    pub async fn format(io: &B, env: &dyn Environment, options: FormatOptions) -> Result<()> {
        if options.label.len() > MAX_LABEL || options.label.contains('\0') {
            return Err(Error::Invalid);
        }
        let geometry = Geometry::new(io.blocks())?;
        let uuid = options.uuid.unwrap_or_else(|| {
            let mut uuid = [0; 16];
            env.random(&mut uuid);
            uuid[6] = uuid[6] & 0x0f | 0x40;
            uuid[8] = uuid[8] & 0x3f | 0x80;
            uuid
        });
        // An old store may have a higher generation; it must be gone before
        // the new one appears.
        for block in SLOTS.into_iter().chain(COPIES) {
            io.write(block, &[0; BLOCK_SIZE]).await?;
        }
        io.flush().await?;
        let sb = Superblock {
            uuid,
            label: options.label,
            capacity: geometry.capacity,
            generation: 1,
            time: env.now(),
            root: Ptr::NULL,
            counters: Counters::default(),
            map: geometry.initial_map(),
        };
        let raw = sb.encode();
        io.write(SLOTS[1], &raw).await?;
        io.write(COPIES[1], &raw).await?;
        io.flush().await?;
        Ok(())
    }

    pub async fn mount(io: B, env: Box<dyn Environment>, options: Options) -> Result<Rc<Self>> {
        if io.blocks() < crate::space::MIN_BLOCKS {
            return Err(Error::NotAStore);
        }
        let found = read_superblocks(&io).await?;
        let sb = found.newest.clone();
        if sb.capacity > io.blocks() || sb.root.is_temp() {
            return Err(Error::Corrupt);
        }
        let space = Space::new(Geometry::new(sb.capacity)?, sb.map);
        // Whoever wrote this superblock may have ended before its flush. What
        // is written from now on goes to blocks the generation before still
        // uses, so that one must never be needed again.
        io.flush().await?;
        let unreadable = found
            .slots
            .iter()
            .chain(&found.copies)
            .any(|place| matches!(place, Place::Unreadable));
        // If that fails the store can still be read; it takes no changes.
        let repaired = repair(&io, &found).await.is_ok();
        Ok(Rc::new(Inner {
            io,
            env,
            options,
            uuid: sb.uuid,
            label: sb.label,
            state: Cell::new(State {
                generation: sb.generation,
                time: sb.time,
                root: sb.root,
                counters: sb.counters,
            }),
            space: RefCell::new(space),
            pages: RefCell::new(PageCache::new(options.cached_pages)),
            chunks: RefCell::new(ChunkCache::new(options.cached_content)),
            writer: Lock::default(),
            readers: RefCell::default(),
            uploads: RefCell::default(),
            failed: Cell::new(!repaired),
            condition: match (repaired, unreadable) {
                (false, _) => Condition::ReadOnly,
                (true, true) => Condition::Repaired,
                (true, false) => Condition::Sound,
            },
            compaction: Cell::new(None),
        }))
    }

    pub fn guard(self: &Rc<Self>, generation: u64) -> ReadGuard<B> {
        *self.readers.borrow_mut().entry(generation).or_insert(0) += 1;
        ReadGuard {
            inner: self.clone(),
            generation,
        }
    }

    /// Frees what was kept only for readers that are gone.
    pub fn release_held(&self) {
        let oldest = self.readers.borrow().keys().next().copied();
        let oldest = oldest.unwrap_or(u64::MAX);
        self.space.borrow_mut().release_held(oldest);
    }

    /// Loads a committed page and proves that it is the one `ptr` means.
    pub async fn load_page(&self, ptr: Ptr, cached: bool) -> Result<Rc<Page>> {
        if cached && let Some(page) = self.pages.borrow_mut().get(ptr) {
            return Ok(page);
        }
        if ptr.addr >= self.space.borrow().geometry.capacity {
            return Err(Error::Corrupt);
        }
        let mut raw = Box::new([0; BLOCK_SIZE]);
        self.io.read(ptr.addr, &mut raw[..]).await?;
        if checksum(&raw[..]) != ptr.sum {
            return Err(Error::Corrupt);
        }
        let page = Rc::new(Page::parse(raw)?);
        if cached {
            self.pages.borrow_mut().insert(ptr, page.clone());
        }
        Ok(page)
    }
}
