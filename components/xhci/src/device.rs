//! One USB device: address, description, reports.

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_rt::sync::{Mutex, Notify, OneshotSender, oneshot};
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{exec, info, warn};

use crate::Failure;
use crate::controller::{Controller, Listener};
use crate::hid::{BOOT_KEYBOARD, BOOT_MOUSE, Decoder, Event, Layout, Lights};
use crate::memory::{PAGE, Ring, Shared};
use crate::registers::{Block, code, flag, kind};
use crate::sink::Output;
use crate::usb::{CLASS_HUB, Configuration, Device as Description, Interface, Setup, descriptor};

/// Memory of a device: contexts, control transfers, input endpoints.
const INPUT_CONTEXT: usize = PAGE;
const CONTROL_RING: usize = 2 * PAGE;
const CONTROL_DATA: usize = 3 * PAGE;
/// One page for each endpoint: its ring and behind it the reports.
const ENDPOINTS: usize = 4 * PAGE;
/// Interfaces of one device that are used.
const INTERFACES: usize = 4;
pub const MEMORY: usize = ENDPOINTS + INTERFACES * PAGE;

const CONTROL_ENTRIES: usize = 64;
const REPORT_ENTRIES: usize = 32;
/// Reports the controller can deliver before anybody looks at them.
const REPORTS: usize = 16;
const REPORT_AREA: usize = Ring::size(REPORT_ENTRIES);
const REPORT_SIZE: usize = (PAGE - REPORT_AREA) / REPORTS;
// One block of the ring is the link, one more tells full from empty.
const _: () = assert!(REPORTS < REPORT_ENTRIES - 1 && REPORT_SIZE >= 64);

const CONTROL_LIMIT: Duration = Duration::from_secs(2);
/// Maker of the devices of QEMU.
const QEMU: u16 = 0x0627;
/// How long a key of such a keyboard is held before it is asked again.
const HELD: Duration = Duration::from_millis(100);
/// Failures of an endpoint in a row before the device is given up.
const FAILURES: u32 = 8;

/// Speeds as the port reports them.
mod speed {
    pub const FULL: u32 = 1;
    pub const LOW: u32 = 2;
    pub const HIGH: u32 = 3;
}

/// Index of an endpoint in the device context, also its doorbell.
fn context_index(endpoint: u8) -> u8 {
    (endpoint & 0xF) * 2 + (endpoint >> 7)
}

/// Exponent of the polling interval in units of 125 µs.
fn interval(speed: u32, interval: u8) -> u32 {
    match speed {
        speed::FULL | speed::LOW => {
            // Milliseconds, rounded down to a power of two.
            let frames = u32::from(interval.max(1)) * 8;
            frames.ilog2().clamp(3, 10)
        }
        _ => u32::from(interval.clamp(1, 16)) - 1,
    }
}

/// Why nothing more comes from a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Nothing that could be used.
    Useless,
    /// It has worked and has stopped.
    Silent,
}

type ControlAnswer = Rc<RefCell<Option<OneshotSender<Block>>>>;

/// Completion of a control transfer.
struct ControlListener(ControlAnswer);

impl Listener for ControlListener {
    fn transferred(&self, event: Block) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(event);
        }
    }
}

pub struct Device {
    controller: Rc<Controller>,
    slot: u8,
    /// `None` after `close`.
    memory: Option<Shared>,
    control: Ring,
    control_answer: ControlAnswer,
    control_turn: Mutex<()>,
    speed: u32,
}

