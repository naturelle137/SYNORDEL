//! Start of a controller, commands with time limits, reset after a fault.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::block::block::Info;
use synordel_contracts::pci::pci_function::{self, AllocateDmaResult};
use synordel_rt::exec::{self, CancelOnDrop};
use synordel_rt::sync::{Notify, OneshotReceiver};
use synordel_rt::time::{Duration, Instant, sleep, timeout};
use synordel_rt::{Access, Interrupt, Mapping, warn};

use synordel_block::Pool;
use synordel_contracts::block::block::BlockError;

use crate::identify::{self, ControllerInfo, NamespaceInfo};
use crate::queue::{Answer, Queue};
use crate::registers::{Command, PAGE, Registers, Status, admin, io};

const ADMIN_ENTRIES: u16 = 32;
const IO_ENTRIES: u16 = 256;
/// Largest transfer offered to clients, if the device does not take less.
const MAX_TRANSFER: u64 = 1 << 20;
/// How often a command is tried that the device fails or does not answer.
const ATTEMPTS: u32 = 3;
/// Attempts to start the controller again.
const RESTARTS: u32 = 3;
/// Resets without a single command that worked in between.
const FRUITLESS_RESETS: u32 = 5;

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// Longest time for one command. A disk may need seconds when it is cleaning
/// up, a virtual one when its host is busy.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub command: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            command: Duration::from_secs(30),
        }
    }
}

/// Why a command of a client has failed in the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandError {
    Device(Status),
    /// Never answered, or the controller is lost.
    NoAnswer,
}

/// What came of a command that was handed to the device.
enum Reply {
    Answer(Answer),
    /// The controller was reset before it had answered.
    Reset,
    TooLate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Working,
    /// Waits for `supervise`.
    Faulty,
    Lost,
}

struct Disk {
    info: Info,
    namespace: u32,
    volatile_cache: bool,
}

pub struct Controller {
    registers: Registers,
    limits: Limits,
    admin: Queue,
    io: Queue,
    /// Interrupt of the I/O queue.
    vector: u32,
    /// Answers to `IDENTIFY`
    page: Mapping,
    page_address: u64,
    disk: RefCell<Disk>,
    phase: Cell<Phase>,
    changed: Notify,
    /// Resets since a command has last worked.
    resets: Cell<u32>,
    pub pool: Pool,
    /// Tasks that serve the interrupts.
    listeners: RefCell<Vec<CancelOnDrop<()>>>,
}

/// Polls a register: the device does not announce that it is ready.
async fn wait_until(limit: Duration, condition: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    let mut pause = Duration::from_micros(50);
    while !condition() {
        if start.elapsed() > limit {
            return false;
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(10));
    }
    true
}

impl Controller {
    /// Takes the device over in whatever state it is.
    pub async fn start(
        function: pci_function::Client,
        limits: Limits,
    ) -> Result<Rc<Controller>, Failure> {
        let bar = function
            .map_bar(0)
            .await
            .map_err(|_| Failure("no access to the registers"))?;
        let registers = bar
            .memory
            .map(Access::ReadWrite)
            .ok()
            .and_then(Registers::new)
            .ok_or(Failure("the device does not answer"))?;
        let capabilities = registers.capabilities();
        if !capabilities.has_block_commands() || !capabilities.has_small_pages() {
            return Err(Failure("the controller is of an unknown kind"));
        }
        // It may still use addresses of an earlier driver.
        stop(&registers).await?;

        let entries = capabilities.queue_entries().min(IO_ENTRIES.into()) as u16;
        if entries < 2 {
            return Err(Failure("the controller has no queues"));
        }
        let admin = allocate(&function, Queue::size(ADMIN_ENTRIES)).await?;
        let io = allocate(&function, Queue::size(entries)).await?;
        let page = allocate(&function, PAGE).await?;
        let no_interrupts = |_| Failure("the device has no interrupts");
        function
            .enable_bus_mastering()
            .await
            .map_err(no_interrupts)?;
        let interrupts = match function.interrupts(2).await {
            Ok(interrupts) => interrupts,
            Err(_) => function.interrupts(1).await.map_err(no_interrupts)?,
        };

        let controller = Rc::new(Controller {
            pool: Pool::new(function),
            registers,
            limits,
            admin: Queue::new(0, ADMIN_ENTRIES, admin.0, admin.1),
            io: Queue::new(1, entries, io.0, io.1),
            vector: interrupts.len().saturating_sub(1) as u32,
            page: page.0,
            page_address: page.1,
            disk: RefCell::new(Disk {
                info: Info::default(),
                namespace: 0,
                volatile_cache: true,
            }),
            phase: Cell::new(Phase::Working),
            changed: Notify::new(),
            resets: Cell::new(0),
            listeners: RefCell::default(),
        });
        for interrupt in interrupts {
            let listener = exec::spawn(listen(Rc::downgrade(&controller), interrupt));
            let mut listeners = controller.listeners.borrow_mut();
            listeners.push(listener.cancel_on_drop());
        }
        let disk = controller.initialize().await?;
        controller.disk.replace(disk);
        Ok(controller)
    }

