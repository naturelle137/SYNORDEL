//! An NVMe controller in memory. It reads its registers like a real one, only
//! by looking at them again and again, and reaches memory through the "bus
//! addresses" of the emulated kernel, which are addresses of this process.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::Connection;
use synordel_contracts::block::{Block, block};
use synordel_contracts::pci::{PciError, PciFunction, PciInfo, pci_function};
use synordel_nvme::{Failure, Limits, run_with};
use synordel_rt::abi::authority;
use synordel_rt::exec;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, sleep};
use synordel_rt::{Access, Authority, Interrupt, Mapping, Memory, raw};

const REGISTERS: usize = 0x2000;
const PAGE: usize = 4096;

/// What the device does to commands.
#[derive(Default)]
pub struct Faults {
    /// Number of the next I/O commands that are never answered.
    pub ignore: Cell<u32>,
    /// Status for the next I/O commands, with how many of them.
    pub fail: Cell<Option<(u16, u32)>>,
    /// Answers without raising the interrupt.
    pub silent: Cell<bool>,
    /// Never becomes ready again.
    pub dead: Cell<bool>,
    /// Sends an answer to a command that does not exist before every real one.
    pub confused: Cell<bool>,
    /// Does nothing with the commands it has been given.
    pub stalled: Cell<bool>,
    /// Answers in random order after a while.
    pub shuffled: Cell<bool>,
}

struct Pair {
    entries: u32,
    submission: u64,
    completion: u64,
    vector: usize,
    head: u32,
    completion_tail: u32,
    phase: bool,
}

pub struct Device {
    pub block_size: usize,
    pub disk: RefCell<Vec<u8>>,
    /// Written, but not flushed.
    pub dirty: Cell<bool>,
    pub flushes: Cell<u32>,
    pub starts: Cell<u32>,
    /// Commands under way at most.
    pub most: Cell<usize>,
    pub volatile_cache: bool,
    pub vectors: u32,
    pub faults: Faults,
    pub shut_down: Cell<bool>,
    memory: Memory,
    registers: Mapping,
    interrupts: RefCell<Vec<Interrupt>>,
    pairs: RefCell<Vec<Option<Pair>>>,
    /// DMA memory stays for as long as the device could write to it.
    lent: RefCell<Vec<Memory>>,
    pub lent_bytes: Cell<u64>,
    authority: Authority,
    seed: Cell<u32>,
}

fn dma<T: Copy>(address: u64) -> T {
    // SAFETY: the driver handed out memory of this process that lives as long
    // as the device; types are plain integers.
    unsafe { (address as *const T).read_volatile() }
}

impl Device {
    pub fn new(block_size: usize, blocks: usize) -> Device {
        let memory = Memory::create(REGISTERS).unwrap();
        let registers = memory.map(Access::ReadWrite).unwrap();
        // Block commands, 1 second to start, queues of up to 64 entries
        registers.register::<u64>(0).write(1 << 37 | 2 << 24 | 63);
        // Left enabled by the firmware
        registers.register::<u32>(0x14).write(1);
        registers.register::<u32>(0x1c).write(1);
        let mask = authority::DMA | authority::INTERRUPTS;
        Device {
            block_size,
            disk: RefCell::new(vec![0; block_size * blocks]),
            dirty: Cell::new(false),
            flushes: Cell::new(0),
            starts: Cell::new(0),
            most: Cell::new(0),
            volatile_cache: true,
            vectors: 2,
            faults: Faults::default(),
            shut_down: Cell::new(false),
            memory,
            registers,
            interrupts: RefCell::default(),
            pairs: RefCell::default(),
            lent: RefCell::default(),
            lent_bytes: Cell::new(0),
            authority: Authority::from(synordel_rt::Handle::from_raw(raw::host::create_authority(
                mask,
            ))),
            seed: Cell::new(1),
        }
    }

    fn read(&self, offset: usize) -> u32 {
        self.registers.register::<u32>(offset).read()
    }

    fn write(&self, offset: usize, value: u32) {
        self.registers.register::<u32>(offset).write(value);
    }

    fn random(&self, below: usize) -> usize {
        let next = self
            .seed
            .get()
            .wrapping_mul(1_103_515_245)
            .wrapping_add(12345);
        self.seed.set(next);
        (next >> 8) as usize % below
    }