impl Device {
    /// Gives a new device its address.
    pub async fn open(controller: &Rc<Controller>, port: u8) -> Result<Device, Failure> {
        let speed = controller.enable_port(port).await?;
        let kind = controller.ports[usize::from(port) - 1];
        let slot = controller
            .command(kind::ENABLE_SLOT, 0, 0, 0, u32::from(kind.slot_type) << 16)
            .await?;
        let memory = match controller.pool.take(&controller.function, MEMORY).await {
            Ok(memory) => memory,
            Err(failure) => {
                let _ = controller.command(kind::DISABLE_SLOT, 0, slot, 0, 0).await;
                return Err(failure);
            }
        };
        let control = Ring::new(&memory, CONTROL_RING, CONTROL_ENTRIES);
        let device = Device {
            controller: controller.clone(),
            slot,
            memory: Some(memory),
            control,
            control_answer: ControlAnswer::default(),
            control_turn: Mutex::new(()),
            speed,
        };
        controller.listen(
            slot,
            1,
            Rc::new(ControlListener(device.control_answer.clone())),
        );
        match device.address(port).await {
            Ok(()) => Ok(device),
            Err(failure) => {
                device.close().await;
                Err(failure)
            }
        }
    }

    /// Lives as long as the device is open.
    fn memory(&self) -> &Shared {
        self.memory.as_ref().expect("the device is open")
    }

    /// Ends all transfers and gives the memory back.
    pub async fn close(mut self) {
        self.controller.forget(self.slot);
        let disabled = self
            .controller
            .command(kind::DISABLE_SLOT, 0, self.slot, 0, 0)
            .await;
        self.controller.set_context(self.slot, 0);
        if let Some(memory) = self.memory.take()
            && disabled.is_ok()
        {
            self.controller.pool.give_back(memory);
        }
        // Otherwise the controller may still write there; it stays allocated.
    }

    /// Start of a context inside of the input context: 0 control, 1 slot,
    /// 2 endpoint zero.
    fn input_context(&self, index: usize) -> usize {
        INPUT_CONTEXT + index * self.controller.registers.context
    }

    async fn address(&self, port: u8) -> Result<(), Failure> {
        let memory = self.memory();
        let control_packet = match self.speed {
            // Full speed devices tell their size later.
            speed::FULL | speed::LOW => 8,
            speed::HIGH => 64,
            _ => 512,
        };
        memory.write(self.input_context(0) + 4, 0b11);
        self.set_slot_context(1);
        memory.write(self.input_context(1) + 4, u32::from(port) << 16);
        self.set_control_context(control_packet);
        self.controller.set_context(self.slot, memory.address(0));
        let input = memory.address(INPUT_CONTEXT);
        self.controller
            .command(kind::ADDRESS_DEVICE, input, self.slot, 0, 0)
            .await
            .map_err(|_| Failure("the device does not take an address"))?;

        let start = self.read(Setup::descriptor(descriptor::DEVICE, 8)).await?;
        let size = match start.get(7) {
            Some(exponent) if self.speed > speed::HIGH => 1u32 << exponent.min(&9),
            Some(size) => u32::from(*size),
            None => return Err(Failure("the device does not describe itself")),
        };
        if self.speed == speed::FULL && size != control_packet {
            if !matches!(size, 8 | 16 | 32 | 64) {
                return Err(Failure("the device does not describe itself"));
            }
            memory.write(self.input_context(0) + 4, 0b10);
            self.set_control_context(size);
            self.controller
                .command(kind::EVALUATE_CONTEXT, input, self.slot, 0, 0)
                .await?;
        }
        Ok(())
    }

    /// `last`: index of the last endpoint in the context.
    fn set_slot_context(&self, last: u8) {
        let word = self.speed << 20 | u32::from(last) << 27;
        self.memory().write(self.input_context(1), word);
    }

    fn set_control_context(&self, max_packet: u32) {
        const CONTROL: u32 = 4;
        let memory = self.memory();
        let at = self.input_context(2);
        memory.write(at + 4, 3 << 1 | CONTROL << 3 | max_packet << 16);
        memory.write_wide(at + 8, self.control.start(memory));
        memory.write(at + 16, 8);
    }

    // ---- control transfers ------------------------------------------------

