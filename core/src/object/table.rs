//! Handle table of one domain.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use synordel_abi::{Error, RawHandle, Result, Rights};

use super::{Handle, Typed};
use crate::sync::SpinLock;

const DEFAULT_LIMIT: u32 = 16 * 1024;
/// Index and generation take 16 bits each.
const MAX_LIMIT: u32 = 1 << 16;

enum Slot {
    Free,
    Used(Handle),
    /// The handle is being moved into a message that may still fail.
    Moving,
}

struct Entry {
    generation: u16,
    slot: Slot,
}

struct Entries {
    entries: Vec<Entry>,
    /// First in, first out: a freed value stays unused as long as possible.
    free: VecDeque<u16>,
    used: u32,
    closed: bool,
}

pub struct HandleTable {
    limit: u32,
    inner: SpinLock<Entries>,
}

fn split(raw: RawHandle) -> (usize, u16) {
    ((raw.0 & 0xffff) as usize, (raw.0 >> 16) as u16)
}

fn join(index: usize, generation: u16) -> RawHandle {
    RawHandle(u32::from(generation) << 16 | index as u32)
}

impl Entries {
    fn entry(&mut self, raw: RawHandle) -> Result<&mut Entry> {
        let (index, generation) = split(raw);
        match self.entries.get_mut(index) {
            Some(entry) if entry.generation == generation => Ok(entry),
            _ => Err(Error::BadHandle),
        }
    }

    fn used(&mut self, raw: RawHandle) -> Result<&mut Handle> {
        match &mut self.entry(raw)?.slot {
            Slot::Used(handle) => Ok(handle),
            _ => Err(Error::BadHandle),
        }
    }

    /// Puts a handle into a free slot; the caller has reserved the room.
    fn place(&mut self, handle: Handle) -> RawHandle {
        let index = match self.free.pop_front() {
            Some(index) => usize::from(index),
            None => {
                self.entries.push(Entry {
                    generation: 1,
                    slot: Slot::Free,
                });
                self.entries.len() - 1
            }
        };
        self.used += 1;
        let entry = &mut self.entries[index];
        entry.slot = Slot::Used(handle);
        join(index, entry.generation)
    }

    /// Frees a slot; its old value never comes back before 65535 others.
    fn vacate(&mut self, raw: RawHandle) {
        let (index, _) = split(raw);
        let entry = &mut self.entries[index];
        entry.slot = Slot::Free;
        // Generation 0 is skipped, so no handle is ever the invalid value.
        entry.generation = entry.generation.checked_add(1).unwrap_or(1);
        self.free.push_back(index as u16);
        self.used -= 1;
    }
}

impl HandleTable {
    /// `limit` 0 = default.
    pub fn new(limit: u32) -> Self {
        let limit = if limit == 0 {
            DEFAULT_LIMIT
        } else {
            limit.min(MAX_LIMIT)
        };
        HandleTable {
            limit,
            inner: SpinLock::new(Entries {
                entries: Vec::new(),
                free: VecDeque::new(),
                used: 0,
                closed: false,
            }),
        }
    }

    pub fn insert(&self, handle: Handle) -> Result<RawHandle> {
        let mut inner = self.inner.lock();
        // `handle` is dropped by the early returns after the lock: parameters
        // outlive local variables.
        if inner.closed {
            return Err(Error::BadState);
        }
        if inner.used >= self.limit {
            return Err(Error::Full);
        }
        inner.entries.try_reserve(1).map_err(|_| Error::NoMemory)?;
        // Room for every entry in the free list keeps `vacate` from allocating.
        let missing = (inner.entries.len() + 1).saturating_sub(inner.free.len());
        inner
            .free
            .try_reserve(missing)
            .map_err(|_| Error::NoMemory)?;
        Ok(inner.place(handle))
    }

