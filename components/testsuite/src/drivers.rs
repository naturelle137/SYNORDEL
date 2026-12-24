//! Drivers for two devices that QEMU offers for such purposes. They use
//! everything the bus service has: registers, DMA, MSI and MSI-X.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_contracts::pci::{PciFunction, pci_function};
use synordel_rt::time::timeout;
use synordel_rt::{Access, Interrupt, Mapping, Startup, error};

use crate::probes::{Checks, serve};
use crate::{Outcome, check, text};

/// Far more than any device needs, even in software emulation.
const PATIENCE: Duration = Duration::from_secs(20);

/// Registers and interrupts of the function this driver was started for.
struct Device {
    function: pci_function::Client,
    registers: Mapping,
    interrupts: Vec<Interrupt>,
}

impl Device {
    async fn open(startup: &Startup, interrupts: u32) -> Outcome<Device> {
        let function = startup.take_client::<PciFunction>("device").map_err(text)?;
        // Message interrupts are writes to memory, too.
        function.enable_bus_mastering().await.map_err(text)?;
        let bar = function.map_bar(0).await.map_err(text)?;
        let registers = bar.memory.map(Access::ReadWrite).map_err(text)?;
        let interrupts = function.interrupts(interrupts).await.map_err(text)?;
        Ok(Device {
            function,
            registers,
            interrupts,
        })
    }

    fn read(&self, register: usize) -> u32 {
        self.registers.register::<u32>(register).read()
    }

    fn write(&self, register: usize, value: u32) {
        self.registers.register::<u32>(register).write(value);
    }

    fn write_wide(&self, register: usize, value: u64) {
        self.registers.register::<u64>(register).write(value);
    }

    async fn interrupt(&self, index: usize) -> Outcome {
        let interrupt = &self.interrupts[index];
        match timeout(PATIENCE, interrupt.wait()).await {
            Ok(result) => result.map_err(text)?,
            Err(_) => return Err(alloc::format!("interrupt {index} does not arrive")),
        }
        interrupt.ack().map_err(text)
    }
}

/// Serves `Probe` once the device is there; ends the driver otherwise.
async fn serve_device<R: Checks + Clone>(startup: Startup, device: Outcome<R>) {
    match device {
        Ok(device) => {
            startup
                .serve_clients(|client| serve(client, device.clone()))
                .await;
        }
        Err(reason) => error!("{reason}"),
    }
}

/// `test-edu`: QEMU `docs/specs/edu.rst`.
pub async fn edu(startup: Startup) {
    let device = Device::open(&startup, 1).await;
    serve_device(startup, device.map(|device| Edu(Rc::new(device)))).await;
}

#[derive(Clone)]
struct Edu(Rc<Device>);

impl Edu {
    const IDENTITY: usize = 0x00;
    const INVERTED: usize = 0x04;
    const FACTORIAL: usize = 0x08;
    const STATUS: usize = 0x20;
    const INTERRUPT_STATUS: usize = 0x24;
    const INTERRUPT_ACK: usize = 0x64;
    const DMA_SOURCE: usize = 0x80;
    const DMA_TARGET: usize = 0x88;
    const DMA_COUNT: usize = 0x90;
    const DMA_COMMAND: usize = 0x98;
    const BUFFER: u64 = 0x40000;

    fn registers(&self) -> Outcome {
        let device = &self.0;
        check!(device.read(Self::IDENTITY) & 0xffff == 0x00ed);
        device.write(Self::INVERTED, 0x1234_5678);
        check!(device.read(Self::INVERTED) == !0x1234_5678);
        Ok(())
    }

    async fn message(&self) -> Outcome {
        let device = &self.0;
        // Interrupt when the result is there.
        device.write(Self::STATUS, 0x80);
        device.write(Self::FACTORIAL, 10);
        device.interrupt(0).await?;
        check!(device.read(Self::FACTORIAL) == 3_628_800);
        let status = device.read(Self::INTERRUPT_STATUS);
        check!(status == 1, "interrupt status {status:#x}");
        device.write(Self::INTERRUPT_ACK, status);
        Ok(())
    }

    /// Moves data into the device and back to another place.
    async fn dma(&self) -> Outcome {
        const TO_MEMORY: u32 = 2;
        const START_WITH_INTERRUPT: u32 = 1 | 4;
        let device = &self.0;
        let memory = device.function.allocate_dma(8192).await.map_err(text)?;
        let bus = memory.bus_address;
        let sample: Vec<u8> = (0..4096u32).map(|index| (index * 7 % 251) as u8).collect();
        memory.memory.write(0, &sample).map_err(text)?;
        for (source, target, direction) in [
            (bus, Self::BUFFER, 0),
            (Self::BUFFER, bus + 4096, TO_MEMORY),
        ] {
            device.write_wide(Self::DMA_SOURCE, source);
            device.write_wide(Self::DMA_TARGET, target);
            device.write_wide(Self::DMA_COUNT, 4096);
            device.write(Self::DMA_COMMAND, START_WITH_INTERRUPT | direction);
            device.interrupt(0).await?;
            device.write(Self::INTERRUPT_ACK, 0x100);
        }
        let mut result = alloc::vec![0; 4096];
        memory.memory.read(4096, &mut result).map_err(text)?;
        check!(result == sample, "the data has changed on its way");
        Ok(())
    }
}

impl Checks for Edu {
    async fn run(&self, check: &str) -> Outcome {
        match check {
            "registers" => self.registers(),
            "message" => self.message().await,
            "dma" => self.dma().await,
            _ => Err("unknown check".into()),
        }
    }
}

/// `test-network`: an Intel 82576, whose vectors can be raised one by one.
/// It supports function level reset.
pub async fn network(startup: Startup) {
    let device = Device::open(&startup, Network::COUNT).await;
    let network = device.map(|device| Network(Rc::new(device)));
    serve_device(startup, network.and_then(Network::check_reset)).await;
}

#[derive(Clone)]
struct Network(Rc<Device>);

impl Network {
    const COUNT: u32 = 3;
    const MODE: usize = 0x1514;
    const RAISE: usize = 0x1520;
    const ENABLE: usize = 0x1524;
    const CAUSE: usize = 0x1580;
    /// One vector for each cause.
    const SEPARATE_VECTORS: u32 = 1 << 4;

    /// The bus service resets the device between two drivers, so what
    /// `vectors` has set must be gone.
    fn check_reset(self) -> Outcome<Self> {
        let mode = self.0.read(Self::MODE);
        check!(mode == 0, "mode {mode:#x} is left from an earlier driver");
        Ok(self)
    }

    /// Every cause arrives at its own vector.
    async fn vectors(&self) -> Outcome {
        let device = &self.0;
        device.write(Self::MODE, Self::SEPARATE_VECTORS);
        device.write(Self::ENABLE, (1 << Self::COUNT) - 1);
        for index in 0..device.interrupts.len() {
            device.write(Self::RAISE, 1 << index);
            device.interrupt(index).await?;
            device.write(Self::CAUSE, 1 << index);
            // QEMU repeats an interrupt once after the shortest pause between
            // two, so nothing can be said about those that came already.
            for (other, interrupt) in device.interrupts.iter().enumerate().skip(index + 1) {
                let pending = interrupt.observe().map_err(text)? != 0;
                check!(!pending, "{index} has also raised {other}");
            }
        }
        Ok(())
    }
}

impl Checks for Network {
    async fn run(&self, check: &str) -> Outcome {
        match check {
            "vectors" => self.vectors().await,
            _ => Err("unknown check".into()),
        }
    }
}