    /// Looks at the registers until the test ends.
    pub async fn work(self: Rc<Self>) {
        let mut waiting = Vec::new();
        loop {
            sleep(Duration::from_micros(20)).await;
            let configuration = self.read(0x14);
            let enabled = configuration & 1 != 0;
            let ready = self.read(0x1c) & 1 != 0;
            if !enabled {
                waiting.clear();
                if ready {
                    self.pairs.borrow_mut().clear();
                    for doorbell in 0..4 {
                        self.write(0x1000 + 4 * doorbell, 0);
                    }
                    self.write(0x1c, 0);
                }
                continue;
            }
            if configuration & 1 << 14 != 0 {
                self.dirty.set(false);
                self.shut_down.set(true);
                self.write(0x1c, 1 | 2 << 2);
                continue;
            }
            if !ready {
                if self.faults.dead.get() {
                    continue;
                }
                assert_eq!(configuration >> 16 & 0xff, 0x46, "sizes of entries");
                let address =
                    |at: usize| u64::from(self.read(at)) | u64::from(self.read(at + 4)) << 32;
                *self.pairs.borrow_mut() = vec![Some(Pair {
                    entries: (self.read(0x24) & 0xfff) + 1,
                    submission: address(0x28),
                    completion: address(0x30),
                    vector: 0,
                    head: 0,
                    completion_tail: 0,
                    phase: true,
                })];
                self.starts.set(self.starts.get() + 1);
                self.write(0x1c, 1);
            }
            self.fetch(&mut waiting);
            self.most.set(self.most.get().max(waiting.len()));
            if self.faults.stalled.get() || self.faults.shuffled.get() && self.random(4) > 0 {
                continue;
            }
            while !waiting.is_empty() {
                let index = match self.faults.shuffled.get() {
                    true => self.random(waiting.len()),
                    false => 0,
                };
                let (queue, command) = waiting.remove(index);
                self.execute(queue, &command);
            }
        }
    }

    fn fetch(&self, waiting: &mut Vec<(usize, [u32; 16])>) {
        for (queue, pair) in self.pairs.borrow_mut().iter_mut().enumerate() {
            let Some(pair) = pair else { continue };
            let tail = self.read(0x1000 + 8 * queue);
            assert!(tail < pair.entries, "doorbell behind the queue");
            while pair.head != tail {
                waiting.push((queue, dma(pair.submission + u64::from(pair.head) * 64)));
                pair.head = (pair.head + 1) % pair.entries;
            }
        }
    }

    fn answer(&self, queue: usize, number: u32, result: u32, status: u16) {
        let mut pairs = self.pairs.borrow_mut();
        let Some(Some(pair)) = pairs.get_mut(queue) else {
            return;
        };
        let words = [
            result,
            0,
            pair.head | (queue as u32) << 16,
            number | u32::from(status << 1 | u16::from(pair.phase)) << 16,
        ];
        let at = pair.completion + u64::from(pair.completion_tail) * 16;
        // SAFETY: the completion queue of the driver, see `dma`.
        unsafe { (at as *mut [u32; 4]).write_volatile(words) };
        pair.completion_tail += 1;
        if pair.completion_tail == pair.entries {
            pair.completion_tail = 0;
            pair.phase = !pair.phase;
        }
        if queue > 0 && self.faults.silent.get() {
            return;
        }
        let interrupts = self.interrupts.borrow();
        raw::host::raise_interrupt(interrupts[pair.vector].raw()).unwrap();
    }

    /// Addresses of the parts of a transfer.
    fn pages(&self, command: &[u32; 16], length: usize) -> Vec<(u64, usize)> {
        let wide = |at: usize| u64::from(command[at]) | u64::from(command[at + 1]) << 32;
        let (first, second) = (wide(6), wide(8));
        let part = length.min(PAGE - first as usize % PAGE);
        let mut parts = vec![(first, part)];
        let mut left = length - part;
        let list = left > PAGE;
        let mut index = 0;
        while left > 0 {
            let address: u64 = if list {
                dma(second + 8 * index)
            } else {
                second
            };
            assert_eq!(address % PAGE as u64, 0);
            parts.push((address, left.min(PAGE)));
            left -= left.min(PAGE);
            index += 1;
        }
        parts
    }

