//! The library against a virtio device in memory: registers with their side
//! effects, and queues that are served through "bus addresses", which are
//! addresses of this process.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_rt::exec;
use synordel_rt::{Access, Memory};
use synordel_virtio::{
    Buffer, Capabilities, Location, Queue, Registers, Transport, VERSION_1, parse,
};

const QUEUE: u16 = 8;

#[derive(Default)]
struct Selected {
    feature: u32,
    driver: u32,
    queue: u16,
}

struct Fake {
    offered: u64,
    accepted: Cell<u64>,
    status: Cell<u8>,
    /// Refuses the features.
    stubborn: bool,
    selected: RefCell<Selected>,
    size: Cell<u16>,
    vector: Cell<u16>,
    addresses: [Cell<u64>; 3],
    enabled: Cell<bool>,
    notified: RefCell<Vec<(usize, u16)>>,
}

/// Head of a chain and its parts: address, length, whether it is written.
type Taken = (u16, Vec<(u64, u32, bool)>);

impl Fake {
    fn new(offered: u64) -> Fake {
        Fake {
            offered,
            accepted: Cell::new(0),
            status: Cell::new(0x0f),
            stubborn: false,
            selected: RefCell::default(),
            size: Cell::new(QUEUE),
            vector: Cell::new(0xffff),
            addresses: Default::default(),
            enabled: Cell::new(false),
            notified: RefCell::default(),
        }
    }
}

impl Registers for Fake {
    fn read8(&self, offset: usize) -> u8 {
        match offset {
            0x14 => self.status.get(),
            0x2000.. => b"synordel"[offset - 0x2000],
            _ => panic!("read8 {offset:#x}"),
        }
    }

    fn read16(&self, offset: usize) -> u16 {
        match offset {
            0x12 => 1,
            0x18 => self.size.get(),
            0x1a => self.vector.get(),
            0x1e => 3,
            _ => panic!("read16 {offset:#x}"),
        }
    }

    fn read32(&self, offset: usize) -> u32 {
        assert_eq!(offset, 0x04);
        (self.offered >> (32 * self.selected.borrow().feature)) as u32
    }

    fn write8(&self, offset: usize, value: u8) {
        assert_eq!(offset, 0x14);
        let value = if self.stubborn { value & !8 } else { value };
        self.status.set(value);
    }

    fn write16(&self, offset: usize, value: u16) {
        match offset {
            0x10 => assert_eq!(value, 0xffff),
            0x16 => self.selected.borrow_mut().queue = value,
            0x18 => self.size.set(value),
            0x1a => self.vector.set(value),
            0x1c => self.enabled.set(value == 1),
            0x1000.. => self.notified.borrow_mut().push((offset, value)),
            _ => panic!("write16 {offset:#x}"),
        }
    }

    fn write32(&self, offset: usize, value: u32) {
        match offset {
            0x00 => self.selected.borrow_mut().feature = value,
            0x08 => self.selected.borrow_mut().driver = value,
            0x0c => {
                let shift = 32 * self.selected.borrow().driver;
                self.accepted
                    .set(self.accepted.get() | u64::from(value) << shift);
            }
            0x20..0x38 => {
                let field = &self.addresses[(offset - 0x20) / 8];
                let shift = if offset % 8 == 0 { 0 } else { 32 };
                let keep = field.get() & !(0xffff_ffff << shift);
                field.set(keep | u64::from(value) << shift);
            }
            _ => panic!("write32 {offset:#x}"),
        }
    }
}

fn capabilities() -> Capabilities {
    let location = |offset, length| Location {
        bar: 4,
        offset,
        length,
    };
    Capabilities {
        common: location(0, 0x38),
        notify: location(0x1000, 0x1000),
        notify_multiplier: 4,
        device: Some(location(0x2000, 8)),
    }
}

