//! The driver with a controller and devices that are played here. The
//! imitation checks everything a real one would trip over: alignment,
//! contexts, cycle bits, order of the commands.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use synordel_contracts::Connection;
use synordel_contracts::input::{Sink, sink};
use synordel_contracts::pci::{PciError, PciFunction, PciInfo, pci_function};
use synordel_rt::abi::authority;
use synordel_rt::exec::{self, block_on};
use synordel_rt::sync::Notify;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{Authority, Channel, Handle, Interrupt, Memory, raw};
use synordel_xhci::hid::{BOOT_KEYBOARD, BOOT_MOUSE};
use synordel_xhci::{RegisterFile, run_with};

const SIZE: usize = 0x3000;
const OPERATIONAL: usize = 0x40;
const PORTS: usize = OPERATIONAL + 0x400;
const RUNTIME: usize = 0x1000;
const DOORBELLS: usize = 0x2000;
const CAPABILITIES: usize = 0x2800;
const PORT_COUNT: usize = 4;

const SUCCESS: u32 = 1;
const TRANSACTION_ERROR: u32 = 4;
const STALL: u32 = 6;
const SHORT_PACKET: u32 = 13;

/// Memory of the driver, by the address a device would use.
fn read<T: Copy>(address: u64) -> T {
    assert!(address != 0 && address.is_multiple_of(size_of::<T>() as u64));
    // SAFETY: "bus addresses" of the emulated kernel are addresses of this
    // process; the memory lives as long as `Bus`.
    unsafe { (address as *const T).read_volatile() }
}

fn write<T: Copy>(address: u64, value: T) {
    assert!(address != 0 && address.is_multiple_of(size_of::<T>() as u64));
    // SAFETY: as above.
    unsafe { (address as *mut T).write_volatile(value) }
}

type Setup = [u8; 8];

/// A keyboard or mouse.
struct Gadget {
    /// Speed as in the port register.
    speed: u32,
    report_descriptor: &'static [u8],
    protocol: u8,
    max_packet: u8,
    /// Requests it refuses, by `bmRequestType` and `bRequest`.
    refuses: Vec<(u8, u8)>,
    /// Requests it has got, with their data.
    requests: RefCell<Vec<(Setup, Vec<u8>)>>,
    /// Transfers that fail before it works.
    failures: Cell<u32>,
    vendor: u16,
    /// Answer to the question for a report.
    state: Cell<[u8; 8]>,
}

impl Gadget {
    fn keyboard() -> Gadget {
        Gadget {
            speed: 1,
            report_descriptor: BOOT_KEYBOARD,
            protocol: 1,
            max_packet: 8,
            refuses: Vec::new(),
            requests: RefCell::default(),
            failures: Cell::new(0),
            vendor: 0x1234,
            state: Cell::default(),
        }
    }

    fn mouse() -> Gadget {
        Gadget {
            speed: 2,
            report_descriptor: BOOT_MOUSE,
            protocol: 2,
            ..Gadget::keyboard()
        }
    }

    /// Answer to a control request, `None` = stall.
    fn request(&self, setup: Setup, data: &[u8]) -> Option<Vec<u8>> {
        self.requests.borrow_mut().push((setup, data.to_vec()));
        if self.refuses.contains(&(setup[0], setup[1])) {
            return None;
        }
        let length = self.report_descriptor.len() as u8;
        let answer = match (setup[0], setup[1], setup[3]) {
            (0x80, 6, 1) => vec![
                18,
                1,
                0,
                2,
                0,
                0,
                0,
                self.max_packet,
                self.vendor as u8,
                (self.vendor >> 8) as u8,
                0x78,
                0x56,
                0,
                1,
                0,
                0,
                0,
                1,
            ],
            (0x80, 6, 2) => vec![
                9,
                2,
                34,
                0,
                1,
                1,
                0,
                0xa0,
                50, // configuration
                9,
                4,
                0,
                0,
                1,
                3,
                1,
                self.protocol,
                0, // interface
                9,
                0x21,
                0x11,
                1,
                0,
                1,
                0x22,
                length,
                0, // HID
                7,
                5,
                0x81,
                3,
                8,
                0,
                10, // endpoint
            ],
            (0x81, 6, 0x22) => self.report_descriptor.to_vec(),
            (0xA1, 1, 1) => self.state.get().to_vec(),
            (0x00, 9, _) | (0x21, 0x09..=0x0B, _) | (0x02, 1, _) => Vec::new(),
            other => panic!("unknown request {other:x?}"),
        };
        Some(answer)
    }

