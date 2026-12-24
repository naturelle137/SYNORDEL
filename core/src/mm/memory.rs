//! Memory objects and the budget they are charged to.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::{CacheMode, Error, Result};

use super::{PAGE, PAGE_SIZE, frames, physical_to_virtual, round_up, zero_frames};
use crate::arch::usercopy;
use crate::object::Header;
use crate::object::lease::LeaseNode;
use crate::sync::SpinLock;

/// Largest memory object: 1 TiB.
const MAX_SIZE: u64 = 1 << 40;
const CHUNK: usize = 512;
/// How often per second the periodic timers of a domain may expire, all
/// together: a few percent of one processor.
const EXPIRY_LIMIT: u64 = 50_000;

/// Memory budget of a domain. Everything a domain makes the kernel allocate
/// on its behalf is charged here until it is freed, no matter who holds it by
/// then.
pub struct Account {
    used: AtomicU64,
    limit: u64,
    /// Expiries per second that periodic timers have reserved. They are the
    /// one thing that uses processors without a thread to account it to.
    expiries: AtomicU64,
}

impl Account {
    /// `limit` 0 = unlimited.
    pub fn new(limit: u64) -> Self {
        Account {
            used: AtomicU64::new(0),
            limit: if limit == 0 { u64::MAX } else { limit },
            expiries: AtomicU64::new(0),
        }
    }

    pub fn charge(&self, bytes: u64) -> Result<()> {
        frames::check_reserve()?;
        let before = self.used.fetch_add(bytes, Ordering::Relaxed);
        if before.saturating_add(bytes) > self.limit {
            self.used.fetch_sub(bytes, Ordering::Relaxed);
            return Err(Error::NoMemory);
        }
        Ok(())
    }

    pub fn release(&self, bytes: u64) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }

    pub fn reserve_expiries(&self, per_second: u64) -> Result<()> {
        let before = self.expiries.fetch_add(per_second, Ordering::Relaxed);
        if before + per_second > EXPIRY_LIMIT {
            self.release_expiries(per_second);
            return Err(Error::Full);
        }
        Ok(())
    }

    pub fn release_expiries(&self, per_second: u64) {
        self.expiries.fetch_sub(per_second, Ordering::Relaxed);
    }

    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// 0 = unlimited.
    pub fn limit(&self) -> u64 {
        if self.limit == u64::MAX {
            0
        } else {
            self.limit
        }
    }
}

/// A charge that is released when dropped.
pub struct Charge {
    account: Arc<Account>,
    bytes: u64,
}

impl Charge {
    pub fn new(account: &Arc<Account>, bytes: u64) -> Result<Self> {
        account.charge(bytes)?;
        Ok(Charge {
            account: account.clone(),
            bytes,
        })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.account.release(self.bytes);
    }
}

/// Frames of lazily filled memory: chunks of up to 512 entries, 0 = no frame
/// yet. A chunk comes with the first page in it and is charged like one.
type Chunks = Vec<Option<Box<[u64]>>>;

fn chunk_bytes(chunk: &[u64]) -> u64 {
    size_of_val(chunk) as u64
}

enum Backing {
    /// Zeroed frames, allocated on first touch.
    Lazy(SpinLock<Chunks>),
    /// One run of RAM allocated for a device.
    Contiguous { base: u64 },
    /// Physical range the kernel does not own. `ram`: reachable through the
    /// physical map (the system bundle).
    Physical {
        base: u64,
        mode: CacheMode,
        ram: bool,
    },
}

/// The pages themselves; shared by a memory object and its slices.
struct Store {
    backing: Backing,
    pages: u64,
    account: Option<Arc<Account>>,
    /// Kernel structures charged in addition to the frames.
    _overhead: Option<Charge>,
}

impl Drop for Store {
    fn drop(&mut self) {
        let mut released = 0;
        // Nothing maps these frames any more: every mapping holds a
        // reference to the store until after its TLB shootdown.
        match &self.backing {
            Backing::Lazy(chunks) => {
                let chunks = core::mem::take(&mut *chunks.lock());
                released += chunks.iter().flatten().map(|c| chunk_bytes(c)).sum::<u64>();
                for frame in chunks.iter().flatten().flat_map(|c| c.iter()) {
                    if *frame != 0 {
                        // SAFETY: allocated by `frame_at`, see above.
                        unsafe { frames::free(*frame, 0) };
                        released += PAGE;
                    }
                }
            }
            Backing::Contiguous { base } => {
                // SAFETY: allocated by `new_dma`, see above.
                unsafe { frames::free_contiguous(*base, self.pages) };
                released = self.pages * PAGE;
            }
            Backing::Physical { .. } => {}
        }
        if let Some(account) = &self.account {
            account.release(released);
        }
    }
}

