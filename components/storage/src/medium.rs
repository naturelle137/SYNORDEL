//! Where the store lives: the first disk with a Synordel partition, or memory
//! if there is none.
//!
//! Only a partition of our own type whose start and end are empty is ever
//! formatted. Everything else that is no store stays as it is; the user is
//! told through `ObjectStore.medium`.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use synordel_contracts::storage::object_store::{Health, Medium, Place};
use synordel_rt::{Startup, info, random, time, warn};
use synordel_store::{
    BLOCK_SIZE, BlockIo, Environment, Error, FormatOptions, IoError, MemDisk, Options, probe,
};

use crate::convert;
use crate::disk::{Disk, Partition};
use crate::gpt::{self, GptError};

/// Store in memory, for a machine without a disk.
const MEMORY_BLOCKS: u64 = (64 << 20) / BLOCK_SIZE as u64;
/// What has to be empty at the start and the end of a partition before it is
/// formatted. File systems and their relatives have their marks there.
const HEAD: u64 = (1 << 20) / BLOCK_SIZE as u64;
const TAIL: u64 = (128 << 10) / BLOCK_SIZE as u64;
/// Where formatting writes the first superblock and its copy, see `docs/store-format.md`.
const FIRST_SUPERBLOCK: [usize; 2] = [16, 24];

pub enum Device {
    Disk(Partition),
    Memory(MemDisk),
}

impl BlockIo for Device {
    fn blocks(&self) -> u64 {
        match self {
            Device::Disk(disk) => disk.blocks(),
            Device::Memory(memory) => memory.blocks(),
        }
    }

    async fn read(&self, block: u64, buf: &mut [u8]) -> Result<(), IoError> {
        match self {
            Device::Disk(disk) => disk.read(block, buf).await,
            Device::Memory(memory) => memory.read(block, buf).await,
        }
    }

    async fn write(&self, block: u64, buf: &[u8]) -> Result<(), IoError> {
        match self {
            Device::Disk(disk) => disk.write(block, buf).await,
            Device::Memory(memory) => memory.write(block, buf).await,
        }
    }

    async fn flush(&self) -> Result<(), IoError> {
        match self {
            Device::Disk(disk) => disk.flush().await,
            Device::Memory(memory) => memory.flush().await,
        }
    }
}

pub type Store = synordel_store::Store<Rc<Device>>;

/// Clock and random numbers of the system.
pub struct System;

impl Environment for System {
    fn now(&self) -> i64 {
        time::unix_time()
    }

    fn random(&self, out: &mut [u8]) {
        random::fill(out);
    }
}

/// Memory of the engine: 8 MiB of tree pages, 16 MiB of content, at most 32
/// MiB of changed pages in one transaction.
pub fn options() -> Options {
    Options {
        cached_pages: 2048,
        cached_content: 16 << 20,
        max_transaction_pages: 8192,
        ..Options::default()
    }
}

/// A mounted store and what it lies on.
pub struct Mounted {
    pub store: Store,
    pub medium: Medium,
}

/// State of one partition.
enum Found {
    Store,
    Blank,
    Unusable(Place),
}

async fn is_zero(partition: &Partition, start: u64, blocks: u64) -> Result<bool, IoError> {
    let mut data = vec![0; blocks as usize * BLOCK_SIZE];
    partition.read(start, &mut data).await?;
    Ok(data.iter().all(|&byte| byte == 0))
}

/// Nothing was ever stored here. A formatting that was interrupted leaves
/// nothing but a part of the first superblock or of its copy.
async fn is_blank(partition: &Partition) -> Result<bool, IoError> {
    let head = HEAD.min(partition.blocks());
    let mut data = vec![0; head as usize * BLOCK_SIZE];
    partition.read(0, &mut data).await?;
    let mut blocks = data.chunks(BLOCK_SIZE).enumerate();
    let empty = blocks.all(|(index, block)| {
        let interrupted = FIRST_SUPERBLOCK.contains(&index) && block.starts_with(b"SYNSTORE");
        interrupted || block.iter().all(|&byte| byte == 0)
    });
    let tail = TAIL.min(partition.blocks());
    Ok(empty && is_zero(partition, partition.blocks() - tail, tail).await?)
}

async fn examine(partition: &Partition) -> Found {
    let failed = Found::Unusable(Place::Failed);
    let damaged = match probe(partition).await {
        Ok(_) => return Found::Store,
        Err(Error::Unsupported) => return Found::Unusable(Place::Newer),
        Err(Error::NotAStore) => Place::Foreign,
        Err(Error::Corrupt) => Place::Damaged,
        Err(_) => return failed,
    };
    match is_blank(partition).await {
        Ok(true) => Found::Blank,
        Ok(false) => Found::Unusable(damaged),
        Err(_) => failed,
    }
}

