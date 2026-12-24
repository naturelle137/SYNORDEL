//! A disk behind `contracts/block.sidl` as the object store wants it.
//!
//! - Data goes through memory shared with the driver, in pieces of 64 KiB, up
//!   to 64 of them at once.
//! - **Writes are answered as soon as the data is in shared memory.** `flush`
//!   waits for all of them, and only what is flushed counts for the store. If
//!   a write fails, every later write and flush fails, too, until the store is
//!   mounted again: otherwise somebody else's flush would hide the failure.
//! - **A driver that ends is not a failure.** Its successor resets the device
//!   and gets everything again that was not answered; what was answered is in
//!   the device or its cache, which only a loss of power clears.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::ops::Range;

use synordel_contracts::CallError;
use synordel_contracts::block::Block;
use synordel_contracts::block::block::{self, BlockError};
use synordel_rt::exec::{self, join_all};
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Access, Mapping, Startup, warn};
use synordel_store::{BLOCK_SIZE, BlockIo, IoError};

/// Data of one command.
const PIECE: usize = 64 << 10;
/// Contiguous memory is easier to find in small parts.
const BUFFER: usize = 1 << 20;
const BUFFERS: usize = 4;
const SLOTS: usize = BUFFERS * BUFFER / PIECE;
/// How long a driver may take to come back. The component manager gives up
/// after a few seconds.
const PATIENCE: Duration = Duration::from_secs(20);

/// Connection to one life of the driver.
struct Link {
    client: block::Client,
    buffers: Vec<(u32, Mapping)>,
}

impl Link {
    fn place(slot: usize) -> (usize, usize) {
        let at = slot * PIECE;
        (at / BUFFER, at % BUFFER)
    }

    fn store(&self, slot: usize, data: &[u8]) -> Result<(), IoError> {
        let (buffer, offset) = Self::place(slot);
        let (_, mapping) = self.buffers.get(buffer).ok_or(IoError)?;
        mapping.write_bytes(offset, data).map_err(|_| IoError)
    }

    fn load(&self, slot: usize, data: &mut [u8]) -> Result<(), IoError> {
        let (buffer, offset) = Self::place(slot);
        let (_, mapping) = self.buffers.get(buffer).ok_or(IoError)?;
        mapping.read_bytes(offset, data).map_err(|_| IoError)
    }

    async fn transfer(
        &self,
        write: bool,
        slot: usize,
        lba: u64,
        blocks: u32,
    ) -> Result<(), CallError<BlockError>> {
        let (buffer, offset) = Self::place(slot);
        // One without buffers was never connected.
        let Some((id, _)) = self.buffers.get(buffer) else {
            return Err(CallError::Disconnected);
        };
        if write {
            self.client.write(*id, offset as u64, lba, blocks).await
        } else {
            self.client.read(*id, offset as u64, lba, blocks).await
        }
    }
}

pub struct Disk {
    startup: Startup,
    grant: &'static str,
    instance: u64,
    info: block::Info,
    link: RefCell<Rc<Link>>,
    /// Several tasks that notice the end of a driver share a new connection.
    linking: Mutex<()>,
    free: RefCell<Vec<usize>>,
    released: Notify,
    /// Blocks of the writes under way, by their order.
    writes: RefCell<BTreeMap<u64, Range<u64>>>,
    next_write: Cell<u64>,
    written: Notify,
    /// A write was lost.
    failed: Cell<bool>,
    /// The driver did not come back in time. Until it does, nobody waits for
    /// it any more.
    absent: Cell<bool>,
}

/// A place in shared memory for one piece.
struct Slot<'a> {
    disk: &'a Disk,
    number: usize,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.disk.free.borrow_mut().push(self.number);
        self.disk.released.notify_one();
    }
}

async fn connect(
    startup: &Startup,
    grant: &str,
    instance: u64,
) -> Result<(Link, block::Info), CallError<BlockError>> {
    let client = startup
        .connect_instance::<Block>(grant, instance)
        .await
        .map_err(|_| CallError::Disconnected)?;
    let info = client.info().await.map_err(CallError::widen)?;
    let mut buffers = Vec::new();
    for _ in 0..BUFFERS {
        let new = client.allocate_buffer(BUFFER as u64).await?;
        let mapping = new
            .buffer
            .map_range(0, BUFFER, Access::ReadWrite)
            .map_err(CallError::Kernel)?;
        buffers.push((new.id, mapping));
    }
    Ok((Link { client, buffers }, info))
}

