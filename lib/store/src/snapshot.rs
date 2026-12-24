//! Snapshots of the whole store: the root of an old generation, kept alive.
//!
//! A block that is no longer needed goes back to free space only if it was
//! written after the newest snapshot. Otherwise it is recorded as `DEAD` with
//! that snapshot; `gc` settles these records when the snapshot is deleted.

use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Dec, Enc};
use crate::error::{Error, Result};
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::page::Ptr;
use crate::tree::Tree;
use crate::txn::Txn;

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    /// Waits for the garbage collection, not visible any more.
    pub deleted: bool,
    pub time: i64,
    pub root: Ptr,
    pub name: String,
}

impl Snapshot {
    pub fn key(generation: u64) -> Vec<u8> {
        Key::new(keys::SNAPSHOT).u64(generation).done()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        e.u8(self.deleted as u8)
            .i64(self.time)
            .raw(&self.root.encode())
            .str(&self.name);
        e.0
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        let mut d = Dec(raw);
        let snapshot = Snapshot {
            deleted: d.u8()? != 0,
            time: d.i64()?,
            root: Ptr::decode(&d.array()?),
            name: d.str()?,
        };
        d.end()?;
        if snapshot.root.is_temp() {
            return Err(Error::Corrupt);
        }
        Ok(snapshot)
    }
}

impl<B: BlockIo> Tree<'_, B> {
    /// All snapshots including deleted ones, oldest first.
    pub async fn snapshots(&self) -> Result<Vec<(u64, Snapshot)>> {
        let mut out = Vec::new();
        let mut cursor = self.seek(&[keys::SNAPSHOT]).await?;
        while let Some(key) = cursor.key()
            && key[0] == keys::SNAPSHOT
        {
            out.push((keys::u64_at(key, 1)?, Snapshot::decode(cursor.value())?));
            cursor.next().await?;
        }
        Ok(out)
    }

    pub async fn snapshot(&self, generation: u64) -> Result<Snapshot> {
        let raw = self.get(&Snapshot::key(generation)).await?;
        let snapshot = Snapshot::decode(&raw.ok_or(Error::NotFound)?)?;
        if snapshot.deleted {
            return Err(Error::NotFound);
        }
        Ok(snapshot)
    }
}

impl<B: BlockIo> Txn<B> {
    /// Preserves the generation before this transaction. Must be its first
    /// change: from here on that generation's blocks are not freed.
    pub async fn take_snapshot(&mut self, name: &str) -> Result<u64> {
        let generation = self.generation - 1;
        let snapshot = Snapshot {
            deleted: false,
            time: self.now,
            root: self.root,
            name: name.into(),
        };
        self.counters.last_snapshot = generation;
        self.put(&Snapshot::key(generation), &snapshot.encode())
            .await?;
        Ok(generation)
    }

    pub async fn delete_snapshot(&mut self, generation: u64) -> Result<()> {
        let mut snapshot = self.tree().snapshot(generation).await?;
        snapshot.deleted = true;
        self.put(&Snapshot::key(generation), &snapshot.encode())
            .await
    }
}