    /// Reads up to `setup.length` bytes.
    async fn read(&self, setup: Setup) -> Result<Vec<u8>, Failure> {
        let length = self.transfer(setup, &[]).await?;
        Ok(self.memory().bytes(CONTROL_DATA, length))
    }

    async fn write(&self, setup: Setup, data: &[u8]) -> Result<(), Failure> {
        self.transfer(setup, data).await.map(drop)
    }

    /// One control transfer. Returns the number of bytes received.
    async fn transfer(&self, setup: Setup, data: &[u8]) -> Result<usize, Failure> {
        let _turn = self.control_turn.lock().await;
        let memory = self.memory();
        let length = usize::from(setup.length);
        if length > PAGE || data.len() > PAGE {
            return Err(Failure("a control transfer is too long"));
        }
        memory.set_bytes(CONTROL_DATA, data);
        let (sender, receiver) = oneshot();
        self.control_answer.replace(Some(sender));

        let [low, high] = setup.words();
        let parameter = u64::from(high) << 32 | u64::from(low);
        // 0: no data, 2: to the device, 3: from the device
        let direction = match (length, setup.is_in()) {
            (0, _) => 0,
            (_, false) => 2 << 16,
            (_, true) => 3 << 16,
        };
        let start = Block::new(kind::SETUP, parameter, 8, flag::IMMEDIATE | direction);
        self.control.push(memory, start);
        let mut data_block = None;
        if length > 0 {
            let direction = if setup.is_in() { flag::DIRECTION_IN } else { 0 };
            let address = memory.address(CONTROL_DATA);
            let block = Block::new(kind::DATA, address, u32::from(setup.length), direction);
            data_block = Some(self.control.push(memory, block));
        }
        let direction = if length > 0 && setup.is_in() {
            0
        } else {
            flag::DIRECTION_IN
        };
        let end = Block::new(kind::STATUS, 0, 0, flag::COMPLETION | direction);
        self.control.push(memory, end);
        self.controller.registers.ring(self.slot, 1);

        let answer = timeout(CONTROL_LIMIT, receiver).await;
        let mut event = match answer {
            Ok(Some(event)) => event,
            Ok(None) => return Err(Failure("the controller has failed")),
            Err(_) => {
                self.control_answer.take();
                return Err(Failure("the device does not answer"));
            }
        };
        let mut missing = 0;
        if Some(event.parameter) == data_block && event.code() == code::SHORT_PACKET {
            // The device had less to say. The end of the transfer follows.
            missing = event.residue() as usize;
            let (sender, receiver) = oneshot();
            self.control_answer.replace(Some(sender));
            event = match timeout(CONTROL_LIMIT, receiver).await {
                Ok(Some(event)) => event,
                _ => return Err(Failure("the device does not answer")),
            };
        }
        if event.code() != code::SUCCESS {
            // The endpoint has stopped; the next transfer needs it again.
            self.restart_endpoint(1, &self.control).await?;
            return Err(Failure("the device refuses a request"));
        }
        Ok(length.saturating_sub(missing))
    }

    /// Lets an endpoint work again after an error, with an empty ring.
    async fn restart_endpoint(&self, index: u8, ring: &Ring) -> Result<(), Failure> {
        let controller = &self.controller;
        // Refused if it has not stopped, which is just as good.
        let _ = controller
            .command(kind::RESET_ENDPOINT, 0, self.slot, index, 0)
            .await;
        ring.reset(self.memory());
        let start = ring.start(self.memory());
        controller
            .command(kind::SET_DEQUEUE, start, self.slot, index, 0)
            .await
            .map(drop)
    }

    // ---- input ------------------------------------------------------------