fn transport(fake: &Rc<Fake>) -> Transport<Fake> {
    Transport::new(&capabilities(), |bar| {
        assert_eq!(bar, 4);
        Some((fake.clone(), 0x4000))
    })
    .unwrap()
}

/// Configuration space with the capabilities QEMU gives a virtio function.
fn space() -> [u8; 256] {
    let mut space = [0u8; 256];
    space[0x06] = 0x10;
    space[0x34] = 0x98;
    let mut put = |at: usize, next: u8, kind: u8, bar: u8, offset: u32| {
        space[at..at + 4].copy_from_slice(&[0x09, next, 20, kind]);
        space[at + 4] = bar;
        space[at + 8..at + 12].copy_from_slice(&offset.to_le_bytes());
        space[at + 12..at + 16].copy_from_slice(&0x1000u32.to_le_bytes());
    };
    put(0x98, 0x84, 1, 4, 0);
    put(0x84, 0x70, 2, 4, 0x3000);
    put(0x70, 0x60, 4, 4, 0x2000);
    // Another common configuration, in ports: not taken.
    put(0x60, 0x40, 1, 7, 0x40);
    put(0x40, 0, 5, 0, 0);
    space[0x84 + 16..0x84 + 20].copy_from_slice(&4u32.to_le_bytes());
    space
}

#[test]
fn capabilities_are_found() {
    let found = parse(&space()).unwrap();
    assert_eq!(found.common.offset, 0);
    assert_eq!(found.notify.offset, 0x3000);
    assert_eq!(found.notify_multiplier, 4);
    assert_eq!(found.device.unwrap().offset, 0x2000);
}

#[test]
fn damaged_capability_lists_end() {
    let mut circle = space();
    circle[0x40 + 1] = 0x98;
    assert!(parse(&circle).is_ok());
    let mut alone = [0u8; 256];
    alone[0x06] = 0x10;
    alone[0x34] = 0xfc;
    alone[0xfc] = 9;
    assert!(parse(&alone).is_err());
    assert!(parse(&[0xff; 256]).is_err());
    assert!(parse(&[0; 256]).is_err());
}

#[test]
fn structures_must_fit_into_their_bar() {
    let fake = Rc::new(Fake::new(VERSION_1));
    let small = Transport::new(&capabilities(), |_| Some((fake.clone(), 0x1800)));
    assert!(small.is_err());
}

#[test]
fn features_are_agreed() {
    exec::block_on(async {
        let fake = Rc::new(Fake::new(VERSION_1 | 0b101 | 1 << 40));
        let transport = transport(&fake);
        let agreed = transport.begin(0b011).await.unwrap();
        assert_eq!(agreed, VERSION_1 | 0b001);
        assert_eq!(fake.accepted.get(), agreed);
        assert_eq!(fake.status.get(), 1 | 2 | 8);
        transport.ready().unwrap();
        assert_eq!(fake.status.get(), 1 | 2 | 4 | 8);
        assert_eq!(transport.config8(0), b's');
        assert_eq!(transport.config8(8), 0);
    });
}

#[test]
fn old_or_unwilling_devices_are_refused() {
    exec::block_on(async {
        let old = Rc::new(Fake::new(1));
        assert!(transport(&old).begin(1).await.is_err());
        let mut fake = Fake::new(VERSION_1);
        fake.stubborn = true;
        assert!(transport(&Rc::new(fake)).begin(0).await.is_err());
    });
}

fn queue(size: u16) -> (Memory, Queue, u64) {
    let memory = Memory::create(Queue::bytes(size)).unwrap();
    let mapping = memory.map(Access::ReadWrite).unwrap();
    let address = mapping.as_ptr() as u64;
    let queue = Queue::new(0, size, mapping, address);
    (memory, queue, address)
}

/// The device side: reads the chains that are new and marks them used.
struct Served {
    seen: u16,
    used: u16,
}

impl Served {
    fn read<T: Copy>(address: u64) -> T {
        // SAFETY: memory of the queue under test.
        unsafe { (address as *const T).read_volatile() }
    }

