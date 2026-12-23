//! Space reclamation in small transactions.
//!
//! Everything that waits for removal is recorded in the tree: erased objects,
//! nodes without references, deleted snapshots, and parts of uploads that
//! never finished. Each step is an ordinary transaction, so a crash only
//! means that the rest is still waiting.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::inner::Inner;
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::objects::Version;
use crate::ops::{decode_terms, encode_terms};
use crate::snapshot::Snapshot;
use crate::txn::{Txn, decode_dead};
use crate::types::*;
use crate::undo::decode_entries;

/// What a step of `gc_step` or `compact_step` achieved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Records, references or extents handled.
    pub done: usize,
    /// Call again.
    pub more: bool,
}

impl<B: BlockIo> Inner<B> {
    pub async fn gc_step(self: &Rc<Self>, budget: usize) -> Result<Progress> {
        let mut budget = budget.max(1);
        loop {
            let mut txn = self.write(true).await?;
            match txn.collect(budget).await {
                Ok(0) => return Ok(Progress::default()),
                Ok(done) => match txn.commit().await {
                    Ok(_) => {
                        return Ok(Progress {
                            done,
                            more: done >= budget,
                        });
                    }
                    // Freeing needs space first; try with less.
                    Err(Error::NoSpace | Error::TooLarge) if budget > 1 => budget /= 4,
                    Err(e) => return Err(e),
                },
                Err(Error::NoSpace | Error::TooLarge) if budget > 1 => budget /= 4,
                Err(e) => return Err(e),
            }
            budget = budget.max(1);
        }
    }

    /// Called when space runs out; true if something was freed.
    pub async fn reclaim(self: &Rc<Self>) -> Result<bool> {
        Ok(self.gc_step(1024).await?.done > 0)
    }

    /// Moves chunks that are stored in pieces to one contiguous run.
    pub async fn compact_step(self: &Rc<Self>, budget: usize) -> Result<Progress> {
        let mut txn = self.write(false).await?;
        let from = match self.compaction.get() {
            Some(hash) => keys::chunk(keys::CHUNK, &hash),
            None => [keys::CHUNK].to_vec(),
        };
        let mut moves = Vec::new();
        let mut looked = 0;
        let mut next = None;
        {
            let geometry = self.space.borrow().geometry.clone();
            let mut cursor = txn.tree().seek(&from).await?;
            while let Some(key) = cursor.key()
                && key[0] == keys::CHUNK
            {
                let hash = ContentHash(keys::hash_at(key, 1)?);
                if moves.len() >= budget.max(1) || looked >= 64 * budget.max(1) {
                    next = Some(hash);
                    break;
                }
                looked += 1;
                let chunk = crate::content::Chunk::decode(cursor.value(), &geometry)?;
                // Snapshots would keep the old copy: moving gains nothing.
                let ours = chunk.birth > txn.counters.last_snapshot;
                if chunk.runs.len() > 1 && ours && !chunk.damaged {
                    moves.push((hash, chunk));
                }
                cursor.next().await?;
            }
        }
        let mut done = 0;
        for (hash, old) in moves {
            let data = match self.read_chunk_at(&hash, &old).await {
                Ok(data) => data,
                Err(Error::Corrupt) => continue,
                Err(e) => return Err(e),
            };
            let mut new = match txn.write_chunk(&old, &data, true).await {
                Ok(new) => new,
                Err(Error::NoSpace) => continue,
                Err(e) => return Err(e),
            };
            new.refs = old.refs;
            for run in &old.runs {
                txn.free(*run, old.birth);
            }
            txn.put(&keys::chunk(keys::CHUNK, &hash), &new.encode())
                .await?;
            done += 1;
        }
        if done > 0 {
            txn.commit().await?;
        }
        self.compaction.set(next);
        Ok(Progress {
            done,
            more: next.is_some(),
        })
    }
}

impl<B: BlockIo> Txn<B> {
    /// Removes up to about `budget` things that wait for it.
    async fn collect(&mut self, budget: usize) -> Result<usize> {
        let mut left = budget;
        self.collect_uploads(&mut left).await?;
        self.collect_erased(&mut left).await?;
        while left > 0 {
            let waiting = self.tree().keys(&[keys::ORPHAN], left.min(64)).await?;
            if waiting.is_empty() {
                break;
            }
            for key in waiting {
                if left == 0 {
                    break;
                }
                let hash = ContentHash(keys::hash_at(&key, 1)?);
                let done = self.remove_orphan(&hash).await?;
                left = left.saturating_sub(done);
            }
        }
        self.collect_snapshots(&mut left).await?;
        Ok(budget - left)
    }

