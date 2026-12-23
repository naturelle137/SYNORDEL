//! TLB shootdown: makes other processors forget translations.

use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use super::aspace::AddressSpace;
use super::{PAGE, paging};
use crate::arch::percpu::{self, PerCpu, Pinned};
use crate::arch::{apic, cpu, trap};

/// Beyond this many pages a full flush is cheaper.
const SINGLE_LIMIT: u64 = 32;

const FLUSH: u8 = 0;
/// The address space ends: stop using its tables.
const LEAVE: u8 = 1;

struct Slot {
    space: AtomicU64,
    start: AtomicU64,
    end: AtomicU64,
    action: AtomicU8,
    /// Processors that have not finished yet.
    pending: AtomicU64,
}

static SLOTS: [Slot; 64] = [const {
    Slot {
        space: AtomicU64::new(0),
        start: AtomicU64::new(0),
        end: AtomicU64::new(0),
        action: AtomicU8::new(FLUSH),
        pending: AtomicU64::new(0),
    }
}; 64];
static BUSY: AtomicU64 = AtomicU64::new(0);

fn flush_local(start: u64, end: u64) {
    if (end - start) / PAGE > SINGLE_LIMIT {
        // SAFETY: reloading the same tables only drops translations.
        unsafe { cpu::write_cr3(cpu::read_cr3()) };
    } else {
        for page in (start..end).step_by(PAGE as usize) {
            cpu::invlpg(page);
        }
    }
}

/// Stops using the address space on the calling processor (interrupts off).
fn leave_local(this: &PerCpu, space: *const AddressSpace) {
    if core::ptr::eq(this.space.load(Ordering::Relaxed), space) {
        paging::load_kernel();
        this.space.store(core::ptr::null_mut(), Ordering::Relaxed);
        // SAFETY: the initiator keeps the address space until we are done.
        unsafe { (*space).processors.fetch_and(!this.bit(), Ordering::SeqCst) };
    }
}

/// Handles all requests for this processor; interrupts are off.
pub fn serve(this: &PerCpu) {
    let mut requests = this.tlb_requests.swap(0, Ordering::AcqRel);
    while requests != 0 {
        let slot = &SLOTS[requests.trailing_zeros() as usize];
        requests &= requests - 1;
        let space = slot.space.load(Ordering::Relaxed) as *const AddressSpace;
        if slot.action.load(Ordering::Relaxed) == LEAVE {
            leave_local(this, space);
        } else if core::ptr::eq(this.space.load(Ordering::Relaxed), space) {
            flush_local(slot.start.load(Ordering::Relaxed), slot.end.load(Ordering::Relaxed));
        }
        slot.pending.fetch_and(!this.bit(), Ordering::Release);
    }
}

fn claim() -> usize {
    loop {
        let busy = BUSY.load(Ordering::Relaxed);
        let free = (!busy).trailing_zeros();
        if free < 64 {
            if BUSY
                .compare_exchange_weak(busy, busy | 1 << free, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return free as usize;
            }
        } else {
            cpu::pause();
        }
    }
}

/// Runs the request on all processors that use the address space and waits.
/// Interrupts must be on: two initiators would wait for each other otherwise.
fn request(space: &AddressSpace, start: u64, end: u64, action: u8) {
    debug_assert!(cpu::interrupts_enabled(), "TLB shootdown with interrupts off");
    let targets = {
        let pinned = Pinned::new();
        let this = pinned.cpu();
        // Pairs with the switch path, which sets its bit before it loads the
        // tables: either we see the bit or it sees the new entries.
        let users = space.processors.load(Ordering::SeqCst);
        if users & this.bit() != 0 {
            if action == LEAVE {
                leave_local(this, space);
            } else {
                flush_local(start, end);
            }
        }
        users & !this.bit()
    };
    if targets == 0 {
        return;
    }
    let number = claim();
    let slot = &SLOTS[number];
    slot.space.store(core::ptr::from_ref(space) as u64, Ordering::Relaxed);
    slot.start.store(start, Ordering::Relaxed);
    slot.end.store(end, Ordering::Relaxed);
    slot.action.store(action, Ordering::Relaxed);
    slot.pending.store(targets, Ordering::Release);
    let mut left = targets;
    while left != 0 {
        let id = left.trailing_zeros() as usize;
        left &= left - 1;
        if let Some(target) = percpu::get(id) {
            target.tlb_requests.fetch_or(1 << number, Ordering::AcqRel);
            apic::send(target, trap::TLB);
        }
    }
    while slot.pending.load(Ordering::Acquire) != 0 {
        cpu::pause();
    }
    BUSY.fetch_and(!(1 << number), Ordering::Release);
}

/// Forgets the translations of a range on every processor.
pub fn shootdown(space: &AddressSpace, start: u64, end: u64) {
    request(space, start, end, FLUSH);
}

/// After this no processor uses the tables of `space`. All its threads have
/// ended, but idle processors may still have it loaded.
pub fn retire(space: &AddressSpace) {
    request(space, 0, 0, LEAVE);
}