    fn execute(&self, queue: usize, command: &[u32; 16]) {
        let number = command[0] >> 16;
        if queue == 0 {
            let status = self.administer(command);
            return self.answer(0, number, 0, status);
        }
        assert_eq!(command[1], 1, "namespace");
        if self.faults.ignore.get() > 0 {
            return self.faults.ignore.set(self.faults.ignore.get() - 1);
        }
        if self.faults.confused.get() {
            self.answer(queue, number ^ 0x5500, 0, 0);
            self.answer(queue, 0xffff, 0, 0);
        }
        if let Some((status, count)) = self.faults.fail.get().filter(|fail| fail.1 > 0) {
            self.faults.fail.set(Some((status, count - 1)));
            return self.answer(queue, number, 0, status);
        }
        let mut disk = self.disk.borrow_mut();
        match command[0] as u8 {
            0 => {
                self.flushes.set(self.flushes.get() + 1);
                self.dirty.set(false);
            }
            opcode @ (1 | 2) => {
                let lba = u64::from(command[10]) | u64::from(command[11]) << 32;
                let mut at = lba as usize * self.block_size;
                let length = ((command[12] & 0xffff) as usize + 1) * self.block_size;
                assert!(at + length <= disk.len(), "the driver checks the range");
                for (address, size) in self.pages(command, length) {
                    let part = &mut disk[at..at + size];
                    // SAFETY: transfer memory of the driver, see `dma`.
                    unsafe {
                        if opcode == 1 {
                            part.as_mut_ptr()
                                .copy_from_nonoverlapping(address as *const u8, size);
                        } else {
                            part.as_ptr()
                                .copy_to_nonoverlapping(address as *mut u8, size);
                        }
                    }
                    at += size;
                }
                self.dirty.set(self.dirty.get() || opcode == 1);
            }
            other => panic!("command {other:#x}"),
        }
        drop(disk);
        self.answer(queue, number, 0, 0);
    }

    fn administer(&self, command: &[u32; 16]) -> u16 {
        let address = u64::from(command[6]) | u64::from(command[7]) << 32;
        let mut pairs = self.pairs.borrow_mut();
        match (command[0] as u8, command[10] & 0xff) {
            (6, what) => {
                let mut answer = [0u8; PAGE];
                match what {
                    0 => {
                        assert_eq!(command[1], 1);
                        let blocks = (self.disk.borrow().len() / self.block_size) as u64;
                        answer[..8].copy_from_slice(&blocks.to_le_bytes());
                        answer[130] = self.block_size.trailing_zeros() as u8;
                    }
                    1 => {
                        answer[4..24].copy_from_slice(b"0815                ");
                        answer[24..64].copy_from_slice(&[b' '; 40]);
                        answer[24..29].copy_from_slice(b"Model");
                        // 128 KiB
                        answer[77] = 5;
                        answer[512..514].copy_from_slice(&[0x66, 0x44]);
                        answer[525] = self.volatile_cache.into();
                    }
                    2 => answer[0] = 1,
                    _ => return 2,
                }
                // SAFETY: the page the driver has named, see `dma`.
                unsafe { (address as *mut [u8; PAGE]).write(answer) };
            }
            (9, 7) => assert!(pairs.len() == 1, "before the queues are made"),
            (kind @ (5 | 1), 1) => {
                let entries = (command[10] >> 16) + 1;
                assert!(entries <= 64, "more than the controller has");
                assert!(command[11] & 1 != 0, "contiguous");
                if kind == 5 {
                    pairs.push(Some(Pair {
                        entries,
                        submission: 0,
                        completion: address,
                        vector: (command[11] >> 16) as usize,
                        head: 0,
                        completion_tail: 0,
                        phase: true,
                    }));
                } else {
                    assert_eq!(command[11] >> 16, 1);
                    let pair = pairs[1].as_mut().expect("completion queue first");
                    assert_eq!(pair.entries, entries);
                    pair.submission = address;
                }
            }
            (opcode, _) => panic!("admin command {opcode:#x}"),
        }
        0
    }
}

struct Function(Rc<Device>);