    fn asked(&self, kind: u8, request: u8) -> Vec<(Setup, Vec<u8>)> {
        let requests = self.requests.borrow();
        let own = requests
            .iter()
            .filter(|(s, _)| (s[0], s[1]) == (kind, request));
        own.cloned().collect()
    }
}

/// Position in a ring.
#[derive(Clone, Copy)]
struct Consumer {
    address: u64,
    cycle: bool,
}

impl Consumer {
    fn new(pointer: u64) -> Consumer {
        assert_eq!(pointer & 0xE, 0, "a ring is not aligned");
        Consumer {
            address: pointer & !0xF,
            cycle: pointer & 1 == 1,
        }
    }

    /// The next block and its address, if the driver has handed it over.
    fn take(&mut self) -> Option<(u64, [u32; 4])> {
        loop {
            let block: [u32; 4] = read_block(self.address);
            if (block[3] & 1 == 1) != self.cycle {
                return None;
            }
            let at = self.address;
            if block[3] >> 10 & 0x3F == 6 {
                assert!(block[3] & 2 != 0, "a link without the toggle flag");
                self.address = u64::from(block[1]) << 32 | u64::from(block[0]);
                self.cycle = !self.cycle;
                continue;
            }
            self.address += 16;
            return Some((at, block));
        }
    }
}

fn read_block(address: u64) -> [u32; 4] {
    [0, 4, 8, 12].map(|offset| read::<u32>(address + offset))
}

struct Slot {
    port: usize,
    context: u64,
    /// Ring of each endpoint by its index in the context; halted ones.
    rings: BTreeMap<u8, Consumer>,
    halted: Vec<u8>,
    /// Requests for reports the device has not answered.
    waiting: VecDeque<(u64, [u32; 4])>,
}

#[derive(Default)]
struct State {
    registers: BTreeMap<usize, u32>,
    commands: Option<Consumer>,
    slots: BTreeMap<u8, Slot>,
    gadgets: BTreeMap<usize, Rc<Gadget>>,
    /// Segment of the event ring, position, cycle.
    events: (u64, u32, bool),
    /// Events the driver has not confirmed.
    unconfirmed: usize,
}

struct Bus {
    state: RefCell<State>,
    context: usize,
    interrupt: RefCell<Option<Interrupt>>,
    authority: Authority,
    memory: RefCell<Vec<Memory>>,
    allocated: Cell<u64>,
    resets: Cell<u32>,
}

impl Bus {
    fn new(context: usize) -> Rc<Bus> {
        let mask = authority::DMA | authority::INTERRUPTS;
        let authority = Handle::from_raw(raw::host::create_authority(mask));
        let mut state = State::default();
        let scratchpads = 3 << 27;
        for (offset, value) in [
            (0x00, 0x0110_0040),
            (0x04, (PORT_COUNT as u32) << 24 | 1 << 8 | 8),
            (0x08, scratchpads),
            (
                0x10,
                (CAPABILITIES as u32 / 4) << 16 | u32::from(context == 64) << 2,
            ),
            (0x14, DOORBELLS as u32),
            (0x18, RUNTIME as u32),
            // Left running by the firmware, which also owns it
            (OPERATIONAL, 1),
            (OPERATIONAL + 8, 1),
            (CAPABILITIES, 1 | 4 << 8 | 1 << 16),
            // Ports 1 and 2 are USB 2, 3 and 4 USB 3.
            (CAPABILITIES + 0x10, 2 | 4 << 8 | 0x0200_0000),
            (CAPABILITIES + 0x18, 1 | 2 << 8),
            (CAPABILITIES + 0x20, 2 | 0x0310_0000),
            (CAPABILITIES + 0x28, 3 | 2 << 8),
            (CAPABILITIES + 0x2C, 1),
        ] {
            state.registers.insert(offset, value);
        }
        Rc::new(Bus {
            state: RefCell::new(state),
            context,
            interrupt: RefCell::default(),
            authority: Authority::from(authority),
            memory: RefCell::default(),
            allocated: Cell::new(0),
            resets: Cell::new(0),
        })
    }

    fn port_register(port: usize) -> usize {
        PORTS + (port - 1) * 16
    }

