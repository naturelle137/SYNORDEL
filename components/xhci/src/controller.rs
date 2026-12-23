//! The host controller: start, commands, events, transfers.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::pci::pci_function;
use synordel_rt::exec::{self, CancelOnDrop};
use synordel_rt::sync::{Mutex, Notify, OneshotSender, oneshot};
use synordel_rt::time::{Duration, Instant, sleep, timeout};
use synordel_rt::{Access, Interrupt, Mapping, error, warn};

use crate::Failure;
use crate::memory::{EventRing, PAGE, Pool, Ring, Shared};
use crate::registers::{
    Block, RegisterFile, Registers, code, command, interrupter, kind, operational, port, status,
};

/// Devices at the same time; every one takes memory.
const SLOTS: u8 = 32;
const COMMAND_ENTRIES: usize = 64;
/// Longest time for a command: the device behind it may be slow to answer.
const COMMAND_LIMIT: Duration = Duration::from_secs(5);
/// What the specification grants the controller for a reset.
const RESET_LIMIT: Duration = Duration::from_secs(1);
/// Pause between interrupts in units of 250 ns: 50 µs.
const MODERATION: u32 = 200;

/// Protocol of a root port, from the list the controller gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortKind {
    /// USB 3 or later: links come up without a reset.
    pub fast: bool,
    /// For the command that opens a slot.
    pub slot_type: u8,
}

/// Endpoint of a slot for which somebody waits: called with each event.
pub trait Listener {
    fn transferred(&self, event: Block);
}

pub struct Controller {
    pub function: pci_function::Client,
    pub registers: Registers,
    pub pool: Pool,
    pub ports: Vec<PortKind>,
    /// Addresses of the device contexts, entry 0 for the scratchpad.
    contexts: Shared,
    commands: Shared,
    command_ring: Ring,
    events: EventRing,
    /// One command at a time.
    turn: Mutex<()>,
    waiting: RefCell<Option<(u64, OneshotSender<Block>)>>,
    listeners: RefCell<BTreeMap<(u8, u8), Rc<dyn Listener>>>,
    /// Something has happened at a port.
    pub port_changed: Notify,
    failed: Cell<bool>,
    pub ended: Notify,
    task: RefCell<Option<CancelOnDrop<()>>>,
    /// Belongs to the controller as long as it runs.
    _scratchpads: Vec<Shared>,
}

/// Waits for a register: the device does not announce such changes.
pub async fn wait_until(limit: Duration, condition: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    let mut pause = Duration::from_micros(50);
    while !condition() {
        if start.elapsed() > limit {
            return false;
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(5));
    }
    true
}

/// The firmware lets go of the controller, if it has used it.
async fn take_from_firmware(registers: &Registers) {
    const LEGACY: u32 = 1;
    const OWNED_BY_FIRMWARE: u32 = 1 << 16;
    const OWNED_BY_SYSTEM: u32 = 1 << 24;
    let Some((offset, word)) = registers
        .capabilities()
        .find(|(_, word)| word & 0xFF == LEGACY)
    else {
        return;
    };
    registers.write_capability(offset, word | OWNED_BY_SYSTEM);
    let is_free = || registers.capability(offset) & OWNED_BY_FIRMWARE == 0;
    if !wait_until(RESET_LIMIT, is_free).await {
        warn!("the firmware does not let go of the controller");
    }
    // No interrupts to the firmware; its pending ones are confirmed.
    let control = registers.capability(offset + 4);
    registers.write_capability(offset + 4, control & 0x000E_1FEE | 0xE000_0000);
}

/// Halts the controller and makes it forget everything.
async fn reset(registers: &Registers) -> Result<(), Failure> {
    let is = |bit: u32, set: bool| move || (registers.read(operational::STATUS) & bit != 0) == set;
    let run = registers.read(operational::COMMAND);
    registers.write(operational::COMMAND, run & !command::RUN);
    if !wait_until(RESET_LIMIT, is(status::HALTED, true)).await {
        // The reset stops it as well.
        warn!("the controller does not halt");
    }
    registers.write(operational::COMMAND, command::RESET);
    let done = || {
        registers.read(operational::COMMAND) & command::RESET == 0
            && registers.read(operational::STATUS) & status::NOT_READY == 0
    };
    if wait_until(RESET_LIMIT, done).await {
        Ok(())
    } else {
        Err(Failure("the controller does not come back from its reset"))
    }
}

/// Which ports speak which protocol.
fn port_kinds(registers: &Registers) -> Vec<PortKind> {
    const SUPPORTED_PROTOCOL: u32 = 2;
    let mut kinds = alloc::vec![PortKind::default(); registers.ports.into()];
    for (offset, word) in registers.capabilities() {
        if word & 0xFF != SUPPORTED_PROTOCOL {
            continue;
        }
        let ports = registers.capability(offset + 8);
        let first = (ports & 0xFF) as usize;
        let count = (ports >> 8 & 0xFF) as usize;
        let kind = PortKind {
            fast: word >> 24 >= 3,
            slot_type: (registers.capability(offset + 12) & 0x1F) as u8,
        };
        for port in kinds.iter_mut().skip(first.max(1) - 1).take(count) {
            *port = kind;
        }
    }
    kinds
}