impl Disk {
    /// Connects to the disk behind `instance` of `grant`.
    pub async fn open(
        startup: &Startup,
        grant: &'static str,
        instance: u64,
    ) -> Result<Rc<Disk>, IoError> {
        let connected = connect(startup, grant, instance).await;
        let (link, info) = connected.map_err(|error| {
            warn!("disk {instance} is not available: {error}");
            IoError
        })?;
        let size = info.block_size as usize;
        if !size.is_power_of_two()
            || !(512..=BLOCK_SIZE).contains(&size)
            || (info.max_transfer as usize) < BLOCK_SIZE
        {
            warn!("disk {instance} has blocks of {size} bytes");
            return Err(IoError);
        }
        Ok(Rc::new(Disk {
            startup: startup.clone(),
            grant,
            instance,
            info,
            link: RefCell::new(Rc::new(link)),
            linking: Mutex::new(()),
            free: RefCell::new((0..SLOTS).rev().collect()),
            released: Notify::new(),
            writes: RefCell::default(),
            next_write: Cell::new(0),
            written: Notify::new(),
            failed: Cell::new(false),
            absent: Cell::new(false),
        }))
    }

    pub fn info(&self) -> &block::Info {
        &self.info
    }

    /// Bytes of one command, whole blocks of any size.
    fn piece(&self) -> usize {
        let limit = self.info.max_transfer as usize / BLOCK_SIZE * BLOCK_SIZE;
        PIECE.min(limit)
    }

    async fn slot(&self) -> Slot<'_> {
        loop {
            let number = self.free.borrow_mut().pop();
            if let Some(number) = number {
                return Slot { disk: self, number };
            }
            self.released.notified().await;
        }
    }

    /// The connection that replaces `old`.
    async fn reconnect(&self, old: &Rc<Link>) -> Result<Rc<Link>, IoError> {
        let _guard = self.linking.lock().await;
        let current = self.link.borrow().clone();
        if !Rc::ptr_eq(&current, old) {
            return Ok(current);
        }
        let start = Instant::now();
        let mut pause = Duration::from_millis(5);
        loop {
            match connect(&self.startup, self.grant, self.instance).await {
                Ok((link, info)) if info == self.info => {
                    warn!("disk {} is back", self.instance);
                    let link = Rc::new(link);
                    self.link.replace(link.clone());
                    self.absent.set(false);
                    return Ok(link);
                }
                Ok(_) => {
                    warn!("disk {} is another one now", self.instance);
                    return Err(IoError);
                }
                Err(error) if self.absent.get() || start.elapsed() > PATIENCE => {
                    self.absent.set(true);
                    warn!("disk {} does not come back: {error}", self.instance);
                    return Err(IoError);
                }
                Err(_) => {
                    sleep(pause).await;
                    pause = (pause * 2).min(Duration::from_secs(1));
                }
            }
        }
    }

    /// Moves the content of a slot, also across the end of a driver. For a
    /// write the slot is filled in `link`. Returns the connection that has it
    /// after a read.
    async fn transfer(
        &self,
        write: bool,
        mut link: Rc<Link>,
        slot: usize,
        lba: u64,
        length: usize,
    ) -> Result<Rc<Link>, IoError> {
        let blocks = (length / self.info.block_size as usize) as u32;
        loop {
            match link.transfer(write, slot, lba, blocks).await {
                Ok(()) => return Ok(link),
                Err(CallError::Service(error)) => {
                    warn!(
                        "disk {}: {} of {blocks} blocks at {lba} failed: {error}",
                        self.instance,
                        if write { "writing" } else { "reading" },
                    );
                    return Err(IoError);
                }
                Err(_) => {
                    let new = self.reconnect(&link).await?;
                    if write {
                        let mut data = alloc::vec![0; length];
                        link.load(slot, &mut data)?;
                        new.store(slot, &data)?;
                    }
                    link = new;
                }
            }
        }
    }

    /// Waits for writes under way that touch `range`.
    async fn settled(&self, range: &Range<u64>) {
        let touches = |other: &Range<u64>| other.start < range.end && range.start < other.end;
        while self.writes.borrow().values().any(touches) {
            self.written.notified().await;
        }
    }

    /// `out` has whole blocks.
    pub async fn read(&self, lba: u64, out: &mut [u8]) -> Result<(), IoError> {
        let size = self.info.block_size as usize;
        let range = self.range(lba, out.len())?;
        self.settled(&range).await;
        let piece = self.piece();
        let parts = out.chunks_mut(piece).enumerate().map(|(index, part)| {
            let lba = lba + (index * (piece / size)) as u64;
            async move {
                let slot = self.slot().await;
                let link = self.link.borrow().clone();
                let link = self
                    .transfer(false, link, slot.number, lba, part.len())
                    .await?;
                link.load(slot.number, part)
            }
        });
        let results = join_all(parts).await;
        results.into_iter().collect()
    }

    /// Returns when `data` is on its way, see above. `permitted` is asked right
    /// before each part leaves.
    pub async fn write(
        self: &Rc<Self>,
        lba: u64,
        data: &[u8],
        permitted: impl Fn() -> Result<(), IoError>,
    ) -> Result<(), IoError> {
        let size = self.info.block_size as usize;
        let range = self.range(lba, data.len())?;
        // Two writes to the same place must not overtake each other.
        self.settled(&range).await;
        let mut lba = lba;
        for part in data.chunks(self.piece()) {
            // The slot belongs to the task from here on.
            let slot = self.slot().await.number_for_task();
            let link = self.link.borrow().clone();
            if self.failed.get() || permitted().is_err() || link.store(slot, part).is_err() {
                drop(Slot {
                    disk: self,
                    number: slot,
                });
                return Err(IoError);
            }
            let blocks = (part.len() / size) as u64;
            let order = self.next_write.get();
            self.next_write.set(order + 1);
            self.writes.borrow_mut().insert(order, lba..lba + blocks);
            let (disk, length, start) = (self.clone(), part.len(), lba);
            exec::spawn(async move {
                let slot = Slot {
                    disk: &disk,
                    number: slot,
                };
                let result = disk.transfer(true, link, slot.number, start, length).await;
                if result.is_err() {
                    disk.failed.set(true);
                }
                drop(slot);
                disk.writes.borrow_mut().remove(&order);
                disk.written.notify_all();
            });
            lba += blocks;
        }
        Ok(())
    }

    /// Completes when every write before is durable.
    pub async fn flush(&self) -> Result<(), IoError> {
        let end = self.next_write.get();
        loop {
            let first = self.writes.borrow().keys().next().copied();
            if first.is_none_or(|first| first >= end) {
                break;
            }
            self.written.notified().await;
        }
        let mut link = self.link.borrow().clone();
        loop {
            if self.failed.get() {
                return Err(IoError);
            }
            match link.client.flush().await {
                Ok(()) => break,
                Err(CallError::Service(error)) => {
                    warn!("disk {}: flushing failed: {error}", self.instance);
                    self.failed.set(true);
                }
                Err(_) => match self.reconnect(&link).await {
                    Ok(new) => link = new,
                    Err(_) => self.failed.set(true),
                },
            }
        }
        // A write that failed meanwhile belongs to somebody whose next step
        // is a flush of its own.
        Ok(())
    }

    /// Forgets that writes were lost, when the store is mounted again.
    async fn renew(&self) {
        while !self.writes.borrow().is_empty() {
            self.written.notified().await;
        }
        self.failed.set(false);
    }

    fn range(&self, lba: u64, length: usize) -> Result<Range<u64>, IoError> {
        let blocks = (length / self.info.block_size as usize) as u64;
        lba.checked_add(blocks)
            .filter(|&end| end <= self.info.blocks)
            .map(|end| lba..end)
            .ok_or(IoError)
    }
}

