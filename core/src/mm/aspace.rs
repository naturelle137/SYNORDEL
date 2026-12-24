//! Address spaces: which memory a domain sees where.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::{Error, Result, USER_BASE, USER_END};

use super::memory::{Account, Charge, Memory};
use super::{LARGE_PAGE, PAGE, frames, paging, round_down, round_up, tlb};
use crate::arch::cpu;
use crate::arch::percpu::PerCpu;
use crate::object::lease::LeaseNode;
use crate::random;
use crate::sync::Mutex;

/// A fault also maps the neighbours in this window that have frames already.
const AROUND: u64 = 16 * PAGE;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Read,
    Write,
    Execute,
}

/// Rights of a mapping.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Protection {
    fn allows(self, access: Access) -> bool {
        match access {
            Access::Read => self.read,
            Access::Write => self.write,
            Access::Execute => self.execute,
        }
    }

    pub fn within(self, limit: Protection) -> bool {
        (!self.read || limit.read)
            && (!self.write || limit.write)
            && (!self.execute || limit.execute)
    }

    fn is_none(self) -> bool {
        self == Protection::default()
    }
}

struct Region {
    end: u64,
    memory: Arc<Memory>,
    /// Page of `memory` at the start of the region.
    page: u64,
    protection: Protection,
    /// What the handle used for mapping would allow.
    limit: Protection,
    lease: Option<Arc<LeaseNode>>,
    /// Its translations are gone and it is about to leave the map.
    going: bool,
    _charge: Charge,
}

/// What an entry of the map takes from the kernel's heap: the nodes of the
/// tree are half full if the addresses come in ascending order.
const REGION_COST: u64 = 192;
/// Bounds the time a revocation has to spend on an address space.
const REGION_LIMIT: usize = 64 * 1024;

struct Regions {
    map: BTreeMap<u64, Region>,
    /// Where the search for free addresses continues.
    cursor: u64,
    /// The domain has ended; nothing can be mapped any more.
    closed: bool,
    /// Tables that became empty and were unlinked. Freeing them disturbs all
    /// processors, so it happens for many at once.
    unlinked: Vec<u64>,
}

/// Unlinked tables per flush of all processors.
const UNLINKED_LIMIT: usize = 32;

pub struct AddressSpace {
    root: u64,
    /// Processors with `root` in CR3.
    pub processors: AtomicU64,
    /// Number of TLB shootdowns, see `tlb.rs`.
    pub generation: AtomicU64,
    regions: Mutex<Regions>,
    account: Arc<Account>,
    /// For leases, which unmap from outside.
    this: Weak<AddressSpace>,
}

/// Request for [`AddressSpace::map`].
pub struct Placement {
    /// Desired address, 0 = anywhere.
    pub address: u64,
    /// Fail instead of choosing another address.
    pub fixed: bool,
}

impl AddressSpace {
    pub fn new(account: Arc<Account>) -> Result<Arc<Self>> {
        account.charge(PAGE)?;
        let root = paging::new_user_root().inspect_err(|_| account.release(PAGE))?;
        // Random start in the lower quarter leaves room above.
        let slide = random::u64() % (USER_END / 4 / LARGE_PAGE) * LARGE_PAGE;
        Ok(Arc::new_cyclic(|this| AddressSpace {
            root,
            processors: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            regions: Mutex::new(Regions {
                map: BTreeMap::new(),
                cursor: (1 << 32) + slide,
                closed: false,
                unlinked: Vec::new(),
            }),
            account,
            this: this.clone(),
        }))
    }