    fn plug(&self, port: usize, gadget: Gadget) -> Rc<Gadget> {
        let gadget = Rc::new(gadget);
        let mut state = self.state.borrow_mut();
        state.gadgets.insert(port, gadget.clone());
        // USB 3 comes up by itself.
        let enabled = if port > 2 { 1 << 1 } else { 0 };
        let value = 1 | enabled | 1 << 9 | gadget.speed << 10 | 1 << 17;
        state.registers.insert(Self::port_register(port), value);
        self.port_event(&mut state, port);
        gadget
    }

    fn unplug(&self, port: usize) {
        let mut state = self.state.borrow_mut();
        state.gadgets.remove(&port);
        state
            .registers
            .insert(Self::port_register(port), 1 << 9 | 1 << 17);
        self.port_event(&mut state, port);
    }

    fn port_event(&self, state: &mut State, port: usize) {
        self.event(state, [(port as u32) << 24, 0, SUCCESS << 24, 34 << 10]);
    }

    fn is_running(state: &State) -> bool {
        state
            .registers
            .get(&OPERATIONAL)
            .is_some_and(|c| c & 1 == 1)
    }

    /// Writes an event and raises the interrupt.
    fn event(&self, state: &mut State, mut block: [u32; 4]) {
        let (segment, position, cycle) = state.events;
        if !Self::is_running(state) || segment == 0 {
            return;
        }
        state.unconfirmed += 1;
        assert!(state.unconfirmed < 255, "the event ring is full");
        let table = self.wide(state, RUNTIME + 0x30);
        let size = read::<u32>(table + 8);
        block[3] |= u32::from(cycle);
        let at = segment + u64::from(position) * 16;
        for (index, word) in block.into_iter().enumerate() {
            write(at + index as u64 * 4, word);
        }
        state.events = match position + 1 {
            next if next == size => (segment, 0, !cycle),
            next => (segment, next, cycle),
        };
        let enabled = state
            .registers
            .get(&(RUNTIME + 0x20))
            .is_some_and(|i| i & 2 != 0);
        if let (true, Some(interrupt)) = (enabled, &*self.interrupt.borrow()) {
            raw::host::raise_interrupt(interrupt.raw()).unwrap();
        }
    }

    fn wide(&self, state: &State, offset: usize) -> u64 {
        let half = |offset| u64::from(state.registers.get(&offset).copied().unwrap_or(0));
        half(offset + 4) << 32 | half(offset)
    }

    /// The device sends a report.
    fn report(&self, port: usize, report: &[u8]) {
        self.transfer_report(port, report, SUCCESS);
    }

    fn transfer_report(&self, port: usize, report: &[u8], code: u32) {
        let mut state = self.state.borrow_mut();
        let Some((&id, slot)) = state.slots.iter_mut().find(|(_, slot)| slot.port == port) else {
            panic!("no slot for port {port}");
        };
        let (at, block) = slot.waiting.pop_front().expect("a request for a report");
        let length = block[2] & 0x1_FFFF;
        assert!(length as usize >= report.len());
        for (index, byte) in report.iter().enumerate() {
            let address = u64::from(block[1]) << 32 | u64::from(block[0]);
            write(address + index as u64, *byte);
        }
        if !matches!(code, SUCCESS | SHORT_PACKET) {
            slot.halted.push(3);
        }
        let residue = length - report.len() as u32;
        let event = [
            at as u32,
            (at >> 32) as u32,
            code << 24 | residue,
            32 << 10 | 3 << 16 | u32::from(id) << 24,
        ];
        self.event(&mut state, event);
    }

    fn has_requests(&self, port: usize) -> bool {
        let state = self.state.borrow();
        let own = state.slots.values().find(|slot| slot.port == port);
        own.is_some_and(|slot| !slot.waiting.is_empty())
    }

    // ---- commands ---------------------------------------------------------

