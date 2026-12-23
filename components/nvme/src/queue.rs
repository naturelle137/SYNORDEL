//! One pair of submission and completion queue with the commands that are
//! under way.

use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_rt::Mapping;
use synordel_rt::sync::{Notify, OneshotReceiver, OneshotSender, oneshot};

use crate::registers::{Command, PAGE, Registers, Status};

const SUBMISSION: usize = 64;
const COMPLETION: usize = 16;
/// Addresses in a list of pages. With the page in the command itself this is
/// enough for transfers of 2 MiB.
const LIST: usize = PAGE / 8;

/// Dword 0 of the completion, or the error of the device.
pub type Answer = Result<u32, Status>;

pub struct Queue {
    number: u16,
    entries: u16,
    memory: Mapping,
    /// Address of `memory` for the device.
    bus: u64,
    state: RefCell<State>,
    /// A slot has become free.
    released: Notify,
}

#[derive(Default)]
struct State {
    /// Next entry of the submission queue to fill.
    tail: u16,
    /// Next entry of the completion queue to read.
    head: u16,
    /// Value of the phase bit in completions that are new.
    phase: bool,
    slots: Vec<Slot>,
    free: Vec<u16>,
}

/// Place for one command under way. Its index is the lower half of the
/// command's number, its generation the upper one, so that a completion for
/// an earlier command is noticed.
#[derive(Default)]
struct Slot {
    generation: u8,
    waiting: Option<OneshotSender<Answer>>,
}

impl Queue {
    /// Memory for a queue with `entries` entries.
    pub const fn size(entries: u16) -> usize {
        Self::lists(entries) + Self::slots(entries) as usize * PAGE
    }

    /// One entry stays empty, or a full queue would look like an empty one.
    const fn slots(entries: u16) -> u16 {
        entries - 1
    }

    const fn completions(entries: u16) -> usize {
        (entries as usize * SUBMISSION).next_multiple_of(PAGE)
    }

    const fn lists(entries: u16) -> usize {
        Self::completions(entries) + (entries as usize * COMPLETION).next_multiple_of(PAGE)
    }

    /// `entries` is at most 256; `memory` has the size above and lies at `bus`
    /// for the device.
    pub fn new(number: u16, entries: u16, memory: Mapping, bus: u64) -> Queue {
        assert!((2..=256).contains(&entries) && memory.len() >= Self::size(entries));
        let queue = Queue {
            number,
            entries,
            memory,
            bus,
            state: RefCell::default(),
            released: Notify::new(),
        };
        queue.reset();
        queue
    }

    pub fn number(&self) -> u16 {
        self.number
    }

    pub fn entries(&self) -> u16 {
        self.entries
    }

    /// Commands that can be under way at once.
    pub fn depth(&self) -> u16 {
        Self::slots(self.entries)
    }

    pub fn submission_address(&self) -> u64 {
        self.bus
    }

    pub fn completion_address(&self) -> u64 {
        self.bus + Self::completions(self.entries) as u64
    }

    /// Back to the start, while the device does not use the queue. Whoever
    /// waits for an answer learns that there will be none.
    pub fn reset(&self) {
        let start = Self::completions(self.entries);
        for at in (start..Self::lists(self.entries)).step_by(8) {
            self.memory.register::<u64>(at).write(0);
        }
        let old = {
            let mut state = self.state.borrow_mut();
            let slots = Self::slots(self.entries);
            state.tail = 0;
            state.head = 0;
            state.phase = true;
            state.free = (0..slots).rev().collect();
            let mut old = Vec::new();
            state.slots.resize_with(slots.into(), Slot::default);
            for slot in &mut state.slots {
                slot.generation = slot.generation.wrapping_add(1);
                old.extend(slot.waiting.take());
            }
            old
        };
        // Wakes those who wait.
        drop(old);
        self.released.notify_all();
    }

    /// Hands a command to the device; `None` if all slots are taken. The
    /// answer is `None` if the queue was reset before the device had one.
    pub fn submit(
        &self,
        registers: &Registers,
        command: &Command,
    ) -> Option<OneshotReceiver<Answer>> {
        let mut state = self.state.borrow_mut();
        let slot = state.free.pop()?;
        let (sender, receiver) = oneshot();
        let entry = &mut state.slots[usize::from(slot)];
        entry.generation = entry.generation.wrapping_add(1);
        entry.waiting = Some(sender);
        let number = slot | u16::from(entry.generation) << 8;
        let (first, second) = self.pages(slot, command.data);
        self.memory
            .register::<[u32; 16]>(usize::from(state.tail) * SUBMISSION)
            .write(command.encode(number, first, second));
        state.tail = (state.tail + 1) % self.entries;
        registers.ring_submission(self.number, state.tail);
        Some(receiver)
    }

    /// Completes when a slot may be free.
    pub async fn released(&self) {
        self.released.notified().await;
    }

    /// The two addresses in a command that describe its memory: the first
    /// page, and the second one or a list of all others.
    fn pages(&self, slot: u16, data: Option<(u64, u32)>) -> (u64, u64) {
        let Some((address, length)) = data else {
            return (0, 0);
        };
        let page = PAGE as u64;
        let next = (address & !(page - 1)) + page;
        let end = address + u64::from(length);
        if end <= next {
            return (address, 0);
        }
        if end <= next + page {
            return (address, next);
        }
        let list = Self::lists(self.entries) + usize::from(slot) * PAGE;
        for (index, address) in (next..end).step_by(PAGE).take(LIST).enumerate() {
            self.memory.register::<u64>(list + index * 8).write(address);
        }
        (address, self.bus + list as u64)
    }

    /// Hands out all answers that have arrived; returns their number.
    pub fn collect(&self, registers: &Registers) -> usize {
        let mut count = 0;
        loop {
            // Released before the sender wakes anybody.
            let mut state = self.state.borrow_mut();
            let at = Self::completions(self.entries) + usize::from(state.head) * COMPLETION;
            let word = |index: usize| self.memory.register::<u32>(at + 4 * index);
            let last = word(3).read();
            if (last >> 16 & 1 != 0) != state.phase {
                if count > 0 {
                    registers.ring_completion(self.number, state.head);
                }
                break;
            }
            // The device writes the phase last.
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            let result = word(0).read();
            state.head += 1;
            if state.head == self.entries {
                state.head = 0;
                state.phase = !state.phase;
            }
            count += 1;
            let (slot, generation) = (last & 0xff, (last >> 8 & 0xff) as u8);
            let sender = state
                .slots
                .get_mut(slot as usize)
                .filter(|slot| slot.generation == generation)
                .and_then(|slot| slot.waiting.take());
            let Some(sender) = sender else {
                synordel_rt::warn!("answer to a command that does not exist: {last:#x}");
                continue;
            };
            state.free.push(slot as u16);
            drop(state);
            // Nobody waits if the driver is about to finish.
            let _ = sender.send(Status::result((last >> 16) as u16).map(|()| result));
            self.released.notify_one();
        }
        count
    }
}