impl Controller {
    /// Takes the controller over in whatever state it is.
    pub async fn start(
        function: pci_function::Client,
        open: impl FnOnce(Mapping) -> Box<dyn RegisterFile>,
    ) -> Result<Rc<Controller>, Failure> {
        let bar = function
            .map_bar(0)
            .await
            .map_err(|_| Failure("no access to the registers"))?;
        let registers = bar
            .memory
            .map(Access::ReadWrite)
            .ok()
            .and_then(|mapping| Registers::new(open(mapping)))
            .ok_or(Failure("the registers make no sense"))?;
        take_from_firmware(&registers).await;
        // It may still use addresses of the firmware or an earlier driver.
        reset(&registers).await?;
        if registers.read(operational::PAGE_SIZE) & 1 == 0 {
            return Err(Failure("the controller does not support small pages"));
        }
        function
            .enable_bus_mastering()
            .await
            .map_err(|_| Failure("the controller may not use memory"))?;
        let interrupt = function
            .interrupts(1)
            .await
            .ok()
            .and_then(|mut interrupts| interrupts.pop())
            .ok_or(Failure("no interrupt"))?;

        // Two pages: addresses of the contexts, addresses of the scratchpads.
        let contexts = Shared::allocate(&function, 2 * PAGE).await?;
        let mut scratchpads = Vec::new();
        for index in 0..registers.scratchpads.min(PAGE / 8) {
            let page = Shared::allocate(&function, PAGE).await?;
            contexts.write_wide(PAGE + index * 8, page.address(0));
            scratchpads.push(page);
        }
        if !scratchpads.is_empty() {
            contexts.write_wide(0, contexts.address(PAGE));
        }
        let commands = Shared::allocate(&function, Ring::size(COMMAND_ENTRIES)).await?;
        let command_ring = Ring::new(&commands, 0, COMMAND_ENTRIES);
        let events = EventRing::new(Shared::allocate(&function, EventRing::SIZE).await?);

        registers.write(operational::CONFIGURE, registers.slots.min(SLOTS).into());
        registers.write_wide(operational::CONTEXTS, contexts.address(0));
        registers.write_wide(operational::COMMAND_RING, command_ring.start(&commands));
        registers.write_runtime(interrupter::TABLE_SIZE, 1);
        registers.write_runtime_wide(interrupter::DEQUEUE, events.position());
        registers.write_runtime_wide(interrupter::TABLE, events.table());
        registers.write_runtime(interrupter::MODERATION, MODERATION);
        registers.write_runtime(
            interrupter::MANAGEMENT,
            interrupter::PENDING | interrupter::ENABLE,
        );
        registers.write(operational::COMMAND, command::RUN | command::INTERRUPTS);
        let runs = || registers.read(operational::STATUS) & status::HALTED == 0;
        if !wait_until(RESET_LIMIT, runs).await {
            return Err(Failure("the controller does not start"));
        }

        let controller = Rc::new(Controller {
            ports: port_kinds(&registers),
            function,
            registers,
            pool: Pool::default(),
            contexts,
            commands,
            command_ring,
            events,
            turn: Mutex::new(()),
            waiting: RefCell::new(None),
            listeners: RefCell::default(),
            port_changed: Notify::new(),
            failed: Cell::new(false),
            ended: Notify::new(),
            task: RefCell::new(None),
            _scratchpads: scratchpads,
        });
        let weak = Rc::downgrade(&controller);
        let task = exec::spawn(async move {
            loop {
                let waited = interrupt.wait().await;
                let Some(controller) = weak.upgrade() else {
                    return;
                };
                if waited.is_err() || !controller.serve_interrupt(&interrupt) {
                    controller.fail();
                    return;
                }
            }
        });
        controller.task.replace(Some(task.cancel_on_drop()));
        Ok(controller)
    }

    /// Stops the controller, so that it writes nowhere any more.
    pub fn stop(&self) {
        let run = self.registers.read(operational::COMMAND);
        self.registers
            .write(operational::COMMAND, run & !command::RUN);
    }

    fn fail(&self) {
        if !self.failed.replace(true) {
            error!("the controller has failed");
        }
        // Nobody waits for an answer in vain.
        self.waiting.take();
        self.listeners.take();
        self.port_changed.notify_one();
        self.ended.notify_all();
        self.ended.notify_one();
    }

    pub fn has_failed(&self) -> bool {
        self.failed.get()
    }

