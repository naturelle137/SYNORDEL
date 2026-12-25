//! The controller: reset, the rings for commands to the codec, and the one
//! output stream.

use alloc::rc::Rc;
use core::cell::{Cell, RefCell};

use synordel_contracts::pci::pci_function::{self, AllocateDmaResult};
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Access, Interrupt, Mapping, Memory, warn};

use crate::codec::{self, Commands};
use crate::registers::*;
use crate::{FRAME, Failure, PERIOD, PERIODS, RING};

/// Longest time for a reset or an answer of the codec.
const LIMIT: Duration = Duration::from_secs(1);
/// Stream number of the one output, as the codec knows it.
const TAG: u8 = 1;
/// Command ring, answer ring and buffer list in one page each.
const CORB: usize = 0;
const RIRB: usize = 4096;
const LIST: usize = 8192;
const RINGS: u64 = 12288;

const NO_ACCESS: Failure = Failure("no access to the device");

/// Polls a register: the device does not announce that it is ready.
async fn wait_until(condition: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    let mut pause = Duration::from_micros(20);
    while !condition() {
        if start.elapsed() > LIMIT {
            return false;
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(5));
    }
    true
}

struct Registers(Mapping);

impl Registers {
    fn u8(&self, at: usize) -> u8 {
        self.0.register::<u8>(at).read()
    }
    fn u16(&self, at: usize) -> u16 {
        self.0.register::<u16>(at).read()
    }
    fn u32(&self, at: usize) -> u32 {
        self.0.register::<u32>(at).read()
    }
    fn set_u8(&self, at: usize, value: u8) {
        self.0.register::<u8>(at).write(value);
    }
    fn set_u16(&self, at: usize, value: u16) {
        self.0.register::<u16>(at).write(value);
    }
    fn set_u32(&self, at: usize, value: u32) {
        self.0.register::<u32>(at).write(value);
    }
}

pub struct Controller {
    /// The PCI driver takes registers, memory and interrupt back as soon as
    /// this is closed.
    _function: pci_function::Client,
    registers: Registers,
    rings: Mapping,
    /// Position in the command ring.
    sent: Cell<u16>,
    /// Descriptor of the output stream.
    stream: usize,
    samples: Memory,
    ring: Mapping,
    ring_address: u64,
    list_address: u64,
    outputs: Cell<usize>,
    pub interrupt: RefCell<Option<Interrupt>>,
}

async fn allocate(
    function: &pci_function::Client,
    size: u64,
) -> Result<(Memory, Mapping, u64), Failure> {
    let failed = Failure("no memory for the device");
    let AllocateDmaResult {
        memory,
        bus_address,
    } = function.allocate_dma(size).await.map_err(|_| failed)?;
    let mapping = memory.map(Access::ReadWrite).map_err(|_| failed)?;
    Ok((memory, mapping, bus_address))
}

/// The codec at one address, reached through the rings.
struct Codec<'a> {
    controller: &'a Controller,
    address: u8,
}

impl Commands for Codec<'_> {
    async fn command(&mut self, node: u8, verb: u32) -> Option<u32> {
        let controller = self.controller;
        let registers = &controller.registers;
        let at = (controller.sent.get() + 1) % 256;
        controller.sent.set(at);
        let command = u32::from(self.address) << 28 | u32::from(node) << 20 | verb;
        controller
            .rings
            .write_bytes(CORB + usize::from(at) * 4, &command.to_le_bytes())
            .ok()?;
        registers.set_u16(CORBWP, at);
        // One command at a time: its answer is at the same position.
        if !wait_until(|| registers.u16(RIRBWP) & 0xff == at).await {
            return None;
        }
        let mut answer = [0; 4];
        controller
            .rings
            .read_bytes(RIRB + usize::from(at) * 8, &mut answer)
            .ok()?;
        // Some controllers stop when this is not cleared.
        registers.set_u8(RIRBSTS, RIRBSTS_ALL);
        Some(u32::from_le_bytes(answer))
    }
}

impl Controller {
    /// Takes the device over in whatever state it is.
    pub async fn start(function: pci_function::Client) -> Result<Rc<Controller>, Failure> {
        let bar = function.map_bar(0).await.map_err(|_| NO_ACCESS)?;
        let registers = Registers(bar.memory.map(Access::ReadWrite).map_err(|_| NO_ACCESS)?);
        // Into reset and out again, which also stops everything.
        registers.set_u32(GCTL, 0);
        if !wait_until(|| registers.u32(GCTL) & GCTL_RUN == 0).await {
            return Err(Failure("the controller does not stop"));
        }
        // Times of the specification: in reset, then for the codecs.
        sleep(Duration::from_micros(200)).await;
        registers.set_u32(GCTL, GCTL_RUN);
        if !wait_until(|| registers.u32(GCTL) & GCTL_RUN != 0).await {
            return Err(Failure("the controller does not start"));
        }
        sleep(Duration::from_millis(1)).await;

        let capabilities = registers.u16(GCAP);
        if capabilities == 0xffff {
            return Err(Failure("the device does not answer"));
        }
        let inputs = usize::from(capabilities >> 8 & 0xf);
        if capabilities >> 12 == 0 {
            return Err(Failure("the controller has no output"));
        }

        let (_, rings, rings_address) = allocate(&function, RINGS).await?;
        let (samples, ring, ring_address) = allocate(&function, RING.into()).await?;
        function
            .enable_bus_mastering()
            .await
            .map_err(|_| NO_ACCESS)?;
        let mut interrupts = function
            .interrupts(1)
            .await
            .map_err(|_| Failure("the device has no interrupts"))?;

        let controller = Controller {
            stream: STREAMS + inputs * STREAM,
            _function: function,
            registers,
            rings,
            sent: Cell::new(0),
            samples,
            ring,
            ring_address,
            list_address: rings_address + LIST as u64,
            outputs: Cell::new(0),
            interrupt: RefCell::new(interrupts.pop()),
        };
        controller.start_rings(rings_address).await?;
        controller.write_list()?;
        controller.set_up_codecs().await?;
        Ok(Rc::new(controller))
    }