    /// Finds out what the device is and passes on what it reports, until it
    /// does not answer any more.
    pub async fn run(&self, port: u8, output: &Rc<Output>) -> Result<End, Failure> {
        let data = self.read(Setup::descriptor(descriptor::DEVICE, 18)).await?;
        let description =
            Description::parse(&data).ok_or(Failure("the device does not describe itself"))?;
        let name = (description.vendor, description.product);
        if description.class == CLASS_HUB {
            info!("port {port}: hub {name:04x?}, hubs are not supported");
            return Ok(End::Useless);
        }
        let start = self
            .read(Setup::descriptor(descriptor::CONFIGURATION, 9))
            .await?;
        let length = Configuration::length(&start)
            .ok_or(Failure("the device does not describe itself"))?
            .min(PAGE as u16);
        let data = self
            .read(Setup::descriptor(descriptor::CONFIGURATION, length))
            .await?;
        let mut configuration =
            Configuration::parse(&data).ok_or(Failure("the device does not describe itself"))?;
        configuration.interfaces.truncate(INTERFACES);
        if configuration.interfaces.is_empty() {
            info!("port {port}: {name:04x?} is no input device");
            return Ok(End::Useless);
        }
        self.write(Setup::configuration(configuration.value), &[])
            .await?;

        let mut inputs = Vec::new();
        for (index, interface) in configuration.interfaces.iter().enumerate() {
            if let Some(input) = self.prepare(*interface, index).await? {
                inputs.push(input);
            }
        }
        if inputs.is_empty() {
            info!("port {port}: {name:04x?} has nothing that can be used");
            return Ok(End::Useless);
        }
        self.configure(&inputs).await?;
        for input in &inputs {
            let layout = input.layout();
            let kind = match (layout.has_keys(), layout.has_pointer()) {
                (true, false) => "keyboard",
                (false, _) => "pointer",
                (true, true) => "keyboard and pointer",
            };
            info!("port {port}: {kind} {name:04x?}");
        }
        let asked = description.vendor == QEMU;
        exec::join_all(inputs.iter().map(|input| self.serve(input, output, asked))).await;
        Ok(End::Silent)
    }

    /// Reads the format of the reports of an interface.
    async fn prepare(&self, interface: Interface, index: usize) -> Result<Option<Input>, Failure> {
        let length = interface.report_descriptor.min(PAGE as u16);
        let described = match length {
            0 => None,
            _ => self
                .read(Setup::report_descriptor(interface.number, length))
                .await
                .ok(),
        };
        let usable = |layout: &Layout| {
            (layout.has_keys() || layout.has_pointer()) && layout.input_size <= REPORT_SIZE
        };
        let mut layout = described
            .and_then(|data| Layout::parse(&data))
            .filter(usable);
        let boot = match interface.protocol {
            1 => BOOT_KEYBOARD,
            2 => BOOT_MOUSE,
            _ => &[],
        };
        // Only devices with the boot protocol know the request; reports as
        // described are the normal state.
        if interface.boot {
            let as_described = u16::from(layout.is_some());
            let _ = self
                .write(Setup::protocol(interface.number, as_described), &[])
                .await;
            layout = layout.or_else(|| Layout::parse(boot).filter(usable));
        }
        let Some(layout) = layout else {
            return Ok(None);
        };
        // Mice may refuse it.
        let _ = self.write(Setup::idle(interface.number), &[]).await;
        let offset = ENDPOINTS + index * PAGE;
        Ok(Some(Input {
            interface,
            ring: Ring::new(self.memory(), offset, REPORT_ENTRIES),
            reports: offset + REPORT_AREA,
            size: layout.input_size.max(1),
            decoder: RefCell::new(Decoder::new(layout)),
            queue: Rc::new(Queue::default()),
        }))
    }

