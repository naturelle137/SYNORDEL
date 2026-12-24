//! Shared state of a mounted store: the last committed generation, caches,
//! readers and the writer lock.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::{Cell, RefCell};

use crate::cache::{ChunkCache, PageCache};
use crate::error::{Error, Result};
use crate::io::{BLOCK_SIZE, BlockIo, Environment};
use crate::lock::Lock;
use crate::page::{Page, Ptr, checksum};
use crate::space::{Geometry, Space};
use crate::superblock::{Counters, MAX_LABEL, SLOTS, Superblock};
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

async fn read_superblock<B: BlockIo>(io: &B) -> Result<Superblock> {
    let mut best: Result<Superblock> = Err(Error::NotAStore);
    for slot in SLOTS {
        let mut raw = Box::new([0; BLOCK_SIZE]);
        io.read(slot, &mut raw[..]).await?;
        best = match (best, Superblock::decode(&raw)) {
            (Ok(a), Ok(b)) => Ok(if a.generation > b.generation { a } else { b }),
            // A newer version left both; never fall back behind it.
            (Err(Error::Unsupported), _) | (_, Err(Error::Unsupported)) => Err(Error::Unsupported),
            (Ok(a), Err(_)) => Ok(a),
            (Err(_), Ok(b)) => Ok(b),
            (Err(Error::NotAStore), Err(b)) => Err(b),
            (Err(a), Err(_)) => Err(a),
        };
    }
    best
}

/// Reads the identity of a store without mounting it.
pub async fn probe<B: BlockIo>(io: &B) -> Result<DeviceInfo> {
    if io.blocks() < crate::space::MIN_BLOCKS {
        return Err(Error::NotAStore);
    }
    let sb = read_superblock(io).await?;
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
        for slot in SLOTS {
            io.write(slot, &[0; BLOCK_SIZE]).await?;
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
        io.write(SLOTS[1], &sb.encode()).await?;
        io.flush().await?;
        Ok(())
    }

    pub async fn mount(io: B, env: Box<dyn Environment>, options: Options) -> Result<Rc<Self>> {
        if io.blocks() < crate::space::MIN_BLOCKS {
            return Err(Error::NotAStore);
        }
        let sb = read_superblock(&io).await?;
        if sb.capacity > io.blocks() || sb.root.is_temp() {
            return Err(Error::Corrupt);
        }
        let space = Space::new(Geometry::new(sb.capacity)?, sb.map);
        // Whoever wrote this superblock may have ended before its flush. What
        // is written from now on goes to blocks the generation before still
        // uses, so that one must never be needed again.
        io.flush().await?;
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
            failed: Cell::new(false),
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