    pub fn info(&self) -> Info {
        self.disk.borrow().info.clone()
    }

    /// Commands that can be under way at once.
    pub fn depth(&self) -> u16 {
        self.io.depth()
    }

    /// From a stopped controller to one that takes I/O commands.
    async fn initialize(&self) -> Result<Disk, Failure> {
        self.admin.reset();
        self.io.reset();
        let registers = &self.registers;
        registers.enable(
            self.admin.entries(),
            self.admin.submission_address(),
            self.admin.completion_address(),
        );
        let limit = Duration::from_millis(registers.capabilities().ready_timeout());
        wait_until(limit, || registers.is_ready() || registers.is_fatal()).await;
        if registers.is_fatal() || !registers.is_ready() {
            return Err(Failure("the controller does not start"));
        }

        let answer = self.identify(admin::CONTROLLER, 0).await?;
        if !identify::fits_entries(&answer) {
            return Err(Failure("the controller has queues of an unknown kind"));
        }
        let controller = ControllerInfo::parse(&answer);
        // Controllers of version 1.0 do not have this list.
        let namespace = match self.identify(admin::ACTIVE_NAMESPACES, 0).await {
            Ok(answer) => {
                identify::first_namespace(&answer).ok_or(Failure("the disk has no namespace"))?
            }
            Err(_) => 1,
        };
        let answer = self.identify(admin::NAMESPACE, namespace).await?;
        let size = NamespaceInfo::parse(&answer).map_err(Failure)?;

        // One I/O queue pair (zero based); the controller always has one.
        self.administer(Command {
            opcode: admin::SET_FEATURES,
            words: [admin::QUEUE_COUNT, 0, 0],
            ..Command::default()
        })
        .await?;
        let queue = &self.io;
        let place = u32::from(queue.number()) | u32::from(queue.entries() - 1) << 16;
        let page = PAGE as u32;
        // Contiguous, with interrupts
        self.administer(Command {
            opcode: admin::CREATE_COMPLETION_QUEUE,
            data: Some((queue.completion_address(), page)),
            words: [place, self.vector << 16 | 3, 0],
            ..Command::default()
        })
        .await?;
        // Contiguous, answers go to the queue above
        self.administer(Command {
            opcode: admin::CREATE_SUBMISSION_QUEUE,
            data: Some((queue.submission_address(), page)),
            words: [place, u32::from(queue.number()) << 16 | 1, 0],
            ..Command::default()
        })
        .await?;

        let limit = controller.max_transfer.unwrap_or(MAX_TRANSFER);
        Ok(Disk {
            info: Info {
                model: controller.model,
                serial: controller.serial,
                block_size: size.block_size,
                blocks: size.blocks,
                max_transfer: limit.min(MAX_TRANSFER) as u32,
            },
            namespace,
            volatile_cache: controller.volatile_cache,
        })
    }

