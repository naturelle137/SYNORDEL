//! The bus service over a machine that exists only in memory: two buses with
//! a few functions whose configuration space reacts like the real one.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::CallError;
use synordel_contracts::pci::{PciAddress, PciBus, PciError, pci_bus, pci_function};
use synordel_pci::Machine;
use synordel_rt::abi::{MsiInfo, authority};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Component;
use synordel_rt::{Access, Authority, Error, Handle, Interrupt, Memory, Result, raw};

const REGISTERS: u64 = 0x8000_0000;
const TABLE: usize = 0x2000;

const fn at(bus: u8, device: u8, function: u8) -> PciAddress {
    PciAddress {
        bus,
        device,
        function,
    }
}

/// Configuration space of one function.
struct Device {
    bytes: Vec<u8>,
    /// Sizes of the BARs, bits below cannot be changed.
    bars: [u64; 6],
    /// Offset of the PCI Express capability if it can reset.
    reset: Option<usize>,
    resets: u32,
}

impl Device {
    fn new(vendor: u16, class: [u8; 3], header: u8) -> Device {
        let mut bytes = vec![0; 4096];
        bytes[0..2].copy_from_slice(&vendor.to_le_bytes());
        bytes[2] = 7;
        bytes[9..12].copy_from_slice(&class);
        bytes[14] = header;
        Device {
            bytes,
            bars: [0; 6],
            reset: None,
            resets: 0,
        }
    }

    fn set(&mut self, offset: usize, bytes: &[u8]) {
        self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
    }

    /// 64-bit BAR.
    fn bar(mut self, index: usize, address: u64, size: u64) -> Self {
        self.set(16 + 4 * index, &(address | 4).to_le_bytes());
        self.bars[index] = size;
        self
    }

    /// Adds a capability in front of the others.
    fn capability(mut self, offset: u8, id: u8, content: &[u8]) -> Self {
        let next = self.bytes[0x34];
        self.bytes[0x34] = offset;
        self.bytes[6] |= 1 << 4;
        self.set(offset.into(), &[id, next]);
        self.set(usize::from(offset) + 2, content);
        self
    }

    fn resettable(self) -> Self {
        let mut device = self.capability(0x80, 0x10, &[2, 0, 0, 0, 0, 0x10]);
        device.reset = Some(0x80);
        device
    }

    fn write(&mut self, offset: usize, value: &[u8]) {
        assert!(!(0..4).contains(&offset) && offset != 14, "read-only");
        self.set(offset, value);
        for (index, size) in self.bars.into_iter().enumerate() {
            let place = 16 + 4 * index;
            if size != 0 && (place..place + 8).contains(&offset) {
                let bytes = *self.bytes[place..].first_chunk().unwrap();
                let address = u64::from_le_bytes(bytes) & !(size - 1);
                self.set(place, &(address | 4).to_le_bytes());
            }
        }
        if let Some(express) = self.reset
            && self.bytes[express + 9] & 0x80 != 0
        {
            self.resets += 1;
            self.set(4, &[0, 0]);
            self.set(16, &[0; 24]);
            self.set(express + 8, &[0, 0]);
        }
    }

    fn command(&self) -> u8 {
        self.bytes[4]
    }
}

struct Simulation {
    functions: RefCell<BTreeMap<(u8, u8, u8), Device>>,
    memory: Memory,
    authority: Authority,
    messages: Cell<u32>,
}

#[derive(Clone)]
struct Shared(Rc<Simulation>);

impl Machine for Shared {
    fn buses(&self) -> (u8, u8) {
        (0, 255)
    }

    fn read(&self, address: PciAddress, offset: u16, width: u8) -> u32 {
        assert!(offset.is_multiple_of(width.into()));
        let functions = self.0.functions.borrow();
        let mut bytes = [0xff; 4];
        let width = usize::from(width);
        if let Some(device) = functions.get(&(address.bus, address.device, address.function)) {
            let offset = usize::from(offset);
            bytes = [0; 4];
            bytes[..width].copy_from_slice(&device.bytes[offset..offset + width]);
        }
        u32::from_le_bytes(bytes)
    }

    fn write(&self, address: PciAddress, offset: u16, width: u8, value: u32) {
        assert!(offset.is_multiple_of(width.into()));
        let mut functions = self.0.functions.borrow_mut();
        let key = (address.bus, address.device, address.function);
        let device = functions.get_mut(&key).expect("write to nothing");
        device.write(offset.into(), &value.to_le_bytes()[..width.into()]);
    }

