//! The system disk behind `contracts/block.sidl`.

use synordel_contracts::block::Block;
use synordel_contracts::block::block;
use synordel_rt::{Access, Mapping, Startup, warn};
use synordel_update::{Broken, Disk, SECTOR};

/// Grant that leads to the disks of this kind.
const GRANT: &str = "disk";
const BUFFER: usize = 64 << 10;

pub struct SystemDisk {
    client: block::Client,
    buffer: u32,
    mapping: Mapping,
    sectors: u64,
}

impl SystemDisk {
    async fn open(startup: &Startup, instance: u64) -> Option<SystemDisk> {
        let client = startup
            .connect_instance::<Block>(GRANT, instance)
            .await
            .ok()?;
        let info = client.info().await.ok()?;
        if info.block_size as usize != SECTOR || (info.max_transfer as usize) < BUFFER {
            return None;
        }
        let new = client.allocate_buffer(BUFFER as u64).await.ok()?;
        let mapping = new.buffer.map_range(0, BUFFER, Access::ReadWrite).ok()?;
        Some(SystemDisk {
            client,
            buffer: new.id,
            mapping,
            sectors: info.blocks,
        })
    }

    /// The first disk that holds a system of Synordel.
    pub async fn find(startup: &Startup) -> Option<SystemDisk> {
        let instances = startup.instances(GRANT).await.ok()?;
        for instance in instances {
            let Some(disk) = SystemDisk::open(startup, instance).await else {
                warn!("disk {instance} cannot be used");
                continue;
            };
            if synordel_update::System::open(&disk).await.is_ok() {
                return Some(disk);
            }
        }
        None
    }

    fn check(&self, lba: u64, length: usize) -> Result<(), Broken> {
        let end = lba.checked_add((length / SECTOR) as u64);
        match length.is_multiple_of(SECTOR) && end.is_some_and(|end| end <= self.sectors) {
            true => Ok(()),
            false => Err(Broken),
        }
    }
}

/// Pieces go through the one buffer, so one request at a time; the caller is a
/// single task.
impl Disk for SystemDisk {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    async fn read(&self, lba: u64, data: &mut [u8]) -> Result<(), Broken> {
        self.check(lba, data.len())?;
        for (index, part) in data.chunks_mut(BUFFER).enumerate() {
            let at = lba + (index * BUFFER / SECTOR) as u64;
            let blocks = (part.len() / SECTOR) as u32;
            let read = self.client.read(self.buffer, 0, at, blocks).await;
            read.map_err(|_| Broken)?;
            self.mapping.read_bytes(0, part).map_err(|_| Broken)?;
        }
        Ok(())
    }

    async fn write(&self, lba: u64, data: &[u8]) -> Result<(), Broken> {
        self.check(lba, data.len())?;
        for (index, part) in data.chunks(BUFFER).enumerate() {
            let at = lba + (index * BUFFER / SECTOR) as u64;
            let blocks = (part.len() / SECTOR) as u32;
            self.mapping.write_bytes(0, part).map_err(|_| Broken)?;
            let written = self.client.write(self.buffer, 0, at, blocks).await;
            written.map_err(|_| Broken)?;
        }
        Ok(())
    }

    async fn flush(&self) -> Result<(), Broken> {
        self.client.flush().await.map_err(|_| Broken)
    }
}