    async fn identify(&self, what: u32, namespace: u32) -> Result<identify::Answer, Failure> {
        self.administer(Command {
            opcode: admin::IDENTIFY,
            namespace,
            data: Some((self.page_address, PAGE as u32)),
            words: [what, 0, 0],
        })
        .await?;
        let mut answer = [0; PAGE];
        let copied = self.page.read_bytes(0, &mut answer);
        copied.map_err(|_| Failure("no access to device memory"))?;
        Ok(answer)
    }

    /// Runs a command of the start. There is only one at a time, so there is
    /// always room.
    async fn administer(&self, command: Command) -> Result<u32, Failure> {
        let answer = self.admin.submit(&self.registers, &command);
        let answer = answer.ok_or(Failure("the admin queue is full"))?;
        match self.answer(&self.admin, answer).await {
            Reply::Answer(Ok(result)) => Ok(result),
            Reply::Answer(Err(status)) => {
                warn!(
                    "admin command {:#x} failed with status {:#x}",
                    command.opcode,
                    status.number()
                );
                Err(Failure("the controller refuses to start"))
            }
            Reply::Reset | Reply::TooLate => Err(Failure("the controller does not answer")),
        }
    }

    async fn answer(&self, queue: &Queue, mut answer: OneshotReceiver<Answer>) -> Reply {
        if let Ok(answer) = timeout(self.limits.command, &mut answer).await {
            return answer.map_or(Reply::Reset, Reply::Answer);
        }
        // Perhaps only the interrupt is missing.
        queue.collect(&self.registers);
        match answer.try_receive() {
            Some(answer) => {
                warn!("the device has answered without an interrupt");
                Reply::Answer(answer)
            }
            None => Reply::TooLate,
        }
    }

    /// Waits while the controller is being reset.
    async fn working(&self) -> Result<(), CommandError> {
        loop {
            match self.phase.get() {
                Phase::Working => return Ok(()),
                Phase::Faulty => self.changed.notified().await,
                Phase::Lost => return Err(CommandError::NoAnswer),
            }
        }
    }

    /// Runs an I/O command to its end, across resets of the controller.
    async fn run(&self, command: Command) -> Result<(), CommandError> {
        let mut attempts = 0;
        loop {
            self.working().await?;
            let Some(answer) = self.io.submit(&self.registers, &command) else {
                self.io.released().await;
                continue;
            };
            let error = match self.answer(&self.io, answer).await {
                Reply::Answer(Ok(_)) => {
                    self.resets.set(0);
                    return Ok(());
                }
                Reply::Answer(Err(status)) => {
                    self.resets.set(0);
                    if !status.is_final && status.is_not_ready() {
                        sleep(Duration::from_millis(100)).await;
                    }
                    CommandError::Device(status)
                }
                // Not its own fault: again, without counting.
                Reply::Reset => continue,
                Reply::TooLate => {
                    self.report_fault();
                    CommandError::NoAnswer
                }
            };
            attempts += 1;
            let is_final = matches!(error, CommandError::Device(status) if status.is_final);
            if is_final || attempts == ATTEMPTS {
                match error {
                    CommandError::Device(status) => warn!(
                        "command {:#x} failed with status {:#x}",
                        command.opcode,
                        status.number()
                    ),
                    CommandError::NoAnswer => {
                        warn!("command {:#x} is never answered", command.opcode);
                    }
                }
                return Err(error);
            }
        }
    }

    pub async fn transfer(
        &self,
        write: bool,
        lba: u64,
        blocks: u32,
        data: (u64, u32),
    ) -> Result<(), CommandError> {
        let opcode = if write { io::WRITE } else { io::READ };
        let namespace = self.disk.borrow().namespace;
        self.run(Command::transfer(opcode, namespace, lba, blocks, data))
            .await
    }

    /// Everything that was written before survives a loss of power.
    pub async fn flush(&self) -> Result<(), CommandError> {
        let (namespace, needed) = {
            let disk = self.disk.borrow();
            (disk.namespace, disk.volatile_cache)
        };
        if !needed {
            // A write is durable when it is answered, but not while a reset
            // may still have lost it.
            return self.working().await;
        }
        self.run(Command {
            opcode: io::FLUSH,
            namespace,
            ..Command::default()
        })
        .await
    }