    /// Makes this the current address space; interrupts are off.
    #[inline]
    pub fn activate(&self, this: &PerCpu) {
        let old = this.space.load(Ordering::Relaxed);
        if core::ptr::eq(old, self) {
            tlb::end_lazy(this, self);
            return;
        }
        // Order matters, see `tlb::request`: visible as a user first, then
        // the generation, then the tables.
        this.lazy.store(false, Ordering::Relaxed);
        self.processors.fetch_or(this.bit(), Ordering::SeqCst);
        this.space_generation
            .set(self.generation.load(Ordering::SeqCst));
        // SAFETY: the root shares the kernel half with all others.
        unsafe { cpu::write_cr3(self.root) };
        this.space
            .store(core::ptr::from_ref(self).cast_mut(), Ordering::Relaxed);
        // SAFETY: an address space waits for all bits to clear before it goes.
        if let Some(old) = unsafe { old.as_ref() } {
            old.processors.fetch_and(!this.bit(), Ordering::SeqCst);
        }
    }

    fn new_table(&self) -> Result<u64> {
        self.account.charge(PAGE)?;
        frames::allocate_zeroed()
            .ok_or(Error::NoMemory)
            .inspect_err(|_| self.account.release(PAGE))
    }

    /// Maps `len` bytes of `memory` from `offset`.
    #[allow(clippy::too_many_arguments)]
    pub fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        len: u64,
        placement: Placement,
        protection: Protection,
        limit: Protection,
        lease: Option<Arc<LeaseNode>>,
    ) -> Result<u64> {
        if !offset.is_multiple_of(PAGE) || !placement.address.is_multiple_of(PAGE) || len == 0 {
            return Err(Error::Invalid);
        }
        let len = round_up(len, PAGE);
        if offset
            .checked_add(len)
            .is_none_or(|end| end > memory.size())
        {
            return Err(Error::Invalid);
        }
        if protection.write && protection.execute {
            return Err(Error::Invalid);
        }
        if !protection.within(limit) {
            return Err(Error::Denied);
        }
        let mut regions = self.regions.lock();
        if regions.closed {
            return Err(Error::BadState);
        }
        let wanted = placement.address;
        let possible =
            wanted >= USER_BASE && wanted.checked_add(len).is_some_and(|e| e <= USER_END);
        let address = if possible && regions.is_free(wanted, wanted + len) {
            wanted
        } else if placement.fixed {
            return Err(if possible {
                Error::Exists
            } else {
                Error::Invalid
            });
        } else {
            // Contiguous memory is placed so that large pages fit.
            let phase = memory.contiguous().map(|base| (base + offset) % LARGE_PAGE);
            regions
                .find(len, phase.filter(|_| len >= LARGE_PAGE))
                .ok_or(Error::NoMemory)?
        };
        let charge = self.pay_region(&regions)?;
        // Before the first translation: whoever revokes the lease from now on
        // finds this address space and waits for the lock we hold. If it has
        // happened already, nothing is mapped at all.
        if let Some(lease) = &lease {
            lease.register_space(&self.this)?;
        }
        let region = Region {
            end: address + len,
            memory,
            page: offset / PAGE,
            protection,
            limit,
            lease,
            going: false,
            _charge: charge,
        };
        if let Err(error) = self.populate(address, &region, address, region.end) {
            self.clear(&mut regions, address, region.end);
            return Err(error);
        }
        regions.map.insert(address, region);
        if wanted == 0 {
            regions.cursor = address + len + PAGE;
        }
        Ok(address)
    }

    /// Installs translations for all pages in `start..end` that have frames.
    fn populate(&self, base: u64, region: &Region, start: u64, end: u64) -> Result<()> {
        if region.protection.is_none() {
            return Ok(());
        }
        let contiguous = region.memory.contiguous().is_some();
        let mut address = start;
        let mut area = paging::Area::Table;
        while address < end {
            let page = region.page + (address - base) / PAGE;
            if address == start || address.is_multiple_of(LARGE_PAGE) {
                // SAFETY: the regions are locked.
                area = unsafe { paging::user_area(self.root, address) };
            }
            if area == paging::Area::LargePage {
                address = round_down(address, LARGE_PAGE) + LARGE_PAGE;
                continue;
            }
            let frame = match region.memory.find(page) {
                Ok(frame) => frame,
                // Only memory that is filled on first touch has holes, and it
                // has no large pages, for which `area` matters.
                Err(empty) => {
                    address += empty * PAGE;
                    continue;
                }
            };
            let large = contiguous
                && area == paging::Area::Empty
                && (address | frame.physical).is_multiple_of(LARGE_PAGE)
                && end - address >= LARGE_PAGE;
            let flags = paging::user_flags(
                region.protection.write,
                region.protection.execute,
                frame.mode,
            );
            // SAFETY: the regions are locked; the region keeps the frame.
            unsafe {
                paging::map_user(
                    self.root,
                    address,
                    frame.physical,
                    flags,
                    large,
                    &mut || self.new_table(),
                )?;
            }
            address += if large { LARGE_PAGE } else { PAGE };
        }
        Ok(())
    }

    /// Drops all translations of a range everywhere.
    fn clear(&self, regions: &mut Regions, start: u64, end: u64) {
        // SAFETY: the regions are locked, borders were split before.
        unsafe { paging::unmap_user(self.root, start, end, &mut regions.unlinked) };
        self.forget(regions, start, end);
    }

    /// Makes processors forget translations of a range that have been removed
    /// from the tables.
    fn forget(&self, regions: &mut Regions, start: u64, end: u64) {
        if regions.unlinked.len() < UNLINKED_LIMIT {
            tlb::shootdown(self, start, end);
        } else {
            tlb::shootdown_all(self);
            self.free_unlinked(regions);
        }
    }

    /// Frees tables that no processor can reach any more.
    fn free_unlinked(&self, regions: &mut Regions) {
        for table in regions.unlinked.drain(..) {
            // SAFETY: unlinked, and no processor remembers it.
            unsafe { frames::free(table, 0) };
            self.account.release(PAGE);
        }
    }

    /// The domain pays for one more region.
    fn pay_region(&self, regions: &Regions) -> Result<Charge> {
        if regions.map.len() >= REGION_LIMIT {
            return Err(Error::Full);
        }
        Charge::new(&self.account, REGION_COST)
    }

    /// Makes `start` and `end` borders of regions and of large pages. Changes
    /// nothing if the domain cannot pay for the additional regions.
    fn cut(&self, regions: &mut Regions, start: u64, end: u64) -> Result<()> {
        let mut parts = [(start, None), (end, None)];
        for (at, charge) in &mut parts {
            let before = regions.map.range(..*at).next_back();
            if before.is_some_and(|(_, region)| region.end > *at) {
                *charge = Some(self.pay_region(regions)?);
            }
        }
        for at in [start, end] {
            // SAFETY: the regions are locked.
            let divides = !at.is_multiple_of(LARGE_PAGE)
                && at < USER_END
                && unsafe { paging::user_area(self.root, at) } == paging::Area::LargePage;
            if divides {
                // Never replaced in place: a processor that sees both page
                // sizes at once may stop with a machine check. The rest comes
                // back as small pages when it is touched.
                let large = round_down(at, LARGE_PAGE);
                self.clear(regions, large, large + LARGE_PAGE);
            }
        }
        for (at, charge) in parts {
            if let Some(charge) = charge
                && let Some((&base, region)) = regions.map.range_mut(..at).next_back()
            {
                let upper = Region {
                    end: region.end,
                    memory: region.memory.clone(),
                    page: region.page + (at - base) / PAGE,
                    protection: region.protection,
                    limit: region.limit,
                    lease: region.lease.clone(),
                    going: false,
                    _charge: charge,
                };
                region.end = at;
                regions.map.insert(at, upper);
            }
        }
        Ok(())
    }

    /// Removes whole regions between two borders; returns whether any existed.
    fn remove(&self, regions: &mut Regions, start: u64, end: u64) -> bool {
        if regions.map.range(start..end).next().is_none() {
            return false;
        }
        self.clear(regions, start, end);
        // Only now the memory may go.
        regions
            .map
            .extract_if(start..end, |_, _| true)
            .for_each(drop);
        true
    }

    fn check_range(address: u64, len: u64) -> Result<u64> {
        if !address.is_multiple_of(PAGE) || len == 0 {
            return Err(Error::Invalid);
        }
        match address.checked_add(round_up(len, PAGE)) {
            Some(end) if end <= USER_END && address >= USER_BASE => Ok(end),
            _ => Err(Error::Invalid),
        }
    }

    pub fn unmap(&self, address: u64, len: u64) -> Result<()> {
        let end = Self::check_range(address, len)?;
        let mut regions = self.regions.lock();
        // `cut` looks into the tables, which are gone then.
        if regions.closed {
            return Err(Error::BadState);
        }
        self.cut(&mut regions, address, end)?;
        if self.remove(&mut regions, address, end) {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    pub fn protect(&self, address: u64, len: u64, protection: Protection) -> Result<()> {
        if protection.write && protection.execute {
            return Err(Error::Invalid);
        }
        let end = Self::check_range(address, len)?;
        let mut regions = self.regions.lock();
        // The whole range must be mapped and allow it, before any change.
        let mut covered = address;
        let first = regions
            .map
            .range(..=address)
            .next_back()
            .map_or(address, |(&b, _)| b);
        for (&base, region) in regions.map.range(first..end) {
            if region.end <= address {
                continue;
            }
            if base > covered {
                return Err(Error::NotFound);
            }
            if !protection.within(region.limit) {
                return Err(Error::Denied);
            }
            covered = region.end;
        }
        if covered < end {
            return Err(Error::NotFound);
        }
        self.cut(&mut regions, address, end)?;
        if protection.is_none() {
            self.clear(&mut regions, address, end);
        }
        for (&base, region) in regions.map.range_mut(address..end) {
            let hidden = region.protection.is_none();
            region.protection = protection;
            if hidden {
                // Without room for a table the pages come when they are
                // touched. The change is complete either way, and others
                // must forget what they know of the regions before this one.
                let _ = self.populate(base, region, base, region.end);
            } else if !protection.is_none() {
                let mode = region
                    .memory
                    .frame(region.page)
                    .map_or(Default::default(), |f| paging::cache_bits(f.mode));
                let flags = paging::user_flags(
                    protection.write,
                    protection.execute,
                    synordel_abi::CacheMode::WriteBack,
                ) | mode;
                // SAFETY: the regions are locked, borders were cut.
                unsafe { paging::protect_user(self.root, base, region.end, flags) };
            }
        }
        if !protection.is_none() {
            tlb::shootdown(self, address, end);
        }
        Ok(())
    }

    /// Handles a page fault: fills memory on first touch.
    pub fn fault(&self, address: u64, access: Access) -> Result<()> {
        let page_address = round_down(address, PAGE);
        let regions = self.regions.lock();
        let (&base, region) = regions
            .map
            .range(..=address)
            .next_back()
            .ok_or(Error::Fault)?;
        if address >= region.end || !region.protection.allows(access) {
            return Err(Error::Fault);
        }
        region
            .memory
            .commit(region.page + (page_address - base) / PAGE)?;
        let window = round_down(address, AROUND);
        let start = window.max(base);
        let end = (window + AROUND).min(region.end);
        self.populate(base, region, start, end)?;
        // The entry may have been present with fewer rights in our TLB.
        cpu::invlpg(address);
        Ok(())
    }

    /// Physical address of a readable word, the identity of a futex, and the
    /// memory that keeps this address from getting another meaning.
    pub fn resolve(&self, address: u64) -> Result<(u64, Arc<Memory>)> {
        let regions = self.regions.lock();
        let (&base, region) = regions
            .map
            .range(..=address)
            .next_back()
            .ok_or(Error::Fault)?;
        if address >= region.end || !region.protection.read || !region.memory.is_ram() {
            return Err(Error::Fault);
        }
        let frame = region
            .memory
            .commit(region.page + (address - base) / PAGE)?;
        Ok((frame.physical + address % PAGE, region.memory.clone()))
    }

    /// Holds up every change of the address space, for the self-test.
    pub fn hold(&self) -> impl Sized + '_ {
        self.regions.lock()
    }

    /// Whether a processor finds a translation, for the self-test.
    pub fn is_present(&self, address: u64) -> bool {
        let _regions = self.regions.lock();
        paging::translate(self.root, address).is_some()
    }

    /// Unmaps everything whose lease was revoked, with one shootdown for all
    /// of it: how many mappings there are is up to the borrower.
    pub fn drop_revoked(&self) {
        let mut regions = self.regions.lock();
        let Regions { map, unlinked, .. } = &mut *regions;
        let mut span: Option<(u64, u64)> = None;
        for (&base, region) in map.iter_mut() {
            if region.lease.as_ref().is_some_and(|l| l.is_revoked()) {
                region.going = true;
                // SAFETY: the regions are locked, and a region's borders are
                // borders of large pages.
                unsafe { paging::unmap_user(self.root, base, region.end, unlinked) };
                let start = span.map_or(base, |(start, _)| start);
                span = Some((start, region.end));
            }
        }
        let Some((start, end)) = span else { return };
        self.forget(&mut regions, start, end);
        // Only now the memory may go. By the mark, not by the lease: more may
        // have been revoked meanwhile, whose translations are still there.
        regions
            .map
            .extract_if(start..end, |_, region| region.going)
            .for_each(drop);
    }

    /// Ends the address space. None of its threads runs in it any more.
    pub fn close(&self) {
        let mut regions = self.regions.lock();
        if core::mem::replace(&mut regions.closed, true) {
            return;
        }
        tlb::retire(self);
        let old = core::mem::take(&mut regions.map);
        // SAFETY: `retire` made every processor leave.
        let tables = unsafe { paging::free_user_root(self.root) };
        self.account.release(tables * PAGE);
        self.free_unlinked(&mut regions);
        drop(regions);
        drop(old);
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        debug_assert_eq!(self.processors.load(Ordering::SeqCst), 0);
        // Domains that never ran are not closed explicitly.
        let mut regions = self.regions.lock();
        if !regions.closed {
            // SAFETY: no thread ever ran here, so no processor loaded it.
            let tables = unsafe { paging::free_user_root(self.root) };
            self.account.release(tables * PAGE);
            self.free_unlinked(&mut regions);
        }
    }
}