    /// Inserts all handles or none; empty places become the invalid value.
    pub fn insert_all(
        &self,
        handles: &mut Vec<Option<Handle>>,
        out: &mut [RawHandle],
    ) -> Result<()> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(Error::BadState);
        }
        let count = handles.iter().flatten().count();
        if inner.used as usize + count > self.limit as usize {
            return Err(Error::Full);
        }
        inner
            .entries
            .try_reserve(count)
            .map_err(|_| Error::NoMemory)?;
        let missing = (inner.entries.len() + count).saturating_sub(inner.free.len());
        inner
            .free
            .try_reserve(missing)
            .map_err(|_| Error::NoMemory)?;
        for (handle, out) in handles.drain(..).zip(out) {
            *out = handle.map_or(RawHandle::INVALID, |handle| inner.place(handle));
        }
        Ok(())
    }

    /// Checks type, revocation and rights and returns the object.
    pub fn get<T: Typed>(&self, raw: RawHandle, required: Rights) -> Result<T> {
        let mut inner = self.inner.lock();
        let handle = inner.used(raw)?;
        let object = handle.typed()?;
        handle.check(required)?;
        Ok(object)
    }

    /// Runs `f` on a handle under the table lock.
    pub fn with<R>(&self, raw: RawHandle, f: impl FnOnce(&Handle) -> Result<R>) -> Result<R> {
        f(self.inner.lock().used(raw)?)
    }

    pub fn remove(&self, raw: RawHandle) -> Result<Handle> {
        let mut inner = self.inner.lock();
        let entry = inner.entry(raw)?;
        let Slot::Used(_) = entry.slot else {
            return Err(Error::BadHandle);
        };
        let Slot::Used(handle) = core::mem::replace(&mut entry.slot, Slot::Free) else {
            unreachable!("checked above")
        };
        inner.vacate(raw);
        Ok(handle)
    }

    /// Takes handles out for a transfer. All need TRANSFER; if one fails none
    /// is taken. Must be followed by [`Self::moved`] or [`Self::restore`].
    pub fn take(&self, raws: &[RawHandle]) -> Result<Vec<Option<Handle>>> {
        let mut taken = Vec::new();
        taken
            .try_reserve_exact(raws.len())
            .map_err(|_| Error::NoMemory)?;
        let mut inner = self.inner.lock();
        for (count, &raw) in raws.iter().enumerate() {
            let result = inner.used(raw).and_then(|h| h.check(Rights::TRANSFER));
            if let Err(error) = result {
                for (&raw, handle) in raws[..count].iter().zip(taken) {
                    let entry = inner.entry(raw).expect("moving entries stay");
                    entry.slot = Slot::Used(Option::expect(handle, "taken above"));
                }
                return Err(error);
            }
            let entry = inner.entry(raw).expect("just used");
            let Slot::Used(handle) = core::mem::replace(&mut entry.slot, Slot::Moving) else {
                unreachable!("just used")
            };
            taken.push(Some(handle));
        }
        Ok(taken)
    }

    /// The transfer succeeded: the values are gone.
    pub fn moved(&self, raws: &[RawHandle]) {
        let mut inner = self.inner.lock();
        if !inner.closed {
            for &raw in raws {
                inner.vacate(raw);
            }
        }
    }

    /// The transfer failed: the same values work again.
    pub fn restore(&self, raws: &[RawHandle], handles: Vec<Option<Handle>>) {
        let mut inner = self.inner.lock();
        if inner.closed {
            // The domain was ended meanwhile; drop them without the lock.
            drop(inner);
            drop(handles);
            return;
        }
        for (&raw, handle) in raws.iter().zip(handles) {
            let entry = inner.entry(raw).expect("moving entries stay");
            entry.slot = Slot::Used(handle.expect("ring 3 cannot send empty places"));
        }
    }

    /// Whether another handle fits.
    pub fn has_room(&self) -> bool {
        let inner = self.inner.lock();
        !inner.closed && inner.used < self.limit
    }

    pub fn len(&self) -> u32 {
        self.inner.lock().used
    }

    /// Closes everything; later insertions fail.
    pub fn close(&self) {
        let entries = {
            let mut inner = self.inner.lock();
            inner.closed = true;
            inner.used = 0;
            inner.free = VecDeque::new();
            core::mem::take(&mut inner.entries)
        };
        drop(entries);
    }
}