    fn run_commands(&self, state: &mut State) {
        while let Some((at, block)) = state.commands.as_mut().unwrap().take() {
            let slot = (block[3] >> 24) as u8;
            let input = u64::from(block[1]) << 32 | u64::from(block[0]);
            let (code, slot) = match block[3] >> 10 & 0x3F {
                9 => {
                    let id = (1..=8).find(|id| !state.slots.contains_key(id));
                    let id = id.expect("a free slot");
                    let slot = Slot {
                        port: 0,
                        context: 0,
                        rings: BTreeMap::new(),
                        halted: Vec::new(),
                        waiting: VecDeque::new(),
                    };
                    state.slots.insert(id, slot);
                    (SUCCESS, id)
                }
                10 => {
                    assert!(state.slots.remove(&slot).is_some());
                    (SUCCESS, slot)
                }
                11 => (self.address_device(state, slot, input), slot),
                12 => (self.configure(state, slot, input), slot),
                13 => {
                    let size = read::<u32>(input + 2 * self.context as u64 + 4) >> 16;
                    assert_eq!(read::<u32>(input + 4), 0b10);
                    assert!(matches!(size, 16 | 32 | 64));
                    (SUCCESS, slot)
                }
                kind @ (14 | 16) => {
                    let endpoint = (block[3] >> 16 & 0x1F) as u8;
                    let own = state.slots.get_mut(&slot).unwrap();
                    if kind == 16 {
                        own.rings.insert(endpoint, Consumer::new(input));
                        own.waiting.clear();
                    } else {
                        own.halted.retain(|other| *other != endpoint);
                    }
                    (SUCCESS, slot)
                }
                other => panic!("unknown command {other}"),
            };
            let event = [
                at as u32,
                (at >> 32) as u32,
                code << 24,
                33 << 10 | u32::from(slot) << 24,
            ];
            self.event(state, event);
        }
    }

    fn address_device(&self, state: &mut State, id: u8, input: u64) -> u32 {
        assert_eq!(input % 64, 0);
        let size = self.context as u64;
        assert_eq!(read::<u32>(input + 4), 0b11);
        let words = |at: u64| read_block(input + at);
        let slot = words(size);
        let port = (slot[1] >> 16 & 0xFF) as usize;
        assert_eq!(slot[0] >> 27, 1, "context entries");
        let Some(gadget) = state.gadgets.get(&port) else {
            return TRANSACTION_ERROR;
        };
        assert_eq!(slot[0] >> 20 & 0xF, gadget.speed);
        let control = words(2 * size);
        assert_eq!(control[1] >> 3 & 7, 4, "type of the endpoint");
        let ring = u64::from(control[3]) << 32 | u64::from(control[2]);
        let table = self.wide(state, OPERATIONAL + 0x30);
        let context = read::<u64>(table + u64::from(id) * 8);
        assert!(context != 0 && context.is_multiple_of(64));
        // Scratchpads are in the first entry.
        let scratchpads = read::<u64>(table);
        for index in 0..3 {
            assert_ne!(read::<u64>(scratchpads + index * 8), 0);
        }
        for (index, word) in slot.into_iter().enumerate() {
            write(context + index as u64 * 4, word);
        }
        // Addressed
        write(context + 12, 2u32 << 27 | u32::from(id));
        let own = state.slots.get_mut(&id).unwrap();
        own.port = port;
        own.context = context;
        own.rings.insert(1, Consumer::new(ring));
        SUCCESS
    }

    fn configure(&self, state: &mut State, id: u8, input: u64) -> u32 {
        let size = self.context as u64;
        // Slot and the interrupt endpoint 1
        assert_eq!(read::<u32>(input + 4), 1 | 1 << 3);
        let slot = read_block(input + size);
        assert_eq!(slot[0] >> 27, 3, "context entries");
        let own = state.slots.get_mut(&id).unwrap();
        assert_eq!(slot[1] >> 16 & 0xFF, own.port as u32);
        let endpoint = read_block(input + 4 * size);
        assert_eq!(endpoint[1] >> 3 & 7, 7, "type of the endpoint");
        assert_eq!(endpoint[1] >> 16, 8, "largest packet");
        assert!((3..=10).contains(&(endpoint[0] >> 16 & 0xFF)));
        let ring = u64::from(endpoint[3]) << 32 | u64::from(endpoint[2]);
        own.rings.insert(3, Consumer::new(ring));
        SUCCESS
    }

    // ---- transfers --------------------------------------------------------