pub struct Memory {
    pub header: Header,
    store: Arc<Store>,
    /// First page and number of pages of this window.
    first: u64,
    pages: u64,
}

/// How a page of memory can be mapped.
#[derive(Clone, Copy)]
pub struct Frame {
    pub physical: u64,
    pub mode: CacheMode,
}

impl Memory {
    fn build(store: Store) -> Result<Arc<Self>> {
        let pages = store.pages;
        let store = Arc::try_new(store).map_err(|_| Error::NoMemory)?;
        Arc::try_new(Memory {
            header: Header::new(),
            store,
            first: 0,
            pages,
        })
        .map_err(|_| Error::NoMemory)
    }

    fn check_size(size: u64) -> Result<u64> {
        match size {
            0 => Err(Error::Invalid),
            s if s > MAX_SIZE => Err(Error::NoMemory),
            s => Ok(round_up(s, PAGE) / PAGE),
        }
    }

    /// Zeroed memory, filled on first touch or completely when `commit`.
    pub fn new(size: u64, commit: bool, account: &Arc<Account>) -> Result<Arc<Self>> {
        let pages = Self::check_size(size)?;
        // Not worth filling the machine to find out.
        if commit && pages * PAGE > frames::usage().free {
            return Err(Error::NoMemory);
        }
        let count = (pages as usize).div_ceil(CHUNK);
        let overhead = Charge::new(account, (count * 8) as u64)?;
        let mut chunks = Chunks::new();
        chunks
            .try_reserve_exact(count)
            .map_err(|_| Error::NoMemory)?;
        chunks.resize_with(count, || None);
        let memory = Self::build(Store {
            backing: Backing::Lazy(SpinLock::new(chunks)),
            pages,
            account: Some(account.clone()),
            _overhead: Some(overhead),
        })?;
        if commit {
            for page in 0..pages {
                memory.commit(page)?;
            }
        }
        Ok(memory)
    }

    /// Contiguous, zeroed memory; returns its bus address as well.
    pub fn new_dma(size: u64, account: &Arc<Account>) -> Result<(Arc<Self>, u64)> {
        let pages = Self::check_size(size)?;
        account.charge(pages * PAGE)?;
        let base =
            frames::allocate_contiguous(pages).inspect_err(|_| account.release(pages * PAGE))?;
        // SAFETY: just allocated.
        unsafe { zero_frames(base, pages as usize) };
        let memory = Self::build(Store {
            backing: Backing::Contiguous { base },
            pages,
            account: Some(account.clone()),
            _overhead: None,
        })?;
        Ok((memory, base))
    }

    /// Window onto physical addresses the kernel does not manage. `ram` says
    /// that the range is part of the physical map.
    pub fn new_physical(base: u64, size: u64, mode: CacheMode, ram: bool) -> Result<Arc<Self>> {
        if !base.is_multiple_of(PAGE) {
            return Err(Error::Invalid);
        }
        let pages = Self::check_size(size)?;
        Self::build(Store {
            backing: Backing::Physical { base, mode, ram },
            pages,
            account: None,
            _overhead: None,
        })
    }