    /// Tells the controller about the endpoints.
    async fn configure(&self, inputs: &[Input]) -> Result<(), Failure> {
        const INTERRUPT_IN: u32 = 7;
        let memory = self.memory();
        let size = self.controller.registers.context;
        memory.clear(INPUT_CONTEXT, 33 * size);
        let mut added = 1;
        let mut last = 1;
        for input in inputs {
            let index = context_index(input.interface.endpoint);
            added |= 1 << index;
            last = last.max(index);
            let at = self.input_context(usize::from(index) + 1);
            let max_packet = u32::from(input.interface.max_packet);
            memory.write(at, interval(self.speed, input.interface.interval) << 16);
            memory.write(at + 4, 3 << 1 | INTERRUPT_IN << 3 | max_packet << 16);
            memory.write_wide(at + 8, input.ring.start(memory));
            let length = input.size as u32;
            memory.write(at + 16, length | max_packet << 16);
        }
        memory.write(self.input_context(0) + 4, added);
        // What the controller knows of the slot stays, except the number of
        // endpoints.
        for word in 0..4 {
            let present = memory.read(word * 4);
            memory.write(self.input_context(1) + word * 4, present);
        }
        let present = memory.read(self.input_context(1)) & 0x07FF_FFFF;
        memory.write(self.input_context(1), present | u32::from(last) << 27);
        self.controller
            .command(
                kind::CONFIGURE_ENDPOINT,
                memory.address(INPUT_CONTEXT),
                self.slot,
                0,
                0,
            )
            .await
            .map(drop)
    }

    /// Passes on the reports of one interface.
    async fn serve(&self, input: &Input, output: &Rc<Output>, asked: bool) {
        let held = Held {
            input,
            output: output.clone(),
        };
        let index = context_index(input.interface.endpoint);
        self.controller
            .listen(self.slot, index, input.queue.clone());
        for report in 0..REPORTS {
            self.request(input, report);
        }
        self.controller.registers.ring(self.slot, index);
        let asking = async {
            match asked {
                true => self.ask_for_release(input, output).await,
                false => core::future::pending().await,
            }
        };
        exec::select(
            self.receive(input, index, &held.output),
            exec::select(self.show_lights(input, output), asking),
        )
        .await;
    }

    /// Asks for one report.
    fn request(&self, input: &Input, report: usize) {
        let memory = self.memory();
        let address = memory.address(input.reports + report * REPORT_SIZE);
        let flags = flag::COMPLETION | flag::SHORT_PACKET;
        let block = Block::new(kind::NORMAL, address, input.size as u32, flags);
        let at = input.ring.push(memory, block);
        input.queue.requests.borrow_mut().push((at, report));
    }

    async fn receive(&self, input: &Input, index: u8, output: &Output) {
        let mut events = Vec::new();
        let mut failures = 0;
        loop {
            let event = loop {
                let event = input.queue.events.borrow_mut().pop_front();
                match event {
                    Some(event) => break event,
                    None => input.queue.arrived.notified().await,
                }
            };
            let report = {
                let mut requests = input.queue.requests.borrow_mut();
                let at = requests
                    .iter()
                    .position(|(address, _)| *address == event.parameter);
                at.map(|at| requests.swap_remove(at).1)
            };
            if !matches!(event.code(), code::SUCCESS | code::SHORT_PACKET) {
                failures += 1;
                if failures > FAILURES || self.revive(input, index, event.code()).await.is_err() {
                    // Usually it was unplugged, which the port tells.
                    return;
                }
                continue;
            }
            failures = 0;
            let Some(report) = report else { continue };
            let length = input.size.saturating_sub(event.residue() as usize);
            let data = self
                .memory()
                .bytes(input.reports + report * REPORT_SIZE, length);
            self.request(input, report);
            self.controller.registers.ring(self.slot, index);
            input.decoder.borrow_mut().report(&data, &mut events);
            output.send(&mut events);
            input.queue.reported.notify_one();
        }
    }

