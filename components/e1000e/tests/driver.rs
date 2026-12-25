//! The driver with a simulated 82574: it reads its registers like a real one,
//! only by looking at them again and again, and reaches memory through the
//! "bus addresses" of the emulated kernel, which are addresses of this process.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::Connection;
use synordel_contracts::network::Nic;
use synordel_contracts::network::nic::{self, NicError};
use synordel_contracts::pci::{PciError, PciFunction, PciInfo, pci_function};
use synordel_rt::abi::authority;
use synordel_rt::exec;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, sleep, timeout};
use synordel_rt::{Access, Authority, Interrupt, Mapping, Memory, raw};

const SIZE: usize = 0x6000;
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const RDBAL: usize = 0x2800;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;
const MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

struct Device {
    memory: Memory,
    registers: Mapping,
    interrupt: RefCell<Option<Interrupt>>,
    lent: RefCell<Vec<Memory>>,
    authority: Authority,
    sent: RefCell<Vec<Vec<u8>>>,
    device: u16,
    mastering: Cell<bool>,
}

impl Device {
    fn new(device: u16) -> Rc<Device> {
        let memory = Memory::create(SIZE).unwrap();
        let registers = memory.map(Access::ReadWrite).unwrap();
        // Left on by the firmware, with a link.
        registers.register::<u32>(STATUS).write(2);
        registers.register::<u32>(RCTL).write(2);
        registers.register::<u32>(TCTL).write(2);
        let low = u32::from_le_bytes([MAC[0], MAC[1], MAC[2], MAC[3]]);
        registers.register::<u32>(RAL).write(low);
        let high = u32::from_le_bytes([MAC[4], MAC[5], 0, 0x80]);
        registers.register::<u32>(RAH).write(high);
        let mask = authority::DMA | authority::INTERRUPTS;
        Rc::new(Device {
            memory,
            registers,
            interrupt: RefCell::default(),
            lent: RefCell::default(),
            authority: Authority::from(synordel_rt::Handle::from_raw(raw::host::create_authority(
                mask,
            ))),
            sent: RefCell::default(),
            device,
            mastering: Cell::new(false),
        })
    }

    fn read(&self, offset: usize) -> u32 {
        self.registers.register::<u32>(offset).read()
    }

    fn write(&self, offset: usize, value: u32) {
        self.registers.register::<u32>(offset).write(value);
    }

    fn base(&self, offset: usize) -> u64 {
        u64::from(self.read(offset)) | u64::from(self.read(offset + 4)) << 32
    }

    fn receives(&self) -> bool {
        self.read(RCTL) & 2 != 0
    }

    fn sends(&self) -> bool {
        self.read(TCTL) & 2 != 0
    }

    fn raise(&self) {
        let interrupt = self.interrupt.borrow();
        raw::host::raise_interrupt(interrupt.as_ref().unwrap().raw()).unwrap();
    }

    /// Finishes resets and sends what is queued, until the test ends.
    async fn work(self: Rc<Self>) {
        loop {
            sleep(Duration::from_micros(50)).await;
            let control = self.read(CTRL);
            if control & 1 << 26 != 0 {
                self.write(RCTL, 0);
                self.write(TCTL, 0);
                self.write(CTRL, control & !(1 << 26));
            }
            if !self.sends() {
                continue;
            }
            let (base, tail) = (self.base(TDBAL), self.read(TDT));
            let mut head = self.read(TDH);
            while head != tail {
                let descriptor = base + u64::from(head) * 16;
                // SAFETY: the ring and buffers of the driver live as long as
                // the device.
                unsafe {
                    let address = (descriptor as *const u64).read_volatile();
                    let length = ((descriptor + 8) as *const u16).read_volatile();
                    let frame = std::slice::from_raw_parts(address as *const u8, length.into());
                    self.sent.borrow_mut().push(frame.to_vec());
                    ((descriptor + 12) as *mut u8).write_volatile(1);
                }
                head = (head + 1) % 64;
                self.write(TDH, head);
            }
        }
    }