    fn ring(&self, state: &mut State, id: u8, endpoint: u8) {
        let Some(slot) = state.slots.get_mut(&id) else {
            return;
        };
        if slot.halted.contains(&endpoint) {
            return;
        }
        if endpoint == 3 {
            while let Some(request) = slot.rings.get_mut(&3).unwrap().take() {
                assert_eq!(request.1[3] >> 10 & 0x3F, 1);
                assert!(request.1[3] & 1 << 5 != 0, "nobody would hear of it");
                slot.waiting.push_back(request);
            }
            return;
        }
        assert_eq!(endpoint, 1);
        let gadget = state.gadgets.get(&slot.port).cloned();
        let mut setup: Setup = [0; 8];
        let mut answer = Some(Vec::new());
        let mut events = Vec::new();
        while let Some((at, block)) = slot.rings.get_mut(&1).unwrap().take() {
            let length = block[2] & 0x1_FFFF;
            let address = u64::from(block[1]) << 32 | u64::from(block[0]);
            let mut finish = |code: u32, residue: u32| {
                events.push([
                    at as u32,
                    (at >> 32) as u32,
                    code << 24 | residue,
                    32 << 10 | 1 << 16 | u32::from(id) << 24,
                ]);
            };
            let Some(gadget) = &gadget else {
                finish(TRANSACTION_ERROR, 0);
                slot.halted.push(1);
                break;
            };
            match block[3] >> 10 & 0x3F {
                2 => {
                    assert!(block[3] & 1 << 6 != 0 && length == 8);
                    setup[..4].copy_from_slice(&block[0].to_le_bytes());
                    setup[4..].copy_from_slice(&block[1].to_le_bytes());
                    let failures = gadget.failures.get();
                    if failures > 0 {
                        gadget.failures.set(failures - 1);
                        finish(TRANSACTION_ERROR, 0);
                        slot.halted.push(1);
                        break;
                    }
                    if setup[0] & 0x80 != 0 || setup[6..] == [0, 0] {
                        answer = gadget.request(setup, &[]);
                    }
                }
                3 if block[3] & 1 << 16 != 0 => {
                    let Some(data) = &answer else {
                        finish(STALL, length);
                        slot.halted.push(1);
                        break;
                    };
                    let count = data.len().min(length as usize);
                    for (index, byte) in data[..count].iter().enumerate() {
                        write(address + index as u64, *byte);
                    }
                    // Told only if the driver wants to know.
                    if count < length as usize && block[3] & 1 << 2 != 0 {
                        finish(SHORT_PACKET, length - count as u32);
                    }
                }
                3 => {
                    let data: Vec<u8> = (0..length).map(|i| read(address + u64::from(i))).collect();
                    answer = gadget.request(setup, &data);
                }
                4 => {
                    if answer.is_none() {
                        finish(STALL, 0);
                        slot.halted.push(1);
                        break;
                    }
                    finish(SUCCESS, 0);
                }
                other => panic!("unknown transfer {other}"),
            }
        }
        for event in events {
            self.event(state, event);
        }
    }
}

struct File(Rc<Bus>);

impl RegisterFile for File {
    fn size(&self) -> usize {
        SIZE
    }

    fn read(&self, offset: usize) -> u32 {
        assert!(offset < SIZE && offset.is_multiple_of(4));
        let state = self.0.state.borrow();
        let running = Bus::is_running(&state);
        let value = state.registers.get(&offset).copied().unwrap_or(0);
        match offset {
            _ if offset == OPERATIONAL + 4 => value | u32::from(!running),
            _ => value,
        }
    }

    fn write(&self, offset: usize, value: u32) {
        assert!(offset < SIZE && offset.is_multiple_of(4));
        let bus = &self.0;
        let mut state = bus.state.borrow_mut();
        let state = &mut *state;
        let old = state.registers.get(&offset).copied().unwrap_or(0);
        match offset {
            OPERATIONAL if value & 2 != 0 => {
                bus.resets.set(bus.resets.get() + 1);
                state.slots.clear();
                state.commands = None;
                state.events = (0, 0, true);
                state.unconfirmed = 0;
                state.registers.insert(OPERATIONAL, 0);
                state.registers.insert(OPERATIONAL + 4, 0);
            }
            OPERATIONAL => {
                if value & 1 != 0 {
                    assert!(state.commands.is_some() && state.events.0 != 0);
                }
                state.registers.insert(offset, value);
            }
            _ if offset == OPERATIONAL + 0x1C => {
                state.registers.insert(offset, value);
                let pointer = bus.wide(state, OPERATIONAL + 0x18);
                assert_eq!(pointer & 0x3E, 0, "the command ring is not aligned");
                state.commands = Some(Consumer::new(pointer));
            }
            _ if offset == RUNTIME + 0x34 => {
                state.registers.insert(offset, value);
                let table = bus.wide(state, RUNTIME + 0x30);
                assert_eq!(table % 64, 0);
                state.events = (read::<u64>(table), 0, true);
            }
            _ if offset == RUNTIME + 0x3C => {
                state.registers.insert(offset, value);
                state.unconfirmed = 0;
            }
            _ if (PORTS..PORTS + PORT_COUNT * 16).contains(&offset) && offset % 16 == 0 => {
                let port = (offset - PORTS) / 16 + 1;
                // Change bits are cleared by writing 1, `enabled` as well.
                let mut next = old & !(value & 0xFE_0000);
                if value & 2 != 0 {
                    next &= !2;
                }
                if value & (1 << 4 | 1 << 31) != 0 && old & 1 != 0 {
                    next |= 1 << 1 | 1 << 21;
                    bus.port_event(state, port);
                }
                state.registers.insert(offset, next);
            }
            // The firmware lets go.
            CAPABILITIES => {
                assert!(value & 1 << 24 != 0);
                state.registers.insert(offset, value & !(1 << 16));
            }
            DOORBELLS => {
                assert!(Bus::is_running(state));
                bus.run_commands(state);
            }
            _ if (DOORBELLS..DOORBELLS + 9 * 4).contains(&offset) => {
                let slot = ((offset - DOORBELLS) / 4) as u8;
                bus.ring(state, slot, value as u8);
            }
            _ => {
                state.registers.insert(offset, value);
            }
        }
    }
}