impl Slot<'_> {
    /// Ends the borrow; the task makes a new `Slot` of the number.
    fn number_for_task(self) -> usize {
        let number = self.number;
        core::mem::forget(self);
        number
    }
}

/// A partition in the blocks of the store, for one mount.
pub struct Partition {
    disk: Rc<Disk>,
    first: u64,
    blocks: u64,
    /// The store was mounted again on a successor. Whoever still has the old
    /// one must not touch the disk any more.
    retired: Cell<bool>,
}

impl Partition {
    /// `first` and `length` in blocks of the disk.
    pub fn new(disk: Rc<Disk>, first: u64, length: u64) -> Partition {
        let blocks = length / (BLOCK_SIZE as u64 / u64::from(disk.info.block_size));
        Partition {
            disk,
            first,
            blocks,
            retired: Cell::new(false),
        }
    }

    /// Ends this one and returns another one on the same place, on which lost
    /// writes are forgotten.
    pub async fn succeed(&self) -> Partition {
        self.retired.set(true);
        // What was handed over before arrives before anything is read.
        self.disk.renew().await;
        Partition {
            disk: self.disk.clone(),
            first: self.first,
            blocks: self.blocks,
            retired: Cell::new(false),
        }
    }

    fn usable(&self) -> Result<(), IoError> {
        if self.retired.get() {
            Err(IoError)
        } else {
            Ok(())
        }
    }

    pub fn disk(&self) -> &Rc<Disk> {
        &self.disk
    }

    fn lba(&self, block: u64, length: usize) -> Result<u64, IoError> {
        let end = block.checked_add((length / BLOCK_SIZE) as u64);
        if !length.is_multiple_of(BLOCK_SIZE) || end.is_none_or(|end| end > self.blocks) {
            return Err(IoError);
        }
        Ok(self.first + block * (BLOCK_SIZE as u64 / u64::from(self.disk.info.block_size)))
    }
}

impl BlockIo for Partition {
    fn blocks(&self) -> u64 {
        self.blocks
    }

    async fn read(&self, block: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.usable()?;
        self.disk.read(self.lba(block, buf.len())?, buf).await?;
        // A successor may have used the blocks for something else meanwhile.
        self.usable()
    }

    async fn write(&self, block: u64, buf: &[u8]) -> Result<(), IoError> {
        let lba = self.lba(block, buf.len())?;
        self.disk.write(lba, buf, || self.usable()).await
    }

    async fn flush(&self) -> Result<(), IoError> {
        self.usable()?;
        self.disk.flush().await?;
        self.usable()
    }
}