/// All partitions for Synordel on one disk.
async fn partitions(disk: &Rc<Disk>) -> Result<Vec<Partition>, Place> {
    let info = disk.info();
    let size = info.block_size as usize;
    let found = gpt::find(
        gpt::SYNORDEL_STORE,
        size,
        info.blocks,
        async |first, count| {
            let mut data = vec![0; count * size];
            disk.read(first, &mut data).await.map(|()| data)
        },
    )
    .await;
    match found {
        Ok(found) => {
            let partition = |p: gpt::Partition| Partition::new(disk.clone(), p.first, p.blocks);
            Ok(found.into_iter().map(partition).collect())
        }
        Err(GptError::NoTable) => Ok(Vec::new()),
        Err(GptError::Device) => Err(Place::Failed),
    }
}

/// Finds the store of this machine, formats an empty partition for it, or
/// takes memory. `grant` leads to the disks.
pub async fn open(startup: &Startup, grant: &'static str) -> Mounted {
    let mut trouble: Option<(Place, String)> = None;
    let mut blank = None;
    let instances = startup.instances(grant).await.unwrap_or_default();
    let place = match instances.is_empty() {
        true => Place::NoDisk,
        false => Place::NoPartition,
    };
    for instance in instances {
        let Ok(disk) = Disk::open(startup, grant, instance).await else {
            // It may be the one with the user's objects.
            trouble.get_or_insert((Place::Failed, String::new()));
            continue;
        };
        let model = disk.info().model.clone();
        let found = match partitions(&disk).await {
            Ok(found) => found,
            Err(place) => {
                trouble.get_or_insert((place, model));
                continue;
            }
        };
        for partition in found {
            match examine(&partition).await {
                Found::Store => match mount(Rc::new(Device::Disk(partition)), &model).await {
                    Ok(mounted) => return mounted,
                    Err(place) => {
                        trouble.get_or_insert((place, model.clone()));
                    }
                },
                Found::Blank if blank.is_none() => blank = Some(partition),
                Found::Blank => {}
                Found::Unusable(place) => {
                    trouble.get_or_insert((place, model.clone()));
                }
            }
        }
    }
    // A new, empty store next to one that cannot be read would only make the
    // user think that everything is gone.
    if let (Some(partition), None) = (blank, &trouble) {
        let model = partition.disk().info().model.clone();
        let device = Rc::new(Device::Disk(partition));
        let options = FormatOptions {
            label: "Synordel".into(),
            uuid: None,
        };
        let place = match Store::format(&device, &System, options).await {
            Ok(()) => match mount(device, &model).await {
                Ok(mounted) => {
                    info!("empty partition on {model} formatted");
                    return mounted;
                }
                Err(place) => place,
            },
            Err(error) => {
                warn!("the partition on {model} cannot be formatted: {error}");
                match error {
                    Error::Device => Place::Failed,
                    // Too small
                    _ => Place::NoPartition,
                }
            }
        };
        trouble = Some((place, model));
    }
    let (place, disk) = trouble.unwrap_or((place, String::new()));
    warn!("objects are kept in memory only: {place:?} {disk}");
    let health = Health::Good;
    in_memory(Medium {
        place,
        disk,
        health,
    })
    .await
}

async fn mount(device: Rc<Device>, disk: &str) -> Result<Mounted, Place> {
    match Store::mount(device, Box::new(System), options()).await {
        Ok(store) => {
            let health = convert::health(store.condition());
            if health != Health::Good {
                warn!("a part of {disk} cannot be read: {health:?}");
            }
            Ok(Mounted {
                store,
                medium: Medium {
                    place: Place::Disk,
                    disk: disk.into(),
                    health,
                },
            })
        }
        Err(error) => {
            warn!("the store on {disk} cannot be opened: {error}");
            Err(match error {
                Error::Unsupported => Place::Newer,
                Error::Device => Place::Failed,
                _ => Place::Damaged,
            })
        }
    }
}

async fn in_memory(medium: Medium) -> Mounted {
    let device = Rc::new(Device::Memory(MemDisk::new(MEMORY_BLOCKS)));
    // Memory does not fail, and the size is one the engine accepts.
    let formatted = Store::format(&device, &System, FormatOptions::default()).await;
    formatted.expect("store in memory");
    let store = Store::mount(device, Box::new(System), options()).await;
    Mounted {
        store: store.expect("store in memory"),
        medium,
    }
}

/// Mounts the store of `old` again after its device has failed.
pub async fn remount(old: &Store) -> Result<Store, Error> {
    let device = match &**old.io() {
        Device::Disk(partition) => Rc::new(Device::Disk(partition.succeed().await)),
        Device::Memory(_) => return Err(Error::Device),
    };
    let store = Store::mount(device, Box::new(System), options()).await?;
    if store.device().uuid != old.device().uuid {
        return Err(Error::NotAStore);
    }
    // Never behind what a client was told.
    if store.stats().generation < old.stats().generation {
        return Err(Error::Corrupt);
    }
    Ok(store)
}