    fn registers(&self, address: u64, size: usize) -> Result<Memory> {
        let offset = address.checked_sub(REGISTERS).ok_or(Error::Denied)?;
        self.0.memory.slice(offset as usize, size)
    }

    fn create_interrupt(&self) -> Result<(Interrupt, MsiInfo)> {
        let (interrupt, _) = Interrupt::create_msi(&self.0.authority)?;
        self.0.messages.set(self.0.messages.get() + 1);
        let info = MsiInfo {
            address: 0xfee0_1000,
            data: 0x40 + self.0.messages.get(),
            ..MsiInfo::default()
        };
        Ok((interrupt, info))
    }

    fn create_dma(&self, size: usize) -> Result<(Memory, u64)> {
        Memory::create_dma(&self.0.authority, size)
    }
}

/// Bus 0 with a bridge to bus 3; the bridge there points back to bus 0.
fn machine() -> Shared {
    // 8 vectors, table in BAR 0.
    let msi_x = [7, 0, TABLE as u8, (TABLE >> 8) as u8, 0, 0];
    let mut left = Device::new(0x1b36, [2, 8, 1], 0)
        .bar(0, REGISTERS + 0x8000, 0x1000)
        .resettable();
    left.bytes[4] = 6;
    let disk = Device::new(0x1b36, [2, 8, 1], 0)
        .bar(0, REGISTERS, 0x4000)
        .capability(0x40, 0x11, &msi_x)
        .resettable();
    let network = Device::new(0x8086, [0, 0, 2], 0)
        .bar(0, REGISTERS + 0x4000, 0x1000)
        // 64-bit address and masks.
        .capability(0x50, 5, &[0x80, 1]);
    let bridge = |to| {
        let mut bridge = Device::new(0x1b36, [0, 4, 6], 1);
        bridge.bytes[0x19] = to;
        bridge
    };
    let mut host = Device::new(0x8086, [0, 0, 6], 0x80);
    host.bytes[4] = 7;
    // The firmware has left a device at work, and one is on the screen.
    let mut busy = Device::new(0x8086, [1, 6, 1], 0);
    busy.bytes[4] = 7;
    let mut screen = Device::new(0x1234, [0, 0, 3], 0);
    screen.bytes[4] = 7;
    // Common configuration at 0x0000 of BAR 4, another structure before it.
    let virtio = Device::new(0x1af4, [0, 0, 3], 0)
        .bar(4, REGISTERS + 0xc000, 0x4000)
        .capability(0x40, 9, &[16, 1, 4, 0, 0, 0, 0, 0, 0, 0, 0x38, 0, 0, 0])
        .capability(0x60, 9, &[16, 2, 4, 0, 0, 0, 0, 0x10, 0, 0, 0, 1, 0, 0]);
    let authority = raw::host::create_authority(authority::INTERRUPTS | authority::DMA);
    Shared(Rc::new(Simulation {
        functions: RefCell::new(BTreeMap::from([
            ((0, 0, 0), host),
            ((0, 0, 5), busy),
            ((0, 1, 0), screen),
            ((0, 3, 0), virtio),
            ((0, 2, 0), bridge(3)),
            ((3, 0, 0), disk),
            ((3, 1, 0), network),
            ((3, 1, 1), Device::new(0x8086, [0, 0, 2], 0)),
            ((3, 2, 0), bridge(0)),
            ((3, 3, 0), left),
        ])),
        memory: Memory::create(0x10000).unwrap(),
        authority: Handle::from_raw(authority).into(),
        messages: Cell::new(0),
    }))
}

fn with_bus<F: Future<Output = ()>>(test: impl FnOnce(Shared, Component, pci_bus::Client) -> F) {
    block_on(async {
        let machine = machine();
        let service = Component::spawn("pci", {
            let machine = machine.clone();
            |startup| synordel_pci::run(startup, machine)
        });
        service.ready().await;
        let bus = service.connect::<PciBus>().unwrap();
        test(machine, service, bus).await;
    });
}

async fn open(bus: &pci_bus::Client, address: PciAddress) -> pci_function::Client {
    bus.open(address).await.unwrap().into_client()
}

fn refused<T>(error: PciError) -> std::result::Result<T, CallError<PciError>> {
    Err(CallError::Service(error))
}

const DISK: PciAddress = at(3, 0, 0);
/// A virtio device without function reset.
const PICTURE: PciAddress = at(0, 3, 0);
/// Where its status is.
const STATUS: usize = 0xc014;
const NETWORK: PciAddress = at(3, 1, 0);
/// Still at work when the service starts.
const LEFT: PciAddress = at(3, 3, 0);