    /// QEMU delivers a report when its own thread gets a processor. On a busy
    /// host the release of a key can come so late that the key is repeated:
    /// "sortieree". The answer to a question is there at once, and brings the
    /// next report with it.
    async fn ask_for_release(&self, input: &Input, output: &Output) {
        let layout = input.layout();
        if !layout.has_keys() || layout.is_numbered() {
            return core::future::pending().await;
        }
        let setup = Setup::input_report(input.interface.number, input.size as u16);
        loop {
            if !input.decoder.borrow().holds_key() {
                input.queue.reported.notified().await;
                continue;
            }
            if timeout(HELD, input.queue.reported.notified()).await.is_ok() {
                continue;
            }
            match self.read(setup).await {
                Ok(data) if data.len() == input.size => {
                    let mut events = Vec::new();
                    input.decoder.borrow_mut().report(&data, &mut events);
                    output.send(&mut events);
                }
                // It does not know the question.
                _ => return core::future::pending().await,
            }
        }
    }

    /// Starts an endpoint again that has stopped with an error.
    async fn revive(&self, input: &Input, index: u8, code: u8) -> Result<(), Failure> {
        self.restart_endpoint(index, &input.ring).await?;
        if code == code::STALL {
            self.write(Setup::clear_halt(input.interface.endpoint), &[])
                .await?;
        }
        input.queue.events.borrow_mut().clear();
        input.queue.requests.borrow_mut().clear();
        for report in 0..REPORTS {
            self.request(input, report);
        }
        self.controller.registers.ring(self.slot, index);
        Ok(())
    }

    /// Keeps the lights of a keyboard as the compositor wants them.
    async fn show_lights(&self, input: &Input, output: &Output) {
        let mut shown: Option<Lights> = None;
        loop {
            let wanted = output.lights.get();
            if shown != Some(wanted) {
                shown = Some(wanted);
                let report = input.decoder.borrow().layout().light_report(wanted);
                let Some((id, data)) = report else {
                    // Without lights there is nothing to do.
                    return core::future::pending().await;
                };
                let setup = Setup::output_report(input.interface.number, id, data.len() as u16);
                if let Err(failure) = self.write(setup, &data).await {
                    warn!("the lights of a keyboard do not change: {}", failure.0);
                }
                continue;
            }
            output.lights_changed.notified().await;
        }
    }
}

/// One interface in use.
struct Input {
    interface: Interface,
    ring: Ring,
    /// Where the reports are.
    reports: usize,
    /// Bytes of a report.
    size: usize,
    decoder: RefCell<Decoder>,
    queue: Rc<Queue>,
}

impl Input {
    fn layout(&self) -> Layout {
        self.decoder.borrow().layout().clone()
    }
}

/// Finished transfers.
#[derive(Default)]
struct Queue {
    events: RefCell<VecDeque<Block>>,
    /// Address of each request and the number of its report.
    requests: RefCell<Vec<(u64, usize)>>,
    arrived: Notify,
    /// A report has been passed on.
    reported: Notify,
}

impl Listener for Queue {
    fn transferred(&self, event: Block) {
        self.events.borrow_mut().push_back(event);
        self.arrived.notify_one();
    }
}

/// Releases everything when the device is gone, however that happens.
struct Held<'a> {
    input: &'a Input,
    output: Rc<Output>,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut events: Vec<Event> = Vec::new();
        self.input.decoder.borrow_mut().release(&mut events);
        self.output.send(&mut events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals() {
        // Full speed: 10 ms become 8 ms, that is 2^6 * 125 µs.
        assert_eq!(interval(speed::FULL, 10), 6);
        assert_eq!(interval(speed::LOW, 1), 3);
        assert_eq!(interval(speed::FULL, 255), 10);
        assert_eq!(interval(speed::FULL, 0), 3);
        assert_eq!(interval(speed::HIGH, 4), 3);
        assert_eq!(interval(speed::HIGH, 0), 0);
        assert_eq!(interval(4, 255), 15);
    }

    #[test]
    fn endpoints() {
        assert_eq!(context_index(0x81), 3);
        assert_eq!(context_index(0x02), 4);
        assert_eq!(context_index(0x8f), 31);
    }
}