    /// A frame arrives: into the next descriptor, with `status` and a claimed
    /// `length`. False if the driver has offered none.
    fn arrive(&self, data: &[u8], length: u16, status: u8) -> bool {
        let head = self.read(RDH);
        if !self.receives() || head == self.read(RDT) {
            return false;
        }
        let descriptor = self.base(RDBAL) + u64::from(head) * 16;
        // SAFETY: as above.
        unsafe {
            let address = (descriptor as *const u64).read_volatile();
            let target = address as *mut u8;
            target.copy_from_nonoverlapping(data.as_ptr(), data.len().min(2048));
            ((descriptor + 8) as *mut u16).write_volatile(length);
            ((descriptor + 12) as *mut u8).write_volatile(status);
        }
        self.write(RDH, (head + 1) % 64);
        self.raise();
        true
    }
}

struct Function(Rc<Device>);

impl pci_function::Server for Function {
    async fn info(&self, _: &pci_function::Context) -> PciInfo {
        PciInfo {
            vendor: 0x8086,
            device: self.0.device,
            class: 2,
            ..PciInfo::default()
        }
    }

    async fn map_bar(
        &self,
        _: &pci_function::Context,
        _: u8,
    ) -> Result<pci_function::MapBarResult, PciError> {
        Ok(pci_function::MapBarResult {
            memory: self.0.memory.duplicate(synordel_rt::Rights::SAME).unwrap(),
            size: SIZE as u64,
        })
    }

    async fn enable_bus_mastering(&self, _: &pci_function::Context) -> Result<(), PciError> {
        assert!(!self.0.receives() && !self.0.sends(), "not stopped");
        self.0.mastering.set(true);
        Ok(())
    }

    async fn interrupts(
        &self,
        _: &pci_function::Context,
        count: u32,
    ) -> Result<Vec<Interrupt>, PciError> {
        assert_eq!(count, 1);
        let (interrupt, _) = Interrupt::create_msi(&self.0.authority).unwrap();
        let handed = interrupt.duplicate(synordel_rt::Rights::SAME).unwrap();
        self.0.interrupt.replace(Some(interrupt));
        Ok(vec![handed])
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
        Ok(pci_function::AllocateDmaResult {
            memory: shared,
            bus_address,
        })
    }

    async fn read_config(&self, _: &pci_function::Context, _: u16, _: u8) -> Result<u32, PciError> {
        Err(PciError::Device)
    }
}

struct Machine {
    device: Rc<Device>,
    driver: Component,
    _work: exec::CancelOnDrop<()>,
}

impl Machine {
    fn start(device: Rc<Device>) -> Machine {
        let work = exec::spawn(device.clone().work()).cancel_on_drop();
        let (client, server) = synordel_contracts::pair::<PciFunction>().unwrap();
        let connection: Connection<PciFunction> = server.into();
        let function = Function(device.clone());
        exec::spawn(async move { pci_function::serve(connection, function).await });
        let driver = Builder::new()
            .capability("device", client)
            .spawn("e1000e", synordel_e1000e::run);
        Machine {
            device,
            driver,
            _work: work,
        }
    }

    async fn client(&self) -> nic::Client {
        self.driver.ready().await;
        self.driver.connect::<Nic>().unwrap()
    }
}

fn run<F: Future>(test: F) -> F::Output {
    exec::block_on(async {
        timeout(Duration::from_secs(120), test)
            .await
            .expect("hangs")
    })
}

async fn until(condition: impl Fn() -> bool) {
    while !condition() {
        sleep(Duration::from_millis(1)).await;
    }
}

fn frame(length: usize, mark: u8) -> Vec<u8> {
    (0..length).map(|i| mark.wrapping_add(i as u8)).collect()
}