    async fn collect_uploads(&mut self, left: &mut usize) -> Result<()> {
        let mut from = [keys::UPLOAD].to_vec();
        while *left > 0 {
            let found = {
                let cursor = self.tree().seek(&from).await?;
                match cursor.key() {
                    Some(key) if key[0] == keys::UPLOAD => key.to_vec(),
                    _ => return Ok(()),
                }
            };
            let upload = keys::u64_at(&found, 1)?;
            if self.inner.uploads.borrow().contains(&upload) {
                from = Key::new(keys::UPLOAD).u64(upload + 1).done();
                continue;
            }
            let prefix = found.get(..13).ok_or(Error::Corrupt)?;
            let hashes = self.tree().get_long(prefix).await?;
            let hashes = hashes.ok_or(Error::Corrupt)?;
            let (hashes, _) = hashes.as_chunks::<32>();
            // Taken from the end, so that the rest is a valid record.
            let part = hashes.len().min(*left);
            let (rest, now) = hashes.split_at(hashes.len() - part);
            for hash in now {
                self.chunk_unref(&ContentHash(*hash)).await?;
            }
            *left -= part.max(1);
            if rest.is_empty() {
                self.delete_long(prefix).await?;
            } else {
                self.put_long(prefix, rest.as_flattened()).await?;
            }
        }
        Ok(())
    }

    async fn collect_erased(&mut self, left: &mut usize) -> Result<()> {
        let mut finished = BTreeSet::new();
        for key in self.tree().keys(&[keys::ERASED], *left).await? {
            let id = keys::trailing_id(&key)?;
            if !self.collect_object(id, left).await? {
                break;
            }
            self.delete(&key).await?;
            finished.insert(id);
        }
        if finished.is_empty() {
            return Ok(());
        }
        // Undo records contain old names and properties.
        let records = self.tree().keys(&[keys::UNDO], usize::MAX).await?;
        for key in records.iter().filter(|key| key.ends_with(&[0, 0])) {
            let prefix = &key[..key.len() - 2];
            let raw = self.tree().get_long(prefix).await?;
            let entries = decode_entries(&raw.ok_or(Error::Corrupt)?)?;
            if entries.iter().any(|e| e.concerns(&finished)) {
                self.delete_long(prefix).await?;
                self.counters.undo = self.counters.undo.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// Removes records of an erased object; true when none are left.
    async fn collect_object(&mut self, id: ObjectId, left: &mut usize) -> Result<bool> {
        let versions = Key::new(keys::VERSION).id(&id).done();
        for (key, raw) in self.tree().long_records(&versions, *left).await? {
            self.body_unref(&Version::decode(&raw)?.body).await?;
            self.delete_long(&key).await?;
            self.counters.versions = self.counters.versions.saturating_sub(1);
            *left -= 1;
        }
        for table in [keys::RELATION, keys::REVERSE] {
            let other_table = keys::RELATION + keys::REVERSE - table;
            let prefix = Key::new(table).id(&id).done();
            for key in self.tree().keys(&prefix, *left).await? {
                let (kind, other) = keys::relation_parts(&key)?;
                self.delete(&keys::relation(other_table, &other, kind, &id))
                    .await?;
                self.delete(&key).await?;
                *left -= 1;
            }
        }
        let branches = Key::new(keys::BRANCH).id(&id).done();
        for key in self.tree().keys(&branches, *left).await? {
            self.delete(&key).await?;
            *left -= 1;
        }
        let terms_key = Key::new(keys::TERMS_OF).id(&id).done();
        if *left > 0
            && let Some(raw) = self.tree().get_long(&terms_key).await?
        {
            let mut terms = decode_terms(&raw)?;
            while *left > 0
                && let Some((term, places)) = terms.pop_last()
            {
                self.remove_posting(&term, places, &id).await?;
                *left -= 1;
            }
            if terms.is_empty() {
                self.delete_long(&terms_key).await?;
            } else {
                self.put_long(&terms_key, &encode_terms(&terms)).await?;
            }
        }
        if *left == 0 {
            // Something may remain; the next step finds out.
            return Ok(false);
        }
        *left -= 1;
        Ok(true)
    }

    /// Frees what only a deleted snapshot needed. Blocks its predecessor
    /// also refers to are handed over to that one.
    async fn collect_snapshots(&mut self, left: &mut usize) -> Result<()> {
        while *left > 0 {
            let mut previous = 0;
            let mut deleted = None;
            for (generation, snapshot) in self.tree().snapshots().await? {
                if snapshot.deleted {
                    deleted = Some(generation);
                    break;
                }
                previous = generation;
            }
            let Some(generation) = deleted else {
                return Ok(());
            };
            let prefix = Key::new(keys::DEAD).u64(generation).done();
            let records = self.tree().keys(&prefix, *left).await?;
            let complete = records.len() < *left;
            for key in records {
                let raw = self.tree().get(&key).await?.ok_or(Error::Corrupt)?;
                let mut keep = Vec::new();
                for (extent, birth) in decode_dead(&raw)? {
                    if birth > previous {
                        self.free_now(extent);
                    } else {
                        keep.push((extent, birth));
                    }
                }
                self.delete(&key).await?;
                self.put_dead(previous, &keep).await?;
                *left -= 1;
            }
            if complete {
                self.delete(&Snapshot::key(generation)).await?;
                if self.counters.last_snapshot == generation {
                    self.counters.last_snapshot = previous;
                }
                *left -= 1;
            }
        }
        Ok(())
    }
}