    fn write<T>(address: u64, value: T) {
        // SAFETY: memory of the queue under test.
        unsafe { (address as *mut T).write_volatile(value) }
    }

    fn take(&mut self, queue: &Queue) -> Vec<Taken> {
        let ring = queue.available_address();
        let mut out = Vec::new();
        while self.seen != Self::read::<u16>(ring + 2) {
            let slot = u64::from(self.seen % queue.size());
            let head = Self::read::<u16>(ring + 4 + 2 * slot);
            let mut parts = Vec::new();
            let mut index = head;
            loop {
                let at = queue.descriptors_address() + 16 * u64::from(index);
                let flags = Self::read::<u16>(at + 12);
                parts.push((Self::read(at), Self::read(at + 8), flags & 2 != 0));
                if flags & 1 == 0 {
                    break;
                }
                index = Self::read(at + 14);
            }
            out.push((head, parts));
            self.seen = self.seen.wrapping_add(1);
        }
        out
    }

    fn give(&mut self, queue: &Queue, chain: u32, written: u32) {
        let ring = queue.used_address();
        let at = ring + 4 + 8 * u64::from(self.used % queue.size());
        Self::write(at, chain);
        Self::write(at + 4, written);
        self.used = self.used.wrapping_add(1);
        Self::write(ring + 2, self.used);
    }
}

#[test]
fn chains_go_round_many_times() {
    let (_memory, mut queue, _) = queue(4);
    let mut device = Served { seen: 0, used: 0 };
    let part = |address, device_writes| Buffer {
        address,
        length: 16,
        device_writes,
    };
    // Past the end of the 16-bit indices.
    for round in 0..40_000u64 {
        let first = queue.submit(&[part(round, false), part(round + 1, true)]);
        let second = queue.submit(&[part(round + 2, false), part(round + 3, true)]);
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(queue.submit(&[part(0, false)]), None, "full");
        let taken = device.take(&queue);
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[1].1, [(round + 2, 16, false), (round + 3, 16, true)]);
        assert_eq!(queue.collect(), None);
        // In any order.
        device.give(&queue, second.into(), 7);
        device.give(&queue, first.into(), 9);
        let used = queue.collect().unwrap();
        assert_eq!((used.chain, used.written), (second, 7));
        assert_eq!(queue.collect().unwrap().chain, first);
        assert_eq!(queue.free(), 4);
    }
}

#[test]
fn a_device_cannot_give_back_what_it_does_not_have() {
    let (_memory, mut queue, _) = queue(4);
    let mut device = Served { seen: 0, used: 0 };
    let buffer = Buffer {
        address: 1,
        length: 1,
        device_writes: true,
    };
    let chain = queue.submit(&[buffer, buffer]).unwrap();
    device.give(&queue, 700, 1);
    device.give(&queue, 70_000, 1);
    device.give(&queue, u32::from(chain ^ 1), 1);
    assert_eq!(queue.collect(), None);
    device.give(&queue, chain.into(), 1);
    device.give(&queue, chain.into(), 1);
    assert_eq!(queue.collect().unwrap().chain, chain);
    assert_eq!(queue.collect(), None, "twice");
    assert_eq!(queue.free(), 4);
}

#[test]
fn a_queue_is_set_up_and_notified() {
    let fake = Rc::new(Fake::new(VERSION_1));
    let transport = transport(&fake);
    assert!(transport.queue_size(1, 8).is_err());
    assert_eq!(transport.queue_size(0, 6).unwrap(), 4);
    let (_memory, queue, address) = queue(4);
    transport.enable_queue(&queue, 0).unwrap();
    assert!(fake.enabled.get());
    assert_eq!(fake.addresses[0].get(), address);
    assert_eq!(fake.addresses[2].get(), queue.used_address());
    transport.notify(0);
    assert_eq!(*fake.notified.borrow(), [(0x1000 + 3 * 4, 0)]);
}