impl pci_function::Server for Function {
    async fn info(&self, _: &pci_function::Context) -> PciInfo {
        PciInfo::default()
    }

    async fn map_bar(
        &self,
        _: &pci_function::Context,
        index: u8,
    ) -> Result<pci_function::MapBarResult, PciError> {
        assert_eq!(index, 0);
        Ok(pci_function::MapBarResult {
            memory: self.0.memory.duplicate(synordel_rt::Rights::SAME).unwrap(),
            size: REGISTERS as u64,
        })
    }

    async fn enable_bus_mastering(&self, _: &pci_function::Context) -> Result<(), PciError> {
        assert_eq!(self.0.read(0x1c) & 1, 0, "the device was not stopped");
        Ok(())
    }

    async fn interrupts(
        &self,
        _: &pci_function::Context,
        count: u32,
    ) -> Result<Vec<Interrupt>, PciError> {
        if count > self.0.vectors {
            return Err(PciError::NoInterrupts);
        }
        let mut handed_out = Vec::new();
        let mut own = self.0.interrupts.borrow_mut();
        for _ in 0..count {
            let (interrupt, _) = Interrupt::create_msi(&self.0.authority).unwrap();
            handed_out.push(interrupt.duplicate(synordel_rt::Rights::SAME).unwrap());
            own.push(interrupt);
        }
        Ok(handed_out)
    }

    async fn allocate_dma(
        &self,
        _: &pci_function::Context,
        size: u64,
    ) -> Result<pci_function::AllocateDmaResult, PciError> {
        let (memory, bus_address) =
            Memory::create_dma(&self.0.authority, size as usize).map_err(|_| PciError::NoMemory)?;
        let shared = memory.duplicate(synordel_rt::Rights::SAME).unwrap();
        self.0.lent.borrow_mut().push(memory);
        self.0.lent_bytes.set(self.0.lent_bytes.get() + size);
        Ok(pci_function::AllocateDmaResult {
            memory: shared,
            bus_address,
        })
    }

    async fn read_config(&self, _: &pci_function::Context, _: u16, _: u8) -> Result<u32, PciError> {
        Err(PciError::Device)
    }
}

/// A driver with its device.
pub struct Machine {
    pub device: Rc<Device>,
    pub driver: Component,
    _work: exec::CancelOnDrop<()>,
}

/// Limit of a command where the device is not going to answer.
pub const PATIENCE: Duration = Duration::from_secs(2);

impl Machine {
    /// With the limits of the real driver: a host that pauses this process for
    /// a moment is no fault of the device.
    pub fn start(device: Device) -> Machine {
        Machine::with(device, Limits::default())
    }

    /// For devices that do not answer.
    pub fn impatient(device: Device) -> Machine {
        Machine::with(device, Limits { command: PATIENCE })
    }

    fn with(device: Device, limits: Limits) -> Machine {
        let device = Rc::new(device);
        let work = exec::spawn(device.clone().work()).cancel_on_drop();
        let (client, server) = synordel_contracts::pair::<PciFunction>().unwrap();
        let connection: Connection<PciFunction> = server.into();
        let function = Function(device.clone());
        exec::spawn(async move { pci_function::serve(connection, function).await });
        let driver =
            Builder::new()
                .capability("device", client)
                .spawn("nvme", move |startup| async move {
                    let result: Result<(), Failure> = run_with(startup, limits).await;
                    result
                });
        Machine {
            device,
            driver,
            _work: work,
        }
    }

    pub async fn client(&self) -> Client {
        self.driver.ready().await;
        let disk = self.driver.connect::<Block>().unwrap();
        let info = disk.info().await.unwrap();
        let buffer = disk.allocate_buffer(1 << 20).await.unwrap();
        Client {
            disk,
            info,
            id: buffer.id,
            buffer: buffer.buffer,
        }
    }
}

pub struct Client {
    pub disk: block::Client,
    pub info: block::Info,
    pub id: u32,
    pub buffer: Memory,
}

/// Ends a test that hangs.
pub fn run<F: Future>(test: F) -> F::Output {
    let limit = Duration::from_secs(120);
    exec::block_on(async {
        synordel_rt::time::timeout(limit, test)
            .await
            .expect("hangs")
    })
}