    async fn start_rings(&self, address: u64) -> Result<(), Failure> {
        let registers = &self.registers;
        registers.set_u8(CORBCTL, 0);
        registers.set_u8(RIRBCTL, 0);
        if !wait_until(|| registers.u8(CORBCTL) & RUN == 0).await {
            return Err(Failure("the command ring does not stop"));
        }
        let corb = address + CORB as u64;
        let rirb = address + RIRB as u64;
        registers.set_u32(CORBLBASE, corb as u32);
        registers.set_u32(CORBUBASE, (corb >> 32) as u32);
        registers.set_u32(RIRBLBASE, rirb as u32);
        registers.set_u32(RIRBUBASE, (rirb >> 32) as u32);
        registers.set_u8(CORBSIZE, SIZE_256);
        registers.set_u8(RIRBSIZE, SIZE_256);
        registers.set_u16(CORBWP, 0);
        // Not every controller shows the bit of the reset.
        registers.set_u16(CORBRP, CORBRP_RESET);
        sleep(Duration::from_micros(100)).await;
        registers.set_u16(CORBRP, 0);
        registers.set_u16(RIRBWP, RIRBWP_RESET);
        registers.set_u16(RINTCNT, 1);
        registers.set_u8(CORBCTL, RUN);
        registers.set_u8(RIRBCTL, RUN | RIRB_STATUS);
        Ok(())
    }

    /// The buffer list of the stream: one entry for each period, each with an
    /// interrupt at its end.
    fn write_list(&self) -> Result<(), Failure> {
        let bytes = PERIOD * FRAME;
        for period in 0..PERIODS {
            let mut entry = [0; 16];
            let data = self.ring_address + u64::from(period * bytes);
            entry[..8].copy_from_slice(&data.to_le_bytes());
            entry[8..12].copy_from_slice(&bytes.to_le_bytes());
            entry[12..].copy_from_slice(&1u32.to_le_bytes());
            self.rings
                .write_bytes(LIST + period as usize * 16, &entry)
                .map_err(|_| NO_ACCESS)?;
        }
        Ok(())
    }

    async fn set_up_codecs(&self) -> Result<(), Failure> {
        let present = self.registers.u16(STATESTS);
        let mut outputs = 0;
        for address in (0..15).filter(|address| present >> address & 1 != 0) {
            let mut codec = Codec {
                controller: self,
                address,
            };
            match codec::set_up(&mut codec, TAG, FORMAT).await {
                Some(found) => outputs += found,
                None => warn!("codec {address} does not answer"),
            }
        }
        self.outputs.set(outputs);
        if outputs == 0 {
            return Err(Failure("nothing can be heard through this device"));
        }
        Ok(())
    }

    pub fn outputs(&self) -> usize {
        self.outputs.get()
    }

    /// The ring, to be lent to the mixer.
    pub fn samples(&self) -> &Memory {
        &self.samples
    }

    /// Fills period `number` of the ring with silence.
    pub fn silence(&self, number: u32) {
        const ZEROS: [u8; (PERIOD * FRAME) as usize] = [0; (PERIOD * FRAME) as usize];
        // Only fails for a number outside of the ring.
        let _ = self.ring.write_bytes(number as usize * ZEROS.len(), &ZEROS);
    }

    pub fn clear(&self) {
        (0..PERIODS).for_each(|number| self.silence(number));
    }

    /// Stops the stream and resets it, so that it starts at the beginning.
    pub async fn stop(&self) {
        let registers = &self.registers;
        let control = self.stream + SD_CTL;
        registers.set_u32(INTCTL, 0);
        registers.set_u8(control, 0);
        if !wait_until(|| registers.u8(control) & SD_RUN == 0).await {
            warn!("the stream does not stop");
        }
        registers.set_u8(control, SD_RESET);
        wait_until(|| registers.u8(control) & SD_RESET != 0).await;
        registers.set_u8(control, 0);
        wait_until(|| registers.u8(control) & SD_RESET == 0).await;
    }

    /// Plays the ring from its beginning, after `stop`.
    pub fn start_stream(&self) {
        let registers = &self.registers;
        let stream = self.stream;
        registers.set_u32(stream + SD_CBL, RING);
        registers.set_u16(stream + SD_LVI, (PERIODS - 1) as u16);
        registers.set_u16(stream + SD_FMT, FORMAT);
        // Lost by the reset of the stream.
        registers.set_u32(stream + SD_BDPL, self.list_address as u32);
        registers.set_u32(stream + SD_BDPU, (self.list_address >> 32) as u32);
        registers.set_u8(stream + SD_CTL_TAG, TAG << 4);
        registers.set_u8(stream + SD_STS, SD_STS_ALL);
        let index = (stream - STREAMS) / STREAM;
        registers.set_u32(INTCTL, INTCTL_GLOBAL | 1 << index);
        registers.set_u8(stream + SD_CTL, SD_RUN | SD_IOCE);
    }

    /// Acknowledges the interrupt of the stream and returns its position in
    /// bytes within the ring.
    pub fn position(&self) -> u32 {
        self.registers.set_u8(self.stream + SD_STS, SD_STS_ALL);
        self.registers.u32(self.stream + SD_LPIB)
    }
}
