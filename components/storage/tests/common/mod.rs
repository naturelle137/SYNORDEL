//! A disk in memory behind `contracts/block.sidl` whose driver can end and
//! whose power can be cut, and the storage service on top of it.
#![allow(dead_code, reason = "every test program uses its own part")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::block::block::{self, AllocateBufferResult, BlockError};
use synordel_contracts::common::Value;
use synordel_contracts::content::fetch;
use synordel_contracts::storage::{
    ObjectInfo, ObjectStore, Query, VersionId, data_object, object_store,
};
use synordel_rt::exec::{self, JoinHandle};
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, sleep, timeout};
use synordel_rt::{Access, Channel, Mapping, Memory};

pub const FIRST: usize = 2048;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

pub struct Disk {
    /// What survives a loss of power.
    durable: RefCell<Vec<u8>>,
    /// Written since the last flush, in order: position and data.
    cache: RefCell<Vec<(usize, Vec<u8>)>>,
    /// With everything that was written.
    current: RefCell<Vec<u8>>,
    pub writes: Cell<usize>,
    /// Number of writes after which the power goes.
    pub cut_after: Cell<Option<usize>>,
    /// Requests that fail.
    pub broken: Cell<bool>,
    connections: RefCell<Vec<JoinHandle<()>>>,
    /// Sectors that cannot be read, until the end.
    pub unreadable: RefCell<Vec<usize>>,
    /// Sectors that cannot be written.
    pub unwritable: RefCell<Vec<usize>>,
    /// While this is set there is no driver.
    pub absent: Cell<bool>,
    seed: Cell<u64>,
}

impl Disk {
    /// A disk with one partition of `mib` MiB for Synordel, in blocks of 512
    /// bytes.
    pub fn new(mib: usize) -> Rc<Disk> {
        let partition = mib * 2048;
        let blocks = FIRST + partition + 34;
        let mut data = vec![0; blocks * 512];
        data[446 + 4] = 0xee;
        data[510..512].copy_from_slice(&[0x55, 0xaa]);
        let mut table = vec![0u8; 128 * 128];
        table[..16].copy_from_slice(&[
            0x5e, 0x7a, 0x1f, 0x7d, 0x0c, 0x5e, 0x6b, 0x4d, 0x9c, 0x57, 0x53, 0x59, 0x4e, 0x4f,
            0x52, 0x44,
        ]);
        table[16] = 1;
        table[32..40].copy_from_slice(&(FIRST as u64).to_le_bytes());
        table[40..48].copy_from_slice(&((FIRST + partition - 1) as u64).to_le_bytes());
        for (own, at) in [(1, 2), (blocks - 1, blocks - 33)] {
            let mut header = [0u8; 512];
            header[..8].copy_from_slice(b"EFI PART");
            header[10] = 1;
            header[12] = 92;
            for (place, value) in [(24, own), (40, 34), (48, blocks - 35), (72, at)] {
                header[place..place + 8].copy_from_slice(&(value as u64).to_le_bytes());
            }
            header[80] = 128;
            header[84] = 128;
            header[88..92].copy_from_slice(&crc32(&table).to_le_bytes());
            let sum = crc32(&header[..92]);
            header[16..20].copy_from_slice(&sum.to_le_bytes());
            data[own * 512..][..512].copy_from_slice(&header);
            data[at * 512..][..table.len()].copy_from_slice(&table);
        }
        Rc::new(Disk::with(data))
    }

    fn with(data: Vec<u8>) -> Disk {
        Disk {
            durable: RefCell::new(data.clone()),
            cache: RefCell::default(),
            current: RefCell::new(data),
            writes: Cell::new(0),
            cut_after: Cell::new(None),
            broken: Cell::new(false),
            connections: RefCell::default(),
            absent: Cell::new(false),
            unreadable: RefCell::default(),
            unwritable: RefCell::default(),
            seed: Cell::new(1),
        }
    }

    pub fn random(&self) -> u64 {
        let mut x = self.seed.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed.set(x);
        x
    }

    /// Changes the disk behind the back of everybody.
    pub fn poke(&self, at: usize, data: &[u8]) {
        self.durable.borrow_mut()[at..at + data.len()].copy_from_slice(data);
        self.current.borrow_mut()[at..at + data.len()].copy_from_slice(data);
    }

    pub fn content(&self) -> Vec<u8> {
        self.current.borrow().clone()
    }

    /// The disk after a loss of power: of what was not flushed, some sectors
    /// were written and others not.
    pub fn after_power_loss(&self, seed: u64) -> Rc<Disk> {
        let mut data = self.durable.borrow().clone();
        self.seed.set(seed | 1);
        for (at, written) in &*self.cache.borrow() {
            for (index, sector) in written.chunks(512).enumerate() {
                if self.random() % 2 == 0 {
                    data[at + index * 512..][..512].copy_from_slice(sector);
                }
            }
        }
        Rc::new(Disk::with(data))
    }

    /// The driver ends; the next connection reaches a new one.
    pub fn end_driver(&self) {
        for connection in self.connections.take() {
            connection.cancel();
        }
    }

    fn connect(self: &Rc<Self>, channel: Channel) {
        if self.absent.get() {
            return;
        }
        let driver = Driver {
            disk: self.clone(),
            buffers: RefCell::default(),
        };
        let connection = exec::spawn(async move {
            let _ = block::serve(channel, driver).await;
        });
        self.connections.borrow_mut().push(connection);
    }