struct Function(Rc<Bus>);

impl pci_function::Server for Function {
    async fn info(&self, _: &pci_function::Context) -> PciInfo {
        PciInfo::default()
    }

    async fn map_bar(
        &self,
        _: &pci_function::Context,
        _: u8,
    ) -> Result<pci_function::MapBarResult, PciError> {
        Ok(pci_function::MapBarResult {
            memory: Memory::create(SIZE).unwrap(),
            size: SIZE as u64,
        })
    }

    async fn enable_bus_mastering(&self, _: &pci_function::Context) -> Result<(), PciError> {
        assert!(self.0.resets.get() > 0, "a reset comes first");
        Ok(())
    }

    async fn interrupts(
        &self,
        _: &pci_function::Context,
        count: u32,
    ) -> Result<Vec<Interrupt>, PciError> {
        assert_eq!(count, 1);
        let (interrupt, _) = Interrupt::create_msi(&self.0.authority).unwrap();
        let shared = interrupt.duplicate(synordel_rt::Rights::SAME).unwrap();
        self.0.interrupt.replace(Some(interrupt));
        Ok(vec![shared])
    }

    async fn allocate_dma(
        &self,
        _: &pci_function::Context,
        size: u64,
    ) -> Result<pci_function::AllocateDmaResult, PciError> {
        let (memory, bus_address) = Memory::create_dma(&self.0.authority, size as usize).unwrap();
        let shared = memory.duplicate(synordel_rt::Rights::SAME).unwrap();
        self.0.memory.borrow_mut().push(memory);
        self.0.allocated.set(self.0.allocated.get() + size);
        Ok(pci_function::AllocateDmaResult {
            memory: shared,
            bus_address,
        })
    }

    async fn read_config(&self, _: &pci_function::Context, _: u16, _: u8) -> Result<u32, PciError> {
        Ok(0)
    }
}

/// Notes what the driver sends.
#[derive(Default)]
struct Compositor {
    log: RefCell<Vec<String>>,
    changed: Notify,
    lights: RefCell<Option<sink::EventSender>>,
}

struct Server(Rc<Compositor>);

impl Compositor {
    fn note(&self, line: String) {
        self.log.borrow_mut().push(line);
        self.changed.notify_all();
    }

    /// Waits until the last lines are these.
    async fn until(&self, lines: &[&str]) {
        let waiting = async {
            while !self
                .log
                .borrow()
                .ends_with(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>())
            {
                self.changed.notified().await;
            }
        };
        if timeout(Duration::from_secs(60), waiting).await.is_err() {
            panic!("{lines:?} never arrives, only {:?}", self.log.borrow());
        }
    }
}

impl sink::Server for Server {
    async fn key(&self, _: &sink::Context, usage: u16, down: bool) {
        self.0.note(format!("key {usage:#x} {down}"));
    }

    async fn pointer_relative(&self, _: &sink::Context, dx: i32, dy: i32) {
        self.0.note(format!("move {dx} {dy}"));
    }

    async fn pointer_absolute(&self, _: &sink::Context, x: u32, y: u32) {
        self.0.note(format!("point {x} {y}"));
    }

    async fn button(&self, _: &sink::Context, button: sink::Button, down: bool) {
        self.0.note(format!("{button:?} {down}"));
    }

    async fn wheel(&self, _: &sink::Context, vertical: i32, horizontal: i32) {
        self.0.note(format!("wheel {vertical} {horizontal}"));
    }
}

struct Machine {
    bus: Rc<Bus>,
    compositor: Rc<Compositor>,
    driver: Component,
}