#[test]
fn functions_behind_bridges_are_found_once() {
    with_bus(|machine, _, bus| async move {
        let functions = bus.functions().await.unwrap();
        let addresses: Vec<_> = functions.iter().map(|f| f.address).collect();
        // Function 1 of the network card is hidden: its function 0 does not
        // say that there are more.
        assert_eq!(
            addresses,
            [
                at(0, 0, 0),
                at(0, 0, 5),
                at(0, 1, 0),
                at(0, 2, 0),
                PICTURE,
                DISK,
                NETWORK,
                at(3, 2, 0),
                LEFT
            ]
        );
        let disk = functions[5];
        assert_eq!((disk.vendor, disk.device), (0x1b36, 7));
        assert_eq!((disk.class, disk.subclass, disk.interface), (1, 8, 2));
        let command = |key| machine.0.functions.borrow()[&key].command() & 4;
        assert_eq!(command((0, 0, 5)), 0, "still a bus master");
        assert_eq!(command((0, 0, 0)), 4);
        assert_eq!(command((0, 1, 0)), 4);
        for address in [at(0, 0, 0), at(0, 2, 0), at(9, 0, 0), at(3, 1, 1)] {
            let result = bus.open(address).await.map(drop);
            assert_eq!(result, refused(PciError::NoSuchFunction));
        }
    });
}

#[test]
fn a_function_has_one_owner_and_ends_with_it() {
    with_bus(|machine, _, bus| async move {
        let disk = open(&bus, DISK).await;
        assert_eq!(disk.info().await.unwrap().address, DISK);
        assert_eq!(bus.open(DISK).await.map(drop), refused(PciError::InUse));
        let bar = disk.map_bar(0).await.unwrap();
        assert_eq!(bar.size, 0x4000);
        assert_eq!(bar.memory.size(), Ok(0x4000));
        let again = disk.map_bar(0).await.unwrap().memory;
        bar.memory.write(0x100, b"hello").unwrap();
        let mut bytes = [0; 5];
        again.read(0x100, &mut bytes).unwrap();
        assert_eq!(&bytes, b"hello");
        for index in [1, 2, 6, 255] {
            assert_eq!(
                disk.map_bar(index).await.map(drop),
                refused(PciError::NoSuchBar)
            );
        }
        disk.enable_bus_mastering().await.unwrap();
        let dma = disk.allocate_dma(5000).await.unwrap();
        assert_eq!(dma.memory.size(), Ok(8192));
        let vectors = disk.interrupts(2).await.unwrap();
        let state = |machine: &Shared| {
            let functions = machine.0.functions.borrow();
            let disk = &functions[&(3, 0, 0)];
            (disk.command() & 6, disk.bytes[0x43] >> 6, disk.resets)
        };
        // Memory and bus master; MSI-X enabled and not masked.
        assert_eq!(state(&machine), (6, 2, 0));

        drop(disk);
        // Waits until the device has been stopped and reset.
        let disk = open(&bus, DISK).await;
        assert_eq!(state(&machine), (2, 0, 1));
        assert_eq!(bar.memory.read(0, &mut bytes), Err(Error::Revoked));
        assert_eq!(again.read(0, &mut bytes), Err(Error::Revoked));
        assert_eq!(vectors[0].ack(), Err(Error::Revoked));
        // Clients of the driver may still use it.
        dma.memory.write(0, b"x").unwrap();
        // The address was restored after the reset.
        assert_eq!(disk.map_bar(0).await.unwrap().size, 0x4000);
    });
}

#[test]
fn a_device_left_at_work_is_reset_before_its_first_driver() {
    with_bus(|machine, _, bus| async move {
        let state = || {
            let functions = machine.0.functions.borrow();
            let device = &functions[&(3, 3, 0)];
            (device.command() & 4, device.resets)
        };
        // Quiet at once; the reset takes time and waits until it is needed.
        assert_eq!(state(), (0, 0));
        let device = open(&bus, LEFT).await;
        assert_eq!(state(), (0, 1));
        assert_eq!(device.map_bar(0).await.unwrap().size, 0x1000);
        drop(device);
        // It has not used memory since.
        open(&bus, LEFT).await;
        assert_eq!(state(), (0, 1));
        // One that was not at work is not reset.
        open(&bus, DISK).await;
        assert_eq!(machine.0.functions.borrow()[&(3, 0, 0)].resets, 0);
    });
}