    fn info(&self) -> block::Info {
        block::Info {
            model: "RAM".into(),
            serial: "1".into(),
            block_size: 512,
            blocks: (self.current.borrow().len() / 512) as u64,
            max_transfer: 128 << 10,
        }
    }
}

fn touches(sectors: &RefCell<Vec<usize>>, lba: u64, blocks: u32) -> bool {
    let range = lba as usize..lba as usize + blocks as usize;
    sectors.borrow().iter().any(|sector| range.contains(sector))
}

struct Driver {
    disk: Rc<Disk>,
    buffers: RefCell<Vec<Mapping>>,
}

impl Driver {
    async fn begin(&self) -> Result<(), BlockError> {
        // Requests overtake each other.
        for _ in 0..self.disk.random() % 4 {
            exec::yield_now().await;
        }
        if self.disk.broken.get() {
            return Err(BlockError::Device);
        }
        Ok(())
    }

    /// A machine without power does nothing any more.
    async fn check_power(&self) {
        let writes = self.disk.writes.get();
        if self.disk.cut_after.get().is_some_and(|end| writes >= end) {
            core::future::pending::<()>().await;
        }
    }
}

impl block::Server for Driver {
    async fn info(&self, _: &block::Context) -> block::Info {
        self.disk.info()
    }

    async fn allocate_buffer(
        &self,
        _: &block::Context,
        size: u64,
    ) -> Result<AllocateBufferResult, BlockError> {
        let buffer = Memory::create(size as usize).unwrap();
        let mut buffers = self.buffers.borrow_mut();
        buffers.push(buffer.map(Access::ReadWrite).unwrap());
        Ok(AllocateBufferResult {
            id: buffers.len() as u32 - 1,
            buffer,
        })
    }

    async fn release_buffer(&self, _: &block::Context, _: u32) -> Result<(), BlockError> {
        Ok(())
    }

    async fn read(
        &self,
        _: &block::Context,
        buffer: u32,
        offset: u64,
        lba: u64,
        blocks: u32,
    ) -> Result<(), BlockError> {
        self.begin().await?;
        let (at, length) = (lba as usize * 512, blocks as usize * 512);
        assert!(length <= 128 << 10);
        if touches(&self.disk.unreadable, lba, blocks) {
            return Err(BlockError::Device);
        }
        let data = &self.disk.current.borrow()[at..at + length];
        let buffers = self.buffers.borrow();
        buffers[buffer as usize]
            .write_bytes(offset as usize, data)
            .unwrap();
        Ok(())
    }

    async fn write(
        &self,
        _: &block::Context,
        buffer: u32,
        offset: u64,
        lba: u64,
        blocks: u32,
    ) -> Result<(), BlockError> {
        self.begin().await?;
        self.check_power().await;
        let (at, length) = (lba as usize * 512, blocks as usize * 512);
        assert!(at >= FIRST * 512, "outside of the partition");
        if touches(&self.disk.unwritable, lba, blocks) {
            return Err(BlockError::Device);
        }
        let mut data = vec![0; length];
        self.buffers.borrow()[buffer as usize]
            .read_bytes(offset as usize, &mut data)
            .unwrap();
        self.disk.current.borrow_mut()[at..at + length].copy_from_slice(&data);
        self.disk.cache.borrow_mut().push((at, data));
        self.disk.writes.set(self.disk.writes.get() + 1);
        Ok(())
    }

    async fn flush(&self, _: &block::Context) -> Result<(), BlockError> {
        self.begin().await?;
        self.check_power().await;
        for (at, data) in self.disk.cache.take() {
            self.disk.durable.borrow_mut()[at..at + data.len()].copy_from_slice(&data);
        }
        Ok(())
    }
}

/// The service on `disks`.
pub fn start(disks: &[&Rc<Disk>], locale: &str) -> Component {
    let mut builder = Builder::new().argument("locale", Value::Text(locale.into()));
    for disk in disks {
        let disk = Rc::clone(disk);
        builder = builder.connection("disk", move |channel| disk.connect(channel));
    }
    builder.spawn("storage", synordel_storage::run)
}

pub async fn open(service: &Component) -> object_store::Client {
    service.ready().await;
    service.connect::<ObjectStore>().unwrap()
}

/// Names of all objects, sorted.
pub async fn names(store: &object_store::Client) -> Vec<String> {
    let all = store.query(&Query::default()).await.unwrap();
    let mut names: Vec<String> = all.into_iter().map(|object| object.name).collect();
    names.sort();
    names
}

pub async fn find(store: &object_store::Client, name: &str) -> ObjectInfo {
    let all = store.query(&Query::default()).await.unwrap();
    let found = all.into_iter().find(|object| object.name == name);
    found.unwrap_or_else(|| panic!("no object `{name}`"))
}

pub async fn eventually(what: &str, mut condition: impl AsyncFnMut() -> bool) {
    for _ in 0..500 {
        if condition().await {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} does not happen");
}

/// Ends a test that hangs.
pub fn run<F: Future>(test: F) -> F::Output {
    exec::block_on(async {
        let limit = Duration::from_secs(120);
        timeout(limit, test).await.expect("hangs")
    })
}

/// The content of a version, through memory of the test's own.
pub async fn content(object: &data_object::Client, version: Option<VersionId>) -> Vec<u8> {
    let (memory, size) = fetch(object, version, u64::MAX).await.unwrap();
    let mut bytes = vec![0; size as usize];
    memory.unwrap().read(0, &mut bytes).unwrap();
    bytes
}