impl Regions {
    fn is_free(&self, start: u64, end: u64) -> bool {
        self.map
            .range(..end)
            .next_back()
            .is_none_or(|(_, r)| r.end <= start)
    }

    /// Finds a gap with an unmapped page on both sides. `phase`: desired
    /// address modulo the large page size.
    fn find(&self, len: u64, phase: Option<u64>) -> Option<u64> {
        let place = |from: u64| match phase {
            None => from,
            Some(phase) => {
                let candidate = round_down(from, LARGE_PAGE) + phase;
                if candidate < from {
                    candidate + LARGE_PAGE
                } else {
                    candidate
                }
            }
        };
        let search = |from: u64, until: u64| {
            let mut candidate = place(from);
            // The region that contains or precedes the start.
            if let Some((_, r)) = self.map.range(..=candidate).next_back()
                && r.end + PAGE > candidate
            {
                candidate = place(r.end + PAGE);
            }
            for (&base, region) in self.map.range(candidate..) {
                if candidate.checked_add(len + PAGE)? <= base {
                    break;
                }
                candidate = place(region.end + PAGE);
            }
            (candidate.checked_add(len)? <= until).then_some(candidate)
        };
        search(self.cursor, USER_END).or_else(|| search(USER_BASE, USER_END))
    }
}