async fn start(context: usize, prepare: impl FnOnce(&Bus)) -> Machine {
    let bus = Bus::new(context);
    prepare(&bus);
    let (client, server) = Channel::create().unwrap();
    let function = Function(bus.clone());
    exec::spawn(async move {
        let connection = Connection::<PciFunction>::from(server);
        let _ = pci_function::serve(connection, function).await;
    });
    let compositor = Rc::new(Compositor::default());
    let own = compositor.clone();
    let registers = File(bus.clone());
    let driver = Builder::new()
        .capability("device", client)
        .connection("compositor", move |channel| {
            let connection = Connection::<Sink>::from(channel);
            let _ = connection.events().lights(true, false, false);
            own.lights.replace(Some(connection.events()));
            let server = Server(own.clone());
            exec::spawn(async move {
                let _ = sink::serve(connection, server).await;
            });
        })
        .spawn("xhci", |startup| run_with(startup, |_| Box::new(registers)));
    Machine {
        bus,
        compositor,
        driver,
    }
}

impl Machine {
    /// Waits until the driver asks a device for reports.
    async fn listens(&self, port: usize) {
        let waiting = async {
            while !self.bus.has_requests(port) {
                synordel_rt::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let limit = Duration::from_secs(60);
        assert!(timeout(limit, waiting).await.is_ok(), "port {port}");
    }

    fn press(&self, port: usize, key: u8) {
        self.bus.report(port, &[0, 0, key, 0, 0, 0, 0, 0]);
    }
}

#[test]
fn keyboard_and_mouse() {
    for context in [32, 64] {
        block_on(async {
            let machine = start(context, |bus| {
                bus.plug(2, Gadget::mouse());
            })
            .await;
            let keyboard = machine.bus.plug(1, Gadget::keyboard());
            machine.listens(1).await;
            machine.listens(2).await;
            machine.press(1, 4);
            machine.compositor.until(&["key 0x4 true"]).await;
            machine.press(1, 0);
            machine.compositor.until(&["key 0x4 false"]).await;
            machine.bus.report(2, &[1, 5, 0xfe]);
            machine.compositor.until(&["move 5 -2", "Left true"]).await;

            // Num Lock is on from the start, then Caps Lock.
            let lights = machine.compositor.lights.borrow().clone().unwrap();
            lights.lights(true, true, false).unwrap();
            let waiting = async {
                while keyboard.asked(0x21, 9).len() < 2 {
                    synordel_rt::time::sleep(Duration::from_millis(1)).await;
                }
            };
            assert!(timeout(Duration::from_secs(60), waiting).await.is_ok());
            let reports = keyboard.asked(0x21, 9);
            let data: Vec<Vec<u8>> = reports.into_iter().map(|(_, data)| data).collect();
            assert_eq!(data, [[1], [3]]);
            assert_eq!(machine.driver.terminate().await, 0);
        });
    }
}

/// The release of a key that a busy host has not delivered yet.
#[test]
fn a_virtual_keyboard_is_asked_for_the_release() {
    block_on(async {
        let machine = start(32, |_| {}).await;
        let virtual_one = Gadget {
            vendor: 0x0627,
            ..Gadget::keyboard()
        };
        let keyboard = machine.bus.plug(1, virtual_one);
        machine.listens(1).await;
        // Held: it is asked more than once, and nothing changes.
        keyboard.state.set([2, 0, 4, 0, 0, 0, 0, 0]);
        machine.bus.report(1, &keyboard.state.get());
        machine
            .compositor
            .until(&["key 0xe1 true", "key 0x4 true"])
            .await;
        let asked = async |count: usize| {
            while keyboard.asked(0xA1, 1).len() < count {
                synordel_rt::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let limit = Duration::from_secs(60);
        assert!(timeout(limit, asked(3)).await.is_ok());
        // Released, and only the answer says so. A modifier is not repeated.
        keyboard.state.set([2, 0, 0, 0, 0, 0, 0, 0]);
        machine.compositor.until(&["key 0x4 false"]).await;
        let count = keyboard.asked(0xA1, 1).len();
        synordel_rt::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(keyboard.asked(0xA1, 1).len(), count);
        // Real keyboards answer such questions in many ways: they are not asked.
        let real = machine.bus.plug(2, Gadget::keyboard());
        machine.listens(2).await;
        machine.press(2, 5);
        machine.compositor.until(&["key 0x5 true"]).await;
        synordel_rt::time::sleep(Duration::from_millis(250)).await;
        assert!(real.asked(0xA1, 1).is_empty());
    });
}

/// More reports than any ring has places.
#[test]
fn rings_go_round() {
    block_on(async {
        let machine = start(32, |_| {}).await;
        machine.bus.plug(1, Gadget::keyboard());
        machine.listens(1).await;
        for round in 0..700u32 {
            let key = 4 + (round % 20) as u8;
            machine.press(1, key);
            machine
                .compositor
                .until(&[&format!("key {key:#x} true")])
                .await;
        }
    });
}

#[test]
fn plugged_and_unplugged() {
    block_on(async {
        let machine = start(64, |_| {}).await;
        let mut memory = 0;
        for round in 0..10 {
            machine.bus.plug(1, Gadget::keyboard());
            machine.listens(1).await;
            machine.press(1, 7);
            machine.compositor.until(&["key 0x7 true"]).await;
            // Held while it is pulled out: nothing stays pressed.
            machine.bus.unplug(1);
            machine.compositor.until(&["key 0x7 false"]).await;
            while !machine.bus.state.borrow().slots.is_empty() {
                synordel_rt::time::sleep(Duration::from_millis(1)).await;
            }
            if round == 0 {
                memory = machine.bus.allocated.get();
            }
        }
        assert_eq!(machine.bus.allocated.get(), memory, "memory is used again");
    });
}

#[test]
fn stubborn_devices() {
    block_on(async {
        // Neither `SET_IDLE` nor `SET_PROTOCOL`, larger packets
        let keyboard = Gadget {
            refuses: vec![(0x21, 0x0A), (0x21, 0x0B)],
            max_packet: 64,
            ..Gadget::keyboard()
        };
        // Does not describe its reports: the boot protocol remains.
        let mouse = Gadget {
            refuses: vec![(0x81, 6)],
            ..Gadget::mouse()
        };
        let machine = start(32, |_| {}).await;
        machine.bus.plug(1, keyboard);
        let mouse = machine.bus.plug(2, mouse);
        machine.listens(1).await;
        machine.listens(2).await;
        machine.press(1, 5);
        machine.compositor.until(&["key 0x5 true"]).await;
        machine.bus.report(2, &[0, 1, 1]);
        machine.compositor.until(&["move 1 1"]).await;
        let protocol = mouse.asked(0x21, 0x0B);
        assert_eq!(protocol[0].0[2], 0, "boot protocol");
    });
}

#[test]
fn errors_on_the_way() {
    block_on(async {
        let machine = start(32, |_| {}).await;
        // The first transfers fail, then the device works.
        let keyboard = Gadget {
            failures: Cell::new(2),
            ..Gadget::keyboard()
        };
        let keyboard = machine.bus.plug(1, keyboard);
        machine.listens(1).await;
        assert_eq!(keyboard.failures.get(), 0);
        machine.press(1, 4);
        machine.compositor.until(&["key 0x4 true"]).await;
        // The endpoint stops and is started again.
        for code in [STALL, TRANSACTION_ERROR] {
            machine.bus.transfer_report(1, &[], code);
            let waiting = async {
                while !machine
                    .bus
                    .state
                    .borrow()
                    .slots
                    .values()
                    .all(|slot| slot.halted.is_empty() && !slot.waiting.is_empty())
                {
                    synordel_rt::time::sleep(Duration::from_millis(1)).await;
                }
            };
            assert!(timeout(Duration::from_secs(60), waiting).await.is_ok());
            machine.press(1, 6);
            machine.compositor.until(&["key 0x6 true"]).await;
            machine.press(1, 0);
            machine.compositor.until(&["key 0x6 false"]).await;
        }
        assert_eq!(keyboard.asked(0x02, 1).len(), 1, "the halt is cleared");
    });
}

#[test]
fn a_controller_that_fails_ends_the_driver() {
    block_on(async {
        let machine = start(32, |_| {}).await;
        machine.bus.plug(1, Gadget::keyboard());
        machine.listens(1).await;
        machine.press(1, 9);
        machine.compositor.until(&["key 0x9 true"]).await;
        {
            let mut state = machine.bus.state.borrow_mut();
            // Host system error
            state.registers.insert(OPERATIONAL + 4, 1 << 2);
            machine.bus.port_event(&mut state, 1);
        }
        // The component manager starts it again; the keys are released.
        assert_ne!(machine.driver.exit_code().await, 0);
        machine.compositor.until(&["key 0x9 false"]).await;
    });
}