#[test]
fn message_interrupts_are_programmed() {
    with_bus(|machine, _, bus| async move {
        let disk = open(&bus, DISK).await;
        for count in [0, 9, 1000] {
            assert_eq!(
                disk.interrupts(count).await.map(drop),
                refused(PciError::NoInterrupts)
            );
        }
        assert_eq!(disk.interrupts(3).await.unwrap().len(), 3);
        assert_eq!(disk.interrupts(1).await.map(drop), refused(PciError::InUse));
        let table = machine.0.memory.map(Access::Read).unwrap();
        let table = &table.as_slice_of::<u32>()[TABLE / 4..];
        assert_eq!(table[..4], [0xfee0_1000, 0, 0x41, 0]);
        assert_eq!(table[8..12], [0xfee0_1000, 0, 0x43, 0]);
        // The rest is masked.
        assert!((3..8).all(|entry| table[entry * 4 + 3] == 1));

        let network = open(&bus, NETWORK).await;
        assert_eq!(
            network.interrupts(2).await.map(drop),
            refused(PciError::NoInterrupts)
        );
        assert_eq!(network.interrupts(1).await.unwrap().len(), 1);
        let config = |offset, width| network.read_config(offset, width);
        assert_eq!(config(0x52, 2).await, Ok(0x181));
        assert_eq!(config(0x54, 4).await, Ok(0xfee0_1000));
        assert_eq!(config(0x5c, 2).await, Ok(0x44));
        for (offset, width) in [(1, 2), (0, 3), (4096, 4), (2, 4), (0, 0)] {
            assert_eq!(config(offset, width).await, refused(PciError::Device));
        }
    });
}

#[test]
fn memory_of_a_device_without_reset_is_kept() {
    with_bus(|_, _, bus| async move {
        let network = open(&bus, NETWORK).await;
        let first = network.allocate_dma(4096).await.unwrap();
        network.enable_bus_mastering().await.unwrap();
        drop(network);
        let network = open(&bus, NETWORK).await;
        // Usable for others only after the next driver has reset the device;
        // whether it is still held cannot be seen from outside, but the next
        // one must work.
        let second = network.allocate_dma(4096).await.unwrap();
        assert_ne!(first.bus_address, second.bus_address);
        network.enable_bus_mastering().await.unwrap();
        assert_eq!(
            network.allocate_dma(1 << 40).await.map(drop),
            refused(PciError::NoMemory)
        );
        assert_eq!(
            network.allocate_dma(0).await.map(drop),
            refused(PciError::NoMemory)
        );
        // 64 MiB for one function.
        network.allocate_dma(63 << 20).await.unwrap();
        assert_eq!(
            network.allocate_dma(2 << 20).await.map(drop),
            refused(PciError::NoMemory)
        );
    });
}

#[test]
fn a_virtio_device_is_reset_when_its_driver_ends() {
    with_bus(|machine, _, bus| async move {
        let status = |value| machine.0.memory.write(STATUS, &[value]).unwrap();
        let read = || {
            let mut byte = [0];
            machine.0.memory.read(STATUS, &mut byte).unwrap();
            byte[0]
        };
        let device = open(&bus, PICTURE).await;
        device.enable_bus_mastering().await.unwrap();
        status(15);
        drop(device);
        // The next owner gets it when the last one has been taken apart.
        let device = open(&bus, PICTURE).await;
        assert_eq!(
            read(),
            0,
            "the device still shows the picture of its driver"
        );
        drop(device);
    });
}

#[test]
fn devices_are_quiet_after_the_end_of_the_service() {
    with_bus(|machine, service, bus| async move {
        let disk = open(&bus, DISK).await;
        disk.enable_bus_mastering().await.unwrap();
        assert_eq!(service.terminate().await, 0);
        assert_eq!(machine.0.functions.borrow()[&(3, 0, 0)].command() & 4, 0);
    });
}

#[test]
fn damaged_configuration_space_does_no_harm() {
    // A capability list in a circle, a table outside of its BAR.
    let changes: [&[(usize, u8)]; 4] = [
        &[(0x41, 0x80), (0x81, 0x40)],
        &[(0x46, 0xff)],
        &[(0x44, 0x05)],
        &[(0x34, 0xff), (0xfd, 0xff)],
    ];
    for change in changes {
        with_bus(|machine, _, bus| async move {
            for (offset, value) in change {
                let mut functions = machine.0.functions.borrow_mut();
                functions.get_mut(&(3, 0, 0)).unwrap().bytes[*offset] = *value;
            }
            let disk = open(&bus, DISK).await;
            // Refused or not, but answered.
            let _ = disk.interrupts(1).await.map(drop);
            disk.enable_bus_mastering().await.unwrap();
            drop(disk);
            open(&bus, DISK).await;
        });
    }
}