    fn report_fault(&self) {
        if self.phase.get() == Phase::Working {
            self.phase.set(Phase::Faulty);
            self.changed.notify_all();
        }
    }

    /// Resets the controller after faults. Returns when it is lost.
    pub async fn supervise(&self) -> Failure {
        loop {
            while self.phase.get() != Phase::Faulty {
                self.changed.notified().await;
            }
            warn!("the controller does not answer, it is reset");
            self.resets.set(self.resets.get() + 1);
            let result = if self.resets.get() > FRUITLESS_RESETS {
                Err(Failure("resetting the controller does not help"))
            } else {
                self.reset().await
            };
            let phase = if result.is_ok() {
                Phase::Working
            } else {
                Phase::Lost
            };
            self.phase.set(phase);
            self.changed.notify_all();
            if let Err(failure) = result {
                return failure;
            }
        }
    }

    async fn reset(&self) -> Result<(), Failure> {
        let mut result = Ok(());
        for _ in 0..RESTARTS {
            result = self.reset_once().await;
            if result.is_ok() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        result
    }

    async fn reset_once(&self) -> Result<(), Failure> {
        stop(&self.registers).await?;
        let disk = self.initialize().await?;
        if disk.info != self.info() {
            return Err(Failure("the disk has changed"));
        }
        self.disk.replace(disk);
        Ok(())
    }

    /// Lets the controller put everything in order before the power goes.
    pub async fn shut_down(&self, limit: Duration) {
        let registers = &self.registers;
        registers.shut_down();
        if !wait_until(limit, || registers.is_shut_down() || registers.is_gone()).await {
            warn!("the disk does not finish in time");
        }
    }

    fn collect(&self) {
        self.admin.collect(&self.registers);
        self.io.collect(&self.registers);
    }
}

async fn stop(registers: &Registers) -> Result<(), Failure> {
    registers.disable();
    let limit = Duration::from_millis(registers.capabilities().ready_timeout());
    if !wait_until(limit, || !registers.is_ready()).await {
        return Err(Failure("the controller does not stop"));
    }
    if registers.is_enabled() {
        // Reads as all ones
        return Err(Failure("the device is gone"));
    }
    Ok(())
}

async fn allocate(function: &pci_function::Client, size: usize) -> Result<(Mapping, u64), Failure> {
    let failed = Failure("no memory for the device");
    let AllocateDmaResult {
        memory,
        bus_address,
    } = function
        .allocate_dma(size as u64)
        .await
        .map_err(|_| failed)?;
    let mapping = memory.map(Access::ReadWrite).map_err(|_| failed)?;
    Ok((mapping, bus_address))
}

/// Serves one interrupt for as long as the controller exists.
async fn listen(controller: alloc::rc::Weak<Controller>, interrupt: Interrupt) {
    // Fails only if the bus service takes the device back, and then its
    // connection is closed as well.
    while interrupt.wait().await.is_ok() && interrupt.ack().is_ok() {
        let Some(controller) = controller.upgrade() else {
            return;
        };
        // Acknowledged first: an answer that comes from now on raises it
        // again. Both queues, because they may share the interrupt.
        controller.collect();
    }
}

impl synordel_block::Controller for Controller {
    fn info(&self) -> Info {
        self.info()
    }

    fn pool(&self) -> &Pool {
        &self.pool
    }

    async fn transfer(
        &self,
        write: bool,
        lba: u64,
        blocks: u32,
        data: (u64, u32),
    ) -> Result<(), BlockError> {
        let transfer = self.transfer(write, lba, blocks, data);
        transfer.await.map_err(convert)
    }

    async fn flush(&self) -> Result<(), BlockError> {
        self.flush().await.map_err(convert)
    }
}

fn convert(error: CommandError) -> BlockError {
    match error {
        CommandError::Device(status) if status.is_out_of_range() => BlockError::OutOfRange,
        CommandError::Device(status) if status.is_not_ready() => BlockError::NotReady,
        CommandError::Device(_) | CommandError::NoAnswer => BlockError::Device,
    }
}