    /// Handles all events. False if the controller cannot go on.
    fn serve_interrupt(&self, interrupt: &Interrupt) -> bool {
        let registers = &self.registers;
        let state = registers.read(operational::STATUS);
        // All bits 1: the device is gone.
        if state == u32::MAX || state & (status::SYSTEM_ERROR | status::CONTROLLER_ERROR) != 0 {
            return false;
        }
        // Confirmed first: what comes from here on raises it again.
        registers.write_runtime(
            interrupter::MANAGEMENT,
            interrupter::PENDING | interrupter::ENABLE,
        );
        if interrupt.ack().is_err() {
            return false;
        }
        while let Some(event) = self.events.take() {
            self.handle(event);
        }
        registers.write_runtime_wide(
            interrupter::DEQUEUE,
            self.events.position() | interrupter::BUSY,
        );
        true
    }

    fn handle(&self, event: Block) {
        match event.kind() {
            kind::COMMAND_EVENT => {
                let waiting = self.waiting.take();
                if let Some((address, sender)) = waiting {
                    if address == event.parameter {
                        let _ = sender.send(event);
                    } else {
                        // The answer to a command nobody waits for any more.
                        self.waiting.replace(Some((address, sender)));
                    }
                }
            }
            kind::TRANSFER_EVENT => {
                let key = (event.slot(), event.endpoint());
                let listener = self.listeners.borrow().get(&key).cloned();
                if let Some(listener) = listener {
                    listener.transferred(event);
                }
            }
            kind::PORT_EVENT => self.port_changed.notify_one(),
            _ => {}
        }
    }

    pub fn listen(&self, slot: u8, endpoint: u8, listener: Rc<dyn Listener>) {
        self.listeners
            .borrow_mut()
            .insert((slot, endpoint), listener);
    }

    /// Nobody hears of a slot any more.
    pub fn forget(&self, slot: u8) {
        self.listeners
            .borrow_mut()
            .retain(|(other, _), _| *other != slot);
    }

    /// Runs a command and returns the slot of the answer.
    pub async fn command(
        &self,
        kind: u32,
        parameter: u64,
        slot: u8,
        endpoint: u8,
        flags: u32,
    ) -> Result<u8, Failure> {
        let _turn = self.turn.lock().await;
        if self.has_failed() {
            return Err(Failure("the controller has failed"));
        }
        let flags = flags | u32::from(endpoint) << 16 | u32::from(slot) << 24;
        let (sender, receiver) = oneshot();
        let address = self
            .command_ring
            .push(&self.commands, Block::new(kind, parameter, 0, flags));
        self.waiting.replace(Some((address, sender)));
        self.registers.ring(0, 0);
        match timeout(COMMAND_LIMIT, receiver).await {
            Ok(Some(event)) if event.code() == code::SUCCESS => Ok(event.slot()),
            Ok(Some(_)) => Err(Failure("a command was refused")),
            Ok(None) => Err(Failure("the controller has failed")),
            Err(_) => {
                self.waiting.take();
                Err(Failure("a command is not answered"))
            }
        }
    }

    /// Gives a slot its device context; address 0 takes it back.
    pub fn set_context(&self, slot: u8, address: u64) {
        self.contexts.write_wide(usize::from(slot) * 8, address);
    }

    // ---- ports ------------------------------------------------------------

    pub fn is_connected(&self, number: u8) -> bool {
        let state = self.registers.port(number);
        state != u32::MAX && state & port::CONNECTED != 0
    }

    pub fn is_enabled(&self, number: u8) -> bool {
        let state = self.registers.port(number);
        state != u32::MAX && state & port::ENABLED != 0
    }

    /// Confirms what has happened at the ports, so that the next change is
    /// reported again. The end of a reset belongs to `enable_port`.
    pub fn confirm_changes(&self) {
        for number in 1..=self.registers.ports {
            let changes = self.registers.port(number) & port::CHANGES & !port::RESET_CHANGE;
            if changes != 0 {
                self.registers.change_port(number, changes);
            }
        }
    }

    /// Brings the link of a port up. Returns the speed.
    pub async fn enable_port(&self, number: u8) -> Result<u32, Failure> {
        const LIMIT: Duration = Duration::from_millis(500);
        /// Devices may take this long after a reset before they answer.
        const RECOVERY: Duration = Duration::from_millis(10);
        let registers = &self.registers;
        let fast = self.ports[usize::from(number) - 1].fast;
        let is_enabled = || self.is_enabled(number);
        if fast && wait_until(Duration::from_millis(100), is_enabled).await {
            return Ok(port::speed(registers.port(number)));
        }
        let kind = if fast { port::WARM_RESET } else { port::RESET };
        registers.change_port(number, kind);
        let done = || registers.port(number) & port::RESET_CHANGE != 0;
        let done = wait_until(LIMIT, done).await;
        registers.change_port(number, port::RESET_CHANGE);
        if !done || !is_enabled() {
            return Err(Failure("the port does not come up"));
        }
        sleep(RECOVERY).await;
        Ok(port::speed(registers.port(number)))
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop();
    }
}