async fn received(events: &mut synordel_contracts::network::nic::Events) -> Vec<u8> {
    loop {
        if let Some(nic::Event::Received { frame }) = events.next().await {
            return frame;
        }
    }
}

#[test]
fn is_off_until_switched_on() {
    run(async {
        let machine = Machine::start(Device::new(0x10d3));
        let nic = machine.client().await;
        let info = nic.info().await.unwrap();
        assert_eq!(info.mac, MAC);
        assert_eq!(info.mtu, 1500);
        assert!(info.link);
        // Whatever the firmware left running is off.
        assert!(!machine.device.receives() && !machine.device.sends());
        assert!(!machine.device.arrive(&frame(60, 1), 60, 3));
        let error = nic.send(&frame(60, 1)).await.unwrap_err();
        assert_eq!(error.service(), Some(NicError::Down));
        nic.set_enabled(true).await.unwrap();
        assert!(machine.device.receives() && machine.device.sends());
        nic.set_enabled(false).await.unwrap();
        assert!(!machine.device.receives() && !machine.device.sends());
        assert!(machine.device.sent.borrow().is_empty());
    });
}

#[test]
fn frames_go_both_ways_around_the_rings() {
    run(async {
        let machine = Machine::start(Device::new(0x10d3));
        let nic = machine.client().await;
        let mut events = nic.events();
        nic.set_enabled(true).await.unwrap();
        for round in 0..200u8 {
            let out = frame(60 + usize::from(round) * 7, round);
            nic.send(&out).await.unwrap();
            until(|| machine.device.sent.borrow().len() > usize::from(round)).await;
            assert_eq!(machine.device.sent.borrow()[usize::from(round)], out);
            let back = frame(1514 - usize::from(round), !round);
            assert!(
                machine.device.arrive(&back, back.len() as u16, 3),
                "{round}"
            );
            assert_eq!(received(&mut events).await, back);
        }
    });
}

#[test]
fn what_the_device_says_is_checked() {
    run(async {
        let machine = Machine::start(Device::new(0x10d3));
        let nic = machine.client().await;
        let mut events = nic.events();
        nic.set_enabled(true).await.unwrap();
        for length in [0, 13, 1515 + 600, u16::MAX] {
            assert!(machine.device.arrive(&frame(60, 1), length, 3));
        }
        // A frame over two buffers: both parts are dropped.
        assert!(machine.device.arrive(&frame(2048, 2), 2048, 1));
        assert!(machine.device.arrive(&frame(60, 3), 60, 3));
        let good = frame(64, 4);
        assert!(machine.device.arrive(&good, 64, 3));
        assert_eq!(received(&mut events).await, good);
        for length in [13, 1515] {
            let error = nic.send(&frame(length, 0)).await.unwrap_err();
            assert_eq!(error.service(), Some(NicError::BadFrame), "{length}");
        }
    });
}

#[test]
fn the_link_is_reported_and_the_adapter_goes_off_with_its_client() {
    run(async {
        let machine = Machine::start(Device::new(0x10d3));
        let nic = machine.client().await;
        let mut events = nic.events();
        nic.set_enabled(true).await.unwrap();
        machine.device.write(STATUS, 0);
        machine.device.raise();
        let Some(nic::Event::Link { up }) = events.next().await else {
            panic!("no event");
        };
        assert!(!up);
        drop(events);
        drop(nic);
        until(|| !machine.device.receives() && !machine.device.sends()).await;
    });
}

#[test]
fn other_makes_are_left_alone() {
    run(async {
        let machine = Machine::start(Device::new(0x10c9));
        let nic = machine.client().await;
        let error = nic.info().await.unwrap_err();
        assert_eq!(error.service(), Some(NicError::Unsupported));
        let error = nic.set_enabled(true).await.unwrap_err();
        assert_eq!(error.service(), Some(NicError::Unsupported));
        // Not touched: what the firmware did is still there.
        assert!(machine.device.receives() && !machine.device.mastering.get());
    });
}