    /// Shares the pages of a range.
    pub fn slice(&self, offset: u64, len: u64) -> Result<Arc<Self>> {
        if !offset.is_multiple_of(PAGE) || len == 0 {
            return Err(Error::Invalid);
        }
        let (first, pages) = (offset / PAGE, round_up(len, PAGE) / PAGE);
        if first.checked_add(pages).is_none_or(|end| end > self.pages) {
            return Err(Error::Invalid);
        }
        Arc::try_new(Memory {
            header: Header::new(),
            store: self.store.clone(),
            first: self.first + first,
            pages,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn size(&self) -> u64 {
        self.pages * PAGE
    }

    /// Start of the run if the whole object is physically contiguous.
    pub fn contiguous(&self) -> Option<u64> {
        match self.store.backing {
            Backing::Lazy(_) => None,
            Backing::Contiguous { base } | Backing::Physical { base, .. } => {
                Some(base + self.first * PAGE)
            }
        }
    }

    /// Frame of a page if it exists already.
    pub fn frame(&self, page: u64) -> Option<Frame> {
        self.find(page).ok()
    }

    /// Frame of a page, or the number of pages from there on, at least one,
    /// that have none either: large memory is mostly empty.
    pub fn find(&self, page: u64) -> core::result::Result<Frame, u64> {
        debug_assert!(page < self.pages);
        let page = self.first + page;
        match &self.store.backing {
            Backing::Lazy(chunks) => {
                let (index, within) = (page as usize / CHUNK, page as usize % CHUNK);
                match &chunks.lock()[index] {
                    None => Err((CHUNK - within) as u64),
                    Some(chunk) if chunk[within] == 0 => Err(1),
                    Some(chunk) => Ok(Frame {
                        physical: chunk[within],
                        mode: CacheMode::WriteBack,
                    }),
                }
            }
            Backing::Contiguous { base } => Ok(Frame {
                physical: base + page * PAGE,
                mode: CacheMode::WriteBack,
            }),
            Backing::Physical { base, mode, .. } => Ok(Frame {
                physical: base + page * PAGE,
                mode: *mode,
            }),
        }
    }

    /// Frame of a page, allocated and cleared if necessary.
    pub fn commit(&self, page: u64) -> Result<Frame> {
        if let Some(frame) = self.frame(page) {
            return Ok(frame);
        }
        let Backing::Lazy(chunks) = &self.store.backing else {
            unreachable!("always backed")
        };
        let page = (self.first + page) as usize;
        let account = self
            .store
            .account
            .as_ref()
            .expect("lazy memory has an account");
        account.charge(PAGE)?;
        let frame = frames::allocate_for_user().inspect_err(|_| account.release(PAGE))?;
        // SAFETY: just allocated. Done outside of the lock: it takes longest.
        unsafe { zero_frames(frame, 1) };

        let mut table = chunks.lock();
        let slot = &mut table[page / CHUNK];
        let chunk = match slot {
            Some(chunk) => chunk,
            None => match Self::new_chunk(account, self.store.pages, page / CHUNK) {
                Ok(chunk) => slot.insert(chunk),
                Err(error) => {
                    drop(table);
                    account.release(PAGE);
                    // SAFETY: allocated above and not published.
                    unsafe { frames::free(frame, 0) };
                    return Err(error);
                }
            },
        };
        let entry = &mut chunk[page % CHUNK];
        if *entry != 0 {
            // Another thread was faster.
            let winner = *entry;
            drop(table);
            account.release(PAGE);
            // SAFETY: allocated above and not published.
            unsafe { frames::free(frame, 0) };
            return Ok(Frame {
                physical: winner,
                mode: CacheMode::WriteBack,
            });
        }
        *entry = frame;
        Ok(Frame {
            physical: frame,
            mode: CacheMode::WriteBack,
        })
    }

    /// The list of chunk `index` of a store with `pages` pages.
    fn new_chunk(account: &Account, pages: u64, index: usize) -> Result<Box<[u64]>> {
        let len = (pages - (index * CHUNK) as u64).min(CHUNK as u64) as usize;
        let mut chunk = Vec::new();
        account.charge((len * size_of::<u64>()) as u64)?;
        if chunk.try_reserve_exact(len).is_err() {
            account.release((len * size_of::<u64>()) as u64);
            return Err(Error::NoMemory);
        }
        chunk.resize(len, 0);
        Ok(chunk.into_boxed_slice())
    }

    /// Whether the kernel can reach the content through the physical map.
    pub fn is_ram(&self) -> bool {
        !matches!(self.store.backing, Backing::Physical { ram: false, .. })
    }

    /// Splits a byte range into pieces within one page: page, offset in the
    /// page, length, position in the buffer.
    fn pieces(
        &self,
        offset: u64,
        len: usize,
    ) -> Result<impl Iterator<Item = (u64, usize, usize, usize)> + use<>> {
        if offset
            .checked_add(len as u64)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::Invalid);
        }
        if !self.is_ram() {
            return Err(Error::Unsupported);
        }
        let mut done = 0;
        Ok(core::iter::from_fn(move || {
            if done == len {
                return None;
            }
            let position = offset + done as u64;
            let within = (position % PAGE) as usize;
            let count = (PAGE_SIZE - within).min(len - done);
            let piece = (position / PAGE, within, count, done);
            done += count;
            Some(piece)
        }))
    }

    /// Room for the largest piece of a copy that a lease can end. Such a copy
    /// takes two steps: the one that touches the memory is short and cannot
    /// fault, so it runs under the lock of the lease. A revocation waits for
    /// that step at most, and never for the memory of whom it takes away from.
    fn buffer(len: usize) -> Result<Vec<u8>> {
        let mut buffer = Vec::new();
        let size = len.min(PAGE_SIZE);
        buffer
            .try_reserve_exact(size)
            .map_err(|_| Error::NoMemory)?;
        buffer.resize(size, 0);
        Ok(buffer)
    }

    /// Copies to a ring 3 buffer. Pages never touched read as zero. `lease`:
    /// what the capability depends on. If it is revoked in the meantime the
    /// copy ends, and nothing that is written afterwards gets out.
    pub fn read_to_user(
        &self,
        address: u64,
        offset: u64,
        len: usize,
        lease: Option<&LeaseNode>,
    ) -> Result<()> {
        static ZERO: [u8; PAGE_SIZE] = [0; PAGE_SIZE];
        usercopy::check(address, len)?;
        let pieces = self.pieces(offset, len)?;
        if let Some(lease) = lease {
            let mut buffer = Self::buffer(len)?;
            for (_, _, count, done) in pieces {
                let part = &mut buffer[..count];
                lease.while_valid(|| self.read(offset + done as u64, part))?;
                usercopy::copy_to_user(address + done as u64, part)?;
            }
            return Ok(());
        }
        for (page, within, count, done) in pieces {
            let source = match self.frame(page) {
                // SAFETY: the frame is RAM and `self` keeps it allocated.
                // Ring 3 may write concurrently; the bytes are only copied.
                Some(frame) => unsafe {
                    core::slice::from_raw_parts(
                        physical_to_virtual(frame.physical).add(within),
                        count,
                    )
                },
                None => &ZERO[..count],
            };
            usercopy::copy_to_user(address + done as u64, source)?;
        }
        Ok(())
    }

    /// Copies from a ring 3 buffer. Once the revocation of `lease` has
    /// returned, nothing is written any more.
    pub fn write_from_user(
        &self,
        address: u64,
        offset: u64,
        len: usize,
        lease: Option<&LeaseNode>,
    ) -> Result<()> {
        usercopy::check(address, len)?;
        let pieces = self.pieces(offset, len)?;
        if let Some(lease) = lease {
            let mut buffer = Self::buffer(len)?;
            for (page, _, count, done) in pieces {
                let part = &mut buffer[..count];
                usercopy::copy_from_user(part, address + done as u64)?;
                // Not under the lock: clearing a new page takes longest.
                self.commit(page)?;
                lease.while_valid(|| self.write(offset + done as u64, part))?;
            }
            return Ok(());
        }
        for (page, within, count, done) in pieces {
            let frame = self.commit(page)?;
            // SAFETY: as in `read_to_user`.
            let destination = unsafe {
                core::slice::from_raw_parts_mut(
                    physical_to_virtual(frame.physical).add(within).cast(),
                    count,
                )
            };
            usercopy::copy_from_user_uninit(destination, address + done as u64)?;
        }
        Ok(())
    }

    /// Fills from kernel memory, for programs the kernel loads itself.
    pub fn write(&self, offset: u64, source: &[u8]) -> Result<()> {
        for (page, within, count, done) in self.pieces(offset, source.len())? {
            let frame = self.commit(page)?;
            // SAFETY: the frame is RAM kept by `self`, the piece is in it.
            unsafe {
                physical_to_virtual(frame.physical)
                    .add(within)
                    .copy_from_nonoverlapping(source[done..].as_ptr(), count);
            }
        }
        Ok(())
    }

    pub fn read(&self, offset: u64, destination: &mut [u8]) -> Result<()> {
        for (page, within, count, done) in self.pieces(offset, destination.len())? {
            let target = &mut destination[done..done + count];
            match self.frame(page) {
                // SAFETY: as in `write`.
                Some(frame) => unsafe {
                    physical_to_virtual(frame.physical)
                        .add(within)
                        .copy_to_nonoverlapping(target.as_mut_ptr(), count);
                },
                None => target.fill(0),
            }
        }
        Ok(())
    }
}
