//! Frames, heap, memory objects, page tables.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use synordel_abi::Error;

use super::{Done, NORMAL, Outcome, check, ok, spawn};
use crate::arch::time;
use crate::mm::aspace::{Access, AddressSpace, Placement, Protection};
use crate::mm::memory::{Account, Memory};
use crate::mm::{LARGE_PAGE, PAGE, frames, heap as kernel_heap, physical_to_virtual};
use crate::object::lease::{Lease, LeaseNode};
use crate::random;

const RW: Protection = Protection {
    read: true,
    write: true,
    execute: false,
};
const RO: Protection = Protection {
    read: true,
    write: false,
    execute: false,
};
const ANYWHERE: Placement = Placement {
    address: 0,
    fixed: false,
};

/// Small deterministic generator for stress loops.
pub struct Sequence(pub u64);

impl Sequence {
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

pub fn frames() -> Outcome {
    let before = ok!(frames::verify());
    let mut held: Vec<(u64, usize)> = Vec::new();
    let mut random = Sequence(0x5eed);
    held.reserve(512);
    let start = ok!(frames::verify());
    let mut taken = 0;
    for round in 0..4000u64 {
        if held.len() < 400 && random.below(3) != 0 {
            let order = random.below(6) as usize;
            let Some(block) = frames::allocate(order) else {
                return Err("out of frames");
            };
            check!(block.is_multiple_of(PAGE << order));
            // SAFETY: just allocated.
            unsafe {
                physical_to_virtual(block)
                    .cast::<u64>()
                    .write(block ^ round)
            };
            check!(
                held.iter()
                    .all(|(b, o)| block + (PAGE << order) <= *b || *b + (PAGE << o) <= block)
            );
            held.push((block, order));
            taken += 1u64 << order;
        } else if !held.is_empty() {
            let (block, order) = held.swap_remove(random.below(held.len() as u64) as usize);
            // SAFETY: allocated above, freed once.
            unsafe { frames::free(block, order) };
            taken -= 1 << order;
        }
        if round % 500 == 0 {
            check!(ok!(frames::verify()) == start - taken);
        }
    }
    for (block, order) in held {
        // SAFETY: as above.
        unsafe { frames::free(block, order) };
    }
    check!(ok!(frames::verify()) == before);
    Ok(())
}

pub fn contiguous() -> Outcome {
    let before = frames::usage().free;
    for count in [1u64, 3, 17, 513, 4097] {
        let block = ok!(frames::allocate_contiguous(count));
        check!(frames::usage().free == before - count * PAGE);
        // SAFETY: allocated above.
        unsafe { frames::free_contiguous(block, count) };
        check!(frames::usage().free == before);
    }
    check!(frames::allocate_contiguous(1 << 40).is_err());
    ok!(frames::verify());
    Ok(())
}

pub fn heap() -> Outcome {
    let before = kernel_heap::held();
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut random = Sequence(77);
    for _ in 0..20_000 {
        if held.len() < 500 && random.below(2) == 0 {
            let len = match random.below(20) {
                0 => random.below(40_000),
                1..=4 => random.below(4000),
                _ => random.below(300),
            } as usize;
            let fill = (len % 251) as u8;
            held.push(alloc::vec![fill; len]);
        } else if !held.is_empty() {
            let block = held.swap_remove(random.below(held.len() as u64) as usize);
            check!(block.iter().all(|b| *b == (block.len() % 251) as u8));
        }
    }
    held.clear();
    held.shrink_to_fit();
    // At most one empty slab per size class stays.
    check!(kernel_heap::held() <= before + 14 * 8 * PAGE);
    Ok(())
}

pub fn heap_parallel() -> Outcome {
    let done = Done::default();
    for _ in 0..8 {
        spawn(
            |done: &Done| {
                let mut random = Sequence(crate::arch::cpu::rdtsc() | 1);
                let mut held: Vec<Vec<u64>> = Vec::new();
                for round in 0..20_000 {
                    if held.len() < 50 && random.below(2) == 0 {
                        held.push(alloc::vec![round; random.below(60) as usize]);
                    } else if let Some(block) = held.pop() {
                        let first = block.first().copied();
                        assert!(block.iter().all(|w| Some(*w) == first), "heap corrupted");
                    }
                }
                done.mark();
            },
            &done,
            NORMAL,
            0,
        )?;
    }
    done.wait(8)
}

pub fn object() -> Outcome {
    let account = Arc::new(Account::new(0));
    let free = frames::usage().free;
    {
        let memory = ok!(Memory::new(3 * PAGE + 1, false, &account));
        check!(memory.size() == 4 * PAGE);
        check!(memory.frame(2).is_none());
        let used = account.used();
        ok!(memory.write(2 * PAGE - 2, b"abcd"));
        // Two pages, and the list of the frames with the first one.
        check!(account.used() == used + 2 * PAGE + 4 * 8);
        let mut bytes = [1; 6];
        ok!(memory.read(2 * PAGE - 3, &mut bytes));
        check!(&bytes == b"\0abcd\0");
        check!(memory.write(4 * PAGE - 1, b"ab") == Err(Error::Invalid));

        let slice = ok!(memory.slice(PAGE, 2 * PAGE));
        ok!(slice.write(0, b"xy"));
        let mut bytes = [0; 2];
        ok!(memory.read(PAGE, &mut bytes));
        check!(&bytes == b"xy");
        let inner = ok!(slice.slice(PAGE, PAGE));
        ok!(inner.read(0, &mut bytes));
        check!(&bytes == b"cd");
        check!(slice.slice(PAGE, 2 * PAGE).is_err());
        check!(slice.slice(1, PAGE).is_err());
        drop(memory);
        // The slice keeps the pages.
        ok!(inner.read(0, &mut bytes));
        check!(&bytes == b"cd");
    }
    check!(account.used() == 0);
    // Heap slabs may have grown.
    check!(frames::usage().free + 16 * PAGE >= free);

    let (memory, address) = ok!(Memory::new_dma(5 * PAGE, &account));
    check!(memory.contiguous() == Some(address));
    ok!(memory.write(4 * PAGE, b"z"));
    // SAFETY: the memory object keeps the frames.
    check!(unsafe { *physical_to_virtual(address + 4 * PAGE) } == b'z');
    drop(memory);
    check!(account.used() == 0);
    Ok(())
}

pub fn budget() -> Outcome {
    let account = Arc::new(Account::new(10 * PAGE));
    let memory = ok!(Memory::new(20 * PAGE, false, &account));
    let mut committed = 0;
    while memory.commit(committed).is_ok() {
        committed += 1;
    }
    check!(committed == 9);
    check!(Memory::new(2 * PAGE, true, &account).is_err());
    drop(memory);
    check!(account.used() == 0);
    ok!(Memory::new(9 * PAGE, true, &account));
    check!(account.used() == 0);
    check!(Memory::new(u64::MAX, false, &account).is_err());
    check!(Memory::new(0, false, &account).is_err());
    Ok(())
}

pub fn mapping() -> Outcome {
    let account = Arc::new(Account::new(0));
    {
        let space = ok!(AddressSpace::new(account.clone()));
        let memory = ok!(Memory::new(8 * PAGE, false, &account));
        ok!(memory.commit(1));
        let map = |offset, len, placement, protection| {
            space.map(memory.clone(), offset, len, placement, protection, RW, None)
        };
        let at = ok!(map(0, 8 * PAGE, ANYWHERE, RW));
        check!(space.resolve(at + PAGE + 5).is_ok());
        // First touch allocates, forbidden access fails.
        check!(memory.frame(4).is_none());
        ok!(space.fault(at + 4 * PAGE, Access::Write));
        check!(memory.frame(4).is_some());
        check!(space.fault(at, Access::Execute) == Err(Error::Fault));
        check!(space.fault(at + 8 * PAGE, Access::Read) == Err(Error::Fault));
        check!(space.fault(at - 1, Access::Read) == Err(Error::Fault));

        // Rights: W^X, the limit of the capability.
        let wx = Protection {
            read: true,
            write: true,
            execute: true,
        };
        check!(map(0, PAGE, ANYWHERE, wx) == Err(Error::Invalid));
        let x = Protection {
            read: true,
            write: false,
            execute: true,
        };
        check!(map(0, PAGE, ANYWHERE, x) == Err(Error::Denied));
        check!(space.protect(at, PAGE, x) == Err(Error::Denied));

        // Protect the middle, then punch a hole.
        ok!(space.protect(at + 2 * PAGE, 3 * PAGE, RO));
        check!(space.fault(at + 4 * PAGE, Access::Write) == Err(Error::Fault));
        ok!(space.fault(at + 4 * PAGE, Access::Read));
        ok!(space.fault(at + 5 * PAGE, Access::Write));
        ok!(space.unmap(at + 3 * PAGE, PAGE));
        check!(space.fault(at + 3 * PAGE, Access::Read) == Err(Error::Fault));
        check!(space.protect(at, 8 * PAGE, RO) == Err(Error::NotFound));
        check!(space.unmap(at + 3 * PAGE, PAGE) == Err(Error::NotFound));

        // Fixed placement.
        let fixed = |address| Placement {
            address,
            fixed: true,
        };
        check!(map(0, 2 * PAGE, fixed(at + 2 * PAGE), RW) == Err(Error::Exists));
        ok!(map(0, PAGE, fixed(at + 3 * PAGE), RO));
        check!(map(0, PAGE, fixed(0), RW) == Err(Error::Invalid));
        check!(map(0, PAGE, fixed(at + 1), RW) == Err(Error::Invalid));
        check!(map(0, PAGE, fixed(synordel_abi::USER_END), RW) == Err(Error::Invalid));
        check!(map(8 * PAGE, PAGE, ANYWHERE, RW) == Err(Error::Invalid));
        // A hint that is taken leads somewhere else.
        let other = ok!(map(
            0,
            PAGE,
            Placement {
                address: at,
                fixed: false
            },
            RW
        ));
        check!(other != at);

        // No access at all and back.
        ok!(space.protect(at, 2 * PAGE, Protection::default()));
        check!(space.fault(at, Access::Read) == Err(Error::Fault));
        ok!(space.protect(at, 2 * PAGE, RW));
        ok!(space.fault(at, Access::Read));
        ok!(space.unmap(at, 8 * PAGE));
        space.close();
        check!(map(0, PAGE, ANYWHERE, RW) == Err(Error::BadState));
    }
    check!(account.used() == 0);
    Ok(())
}

/// Changing the rights of a range takes effect even if there is no memory
/// left for the tables of a part of it.
pub fn protect_without_memory() -> Outcome {
    let account = Arc::new(Account::new(64 * PAGE));
    let space = ok!(AddressSpace::new(account.clone()));
    let memory = ok!(Memory::new(2 * PAGE, true, &account));
    // The second page of the memory is the first one of another table.
    let border = 0x4000_0000;
    let fixed = Placement {
        address: border - PAGE,
        fixed: true,
    };
    let at = ok!(space.map(memory.clone(), 0, 2 * PAGE, fixed, RW, RW, None));
    ok!(space.protect(border, PAGE, Protection::default()));
    let mut taken = Vec::new();
    while let Ok(memory) = Memory::new(PAGE, true, &account) {
        taken.push(memory);
    }
    let before = space.generation.load(Ordering::SeqCst);
    ok!(space.protect(at, 2 * PAGE, RO));
    // The processors were told to forget the first page.
    check!(space.generation.load(Ordering::SeqCst) > before);
    check!(space.fault(at, Access::Write) == Err(Error::Fault));
    check!(space.fault(border, Access::Write) == Err(Error::Fault));
    taken.clear();
    ok!(space.fault(border, Access::Read));
    space.close();
    drop(memory);
    check!(account.used() == 0);
    Ok(())
}

/// Mapping much memory that is still empty takes no time worth mentioning:
/// nobody else can change the address space meanwhile.
pub fn empty_mapping() -> Outcome {
    let account = Arc::new(Account::new(0));
    let space = ok!(AddressSpace::new(account.clone()));
    let size = 1 << 38;
    let memory = ok!(Memory::new(size, false, &account));
    // Around the borders of the parts in which frames are recorded.
    let filled = [0, 511, 512, 1024 * 512 - 1, size / PAGE - 1];
    for page in filled {
        ok!(memory.commit(page));
    }
    let map = |offset| {
        space.map(
            memory.clone(),
            offset,
            size - offset,
            ANYWHERE,
            RW,
            RW,
            None,
        )
    };
    let mut best = u64::MAX;
    for offset in [0, PAGE, 511 * PAGE] {
        let start = time::now();
        let at = ok!(map(offset));
        best = best.min(time::now() - start);
        for page in filled {
            if let Some(place) = (page * PAGE).checked_sub(offset) {
                check!(space.is_present(at + place));
            }
        }
        check!(!space.is_present(at + 600 * PAGE));
    }
    crate::log!("bench map-256-gib-empty {best} ns");
    space.close();
    Ok(())
}

/// Mappings cost something, however many of them show the same memory.
pub fn region_budget() -> Outcome {
    let account = Arc::new(Account::new(16 * PAGE));
    let space = ok!(AddressSpace::new(account.clone()));
    let memory = ok!(Memory::new(3 * PAGE, true, &account));
    let map = || space.map(memory.clone(), 0, 3 * PAGE, ANYWHERE, RW, RW, None);
    let first = ok!(map());
    let mut last = first;
    let mut count = 1;
    let error = loop {
        match map() {
            Ok(address) => last = address,
            Err(error) => break error,
        }
        count += 1;
        check!(count < 10_000);
    };
    check!(error == Error::NoMemory);
    // Nothing is divided without the budget for the parts, and nothing has
    // changed then.
    let middle = first + PAGE;
    check!(space.unmap(middle, PAGE) == Err(Error::NoMemory));
    check!(space.protect(middle, PAGE, RO) == Err(Error::NoMemory));
    ok!(space.unmap(last, 3 * PAGE));
    ok!(space.fault(middle, Access::Write));
    ok!(space.unmap(first, last - first));
    let first = ok!(map());
    ok!(space.unmap(first + PAGE, PAGE));
    space.close();
    drop(memory);
    check!(account.used() == 0);
    Ok(())
}

pub fn large_pages() -> Outcome {
    let account = Arc::new(Account::new(0));
    {
        let space = ok!(AddressSpace::new(account.clone()));
        let (memory, address) = ok!(Memory::new_dma(3 * LARGE_PAGE, &account));
        let tables = account.used();
        let at = ok!(space.map(memory.clone(), 0, 3 * LARGE_PAGE, ANYWHERE, RW, RW, None));
        check!(at % LARGE_PAGE == address % LARGE_PAGE);
        // Two tables on the way to large pages, nothing below.
        check!(account.used() <= tables + 3 * PAGE);
        // Partial changes split them.
        ok!(space.unmap(at + LARGE_PAGE + 5 * PAGE, PAGE));
        let (physical, _) = ok!(space.resolve(at + LARGE_PAGE + 4 * PAGE));
        check!(physical == address + LARGE_PAGE + 4 * PAGE);
        check!(space.resolve(at + LARGE_PAGE + 5 * PAGE).is_err());
        ok!(space.protect(at + PAGE, PAGE, RO));
        check!(space.fault(at + PAGE, Access::Write).is_err());
        ok!(space.fault(at + 2 * PAGE, Access::Write));
        ok!(space.unmap(at, 3 * LARGE_PAGE));
        space.close();
    }
    check!(account.used() == 0);
    Ok(())
}

/// Random operations compared with a simple model, one entry per page.
pub fn random_mappings() -> Outcome {
    const PAGES: u64 = 600;
    let account = Arc::new(Account::new(0));
    {
        let space = ok!(AddressSpace::new(account.clone()));
        let base = 0x4000_0000 - 300 * PAGE;
        let memory = ok!(Memory::new(64 * PAGE, false, &account));
        // (page of the memory, writable) per address.
        let mut model: Vec<Option<(u64, bool)>> = alloc::vec![None; PAGES as usize];
        let mut random = Sequence(random::u64() | 1);
        for _ in 0..3000 {
            let start = random.below(PAGES);
            let len = 1 + random.below(24.min(PAGES - start));
            let range = start as usize..(start + len) as usize;
            let address = base + start * PAGE;
            match random.below(4) {
                0 => {
                    let page = random.below(64 - len.min(63));
                    let len = len.min(64 - page);
                    let range = start as usize..(start + len) as usize;
                    let placement = Placement {
                        address,
                        fixed: true,
                    };
                    let result = space.map(
                        memory.clone(),
                        page * PAGE,
                        len * PAGE,
                        placement,
                        RW,
                        RW,
                        None,
                    );
                    if model[range.clone()].iter().any(Option::is_some) {
                        check!(result == Err(Error::Exists));
                    } else {
                        check!(result == Ok(address));
                        for (index, entry) in model[range].iter_mut().enumerate() {
                            *entry = Some((page + index as u64, true));
                        }
                    }
                }
                1 => {
                    let result = space.unmap(address, len * PAGE);
                    check!(result.is_ok() == model[range.clone()].iter().any(Option::is_some));
                    model[range].fill(None);
                }
                2 => {
                    let write = random.below(2) == 0;
                    let result = space.protect(address, len * PAGE, if write { RW } else { RO });
                    let complete = model[range.clone()].iter().all(Option::is_some);
                    check!(result.is_ok() == complete);
                    if complete {
                        model[range].iter_mut().flatten().for_each(|e| e.1 = write);
                    }
                }
                _ => {
                    let entry = model[start as usize];
                    let write = space.fault(address, Access::Write);
                    check!(write.is_ok() == entry.is_some_and(|e| e.1));
                    let read = space.resolve(address);
                    check!(read.is_ok() == entry.is_some());
                    if let (Ok((physical, _)), Some((page, _))) = (read, entry) {
                        check!(memory.frame(page).is_some_and(|f| f.physical == physical));
                    }
                }
            }
        }
        space.close();
    }
    check!(account.used() == 0);
    Ok(())
}

/// The list of the frames of 2 MiB comes with the first of them and is paid
/// for, small memory only for what it can hold.
pub fn frame_lists() -> Outcome {
    let account = Arc::new(Account::new(0));
    let memory = ok!(Memory::new(2 * LARGE_PAGE, false, &account));
    let empty = account.used();
    ok!(memory.commit(0));
    check!(account.used() == empty + PAGE + 512 * 8);
    ok!(memory.commit(1));
    check!(account.used() == empty + 2 * PAGE + 512 * 8);
    ok!(memory.commit(512));
    check!(account.used() == empty + 3 * PAGE + 2 * 512 * 8);
    drop(memory);
    check!(account.used() == 0);
    let small = ok!(Memory::new(3 * PAGE, true, &account));
    check!(account.used() == 8 + 3 * PAGE + 3 * 8);
    drop(small);
    check!(account.used() == 0);
    // Without room for the list there is no page either.
    let account = Arc::new(Account::new(PAGE + 64));
    let memory = ok!(Memory::new(LARGE_PAGE, false, &account));
    let empty = account.used();
    check!(memory.commit(0).err() == Some(Error::NoMemory));
    check!(account.used() == empty);
    Ok(())
}

/// A revocation takes all mappings of an address space back with one
/// shootdown, however many there are, and leaves the others.
pub fn revoke_batch() -> Outcome {
    const MAPPINGS: usize = 500;
    let account = Arc::new(Account::new(0));
    let space = ok!(AddressSpace::new(account.clone()));
    let memory = ok!(Memory::new(PAGE, true, &account));
    let node = ok!(LeaseNode::new(None, &account));
    let control = ok!(Lease::new(node.clone()));
    let map = |lease| space.map(memory.clone(), 0, PAGE, ANYWHERE, RO, RO, lease);
    let kept = ok!(map(None));
    let mut mapped = Vec::new();
    for _ in 0..MAPPINGS {
        mapped.push(ok!(map(Some(node.clone()))));
    }
    let before = space.generation.load(Ordering::SeqCst);
    control.revoke();
    check!(space.generation.load(Ordering::SeqCst) == before + 1);
    check!(mapped.iter().all(|a| !space.is_present(*a)));
    check!(space.is_present(kept));
    check!(space.fault(mapped[MAPPINGS / 2], Access::Read) == Err(Error::Fault));
    space.close();
    Ok(())
}
