//! Immutable content: chunks named by their hash, stored once.
//!
//! Content up to `INLINE` bytes lives in the version record. Everything else
//! is cut into chunks; if there are several, nodes list them. Nodes are
//! chunks themselves and end where their entries' hashes say so, therefore
//! versions that differ in one place share nearly all chunks and nodes.
//!
//! Each chunk counts its references: from versions, nodes, and uploads.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use crate::chunker::{MAX_CHUNK, cut};
use crate::codec::{Dec, Enc};
use crate::error::{Error, Result};
use crate::inner::{Inner, ReadGuard};
use crate::io::{BLOCK_SIZE, BlockIo};
use crate::keys::{self, Key};
use crate::space::{Class, Extent, Geometry, Reservation};
use crate::tree::Tree;
use crate::txn::Txn;
use crate::types::ContentHash;

/// Largest content stored inside its version record.
pub(crate) const INLINE: usize = 2048;
/// A node ends after an entry whose hash starts with seven zero bits.
const NODE_MASK: u8 = 0x7f;
const NODE_MIN: usize = 16;
const NODE_MAX: usize = 512;
/// Nodes above nodes; 512^9 chunks are more than any device holds.
const MAX_LEVEL: u8 = 9;
/// Chunks an upload keeps in memory before it hands them to the store.
const CHECKPOINT: usize = 2048;
/// Hashes per upload record.
const UPLOAD_HASHES: usize = 1024;

/// Separates nodes from data: data that looks like a node has another hash.
const NODE_KEY: [u8; 32] = *b"synordel store: list of chunks 1";

pub(crate) fn chunk_hash(level: u8, data: &[u8]) -> ContentHash {
    ContentHash(
        *match level {
            0 => blake3::hash(data),
            _ => blake3::keyed_hash(&NODE_KEY, data),
        }
        .as_bytes(),
    )
}

/// Content of a version as recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Body {
    Inline(Vec<u8>),
    /// `level` 0: a single chunk.
    Tree {
        root: ContentHash,
        level: u8,
        size: u64,
    },
}

impl Body {
    pub fn size(&self) -> u64 {
        match self {
            Body::Inline(data) => data.len() as u64,
            Body::Tree { size, .. } => *size,
        }
    }

    pub fn encode(&self, e: &mut Enc) {
        match self {
            Body::Inline(data) => e.u8(0).bytes(data),
            Body::Tree { root, level, size } => e.u8(1).raw(&root.0).u8(*level).uint(*size),
        };
    }

    pub fn decode(d: &mut Dec) -> Result<Self> {
        Ok(match d.u8()? {
            0 => Body::Inline(d.bytes()?.to_vec()),
            1 => Body::Tree {
                root: ContentHash(d.array()?),
                level: d.u8()?,
                size: d.uint()?,
            },
            _ => return Err(Error::Corrupt),
        })
    }
}

/// What the tree knows about a chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub refs: u64,
    pub len: u32,
    /// Bytes of content below it; equals `len` for data.
    pub logical: u64,
    /// 0 = data, else node above chunks of `level - 1`.
    pub level: u8,
    /// Found unreadable; replaced as soon as the same content is stored again.
    pub damaged: bool,
    pub birth: u64,
    pub runs: Vec<Extent>,
}

impl Chunk {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        e.uint(self.refs)
            .uint(u64::from(self.len))
            .uint(self.logical)
            .u8(self.level)
            .u8(self.damaged as u8)
            .uint(self.birth)
            .uint(self.runs.len() as u64);
        for run in &self.runs {
            e.uint(run.start).uint(u64::from(run.blocks));
        }
        e.0
    }

    pub fn decode(raw: &[u8], geometry: &Geometry) -> Result<Self> {
        let mut d = Dec(raw);
        let mut chunk = Chunk {
            refs: d.uint()?,
            len: d.u32()?,
            logical: d.uint()?,
            level: d.u8()?,
            damaged: d.u8()? != 0,
            birth: d.uint()?,
            runs: Vec::new(),
        };
        for _ in 0..d.count()? {
            let run = Extent {
                start: d.uint()?,
                blocks: d.u32()?,
            };
            if !geometry.holds(run) {
                return Err(Error::Corrupt);
            }
            chunk.runs.push(run);
        }
        d.end()?;
        // Runs are inside a group, so the sum cannot overflow.
        let blocks: u64 = chunk.runs.iter().map(|r| u64::from(r.blocks)).sum();
        let fits = chunk.refs >> 60 == 0
            && chunk.logical >> 60 == 0
            && blocks == u64::from(chunk.len).div_ceil(BLOCK_SIZE as u64)
            && chunk.len as usize <= MAX_CHUNK
            && chunk.level <= MAX_LEVEL;
        if fits { Ok(chunk) } else { Err(Error::Corrupt) }
    }
}

/// Entry of a node: a chunk and the bytes of content below it.
type Child = (ContentHash, u64);

fn encode_node(level: u8, children: &[Child]) -> Vec<u8> {
    let mut e = Enc::default();
    e.u8(level).uint(children.len() as u64);
    for (hash, size) in children {
        e.raw(&hash.0).uint(*size);
    }
    e.0
}

pub(crate) fn decode_node(level: u8, raw: &[u8]) -> Result<Vec<Child>> {
    let mut d = Dec(raw);
    if d.u8()? != level {
        return Err(Error::Corrupt);
    }
    let mut children = Vec::new();
    for _ in 0..d.count()? {
        children.push((ContentHash(d.array()?), d.uint()?));
    }
    d.end()?;
    Ok(children)
}

// ---- reading ---------------------------------------------------------------

impl<B: BlockIo> Inner<B> {
    /// Reads and verifies a chunk from its place on the device.
    pub async fn read_chunk_at(&self, hash: &ContentHash, chunk: &Chunk) -> Result<Vec<u8>> {
        let blocks: usize = chunk.runs.iter().map(|r| r.blocks as usize).sum();
        let mut data = vec![0; blocks * BLOCK_SIZE];
        let mut at = 0;
        for run in &chunk.runs {
            let len = run.blocks as usize * BLOCK_SIZE;
            self.io.read(run.start, &mut data[at..at + len]).await?;
            at += len;
        }
        data.truncate(chunk.len as usize);
        if chunk_hash(chunk.level, &data) != *hash {
            return Err(Error::Corrupt);
        }
        Ok(data)
    }
}

impl<B: BlockIo> Tree<'_, B> {
    pub async fn chunk(&self, hash: &ContentHash) -> Result<Option<Chunk>> {
        match self.get(&keys::chunk(keys::CHUNK, hash)).await? {
            Some(raw) => Chunk::decode(&raw, &self.inner.space.borrow().geometry).map(Some),
            None => Ok(None),
        }
    }

    async fn chunk_data(&self, hash: &ContentHash, level: u8) -> Result<Rc<[u8]>> {
        if let Some(data) = self.inner.chunks.borrow_mut().get(hash) {
            return Ok(data);
        }
        let chunk = self.chunk(hash).await?.ok_or(Error::Corrupt)?;
        if chunk.level != level {
            return Err(Error::Corrupt);
        }
        let data: Rc<[u8]> = self.inner.read_chunk_at(hash, &chunk).await?.into();
        self.inner.chunks.borrow_mut().insert(*hash, data.clone());
        Ok(data)
    }

    /// Copies content from `offset` on into `out`; returns the bytes copied,
    /// less than asked for only at the end.
    pub async fn read_body(&self, body: &Body, offset: u64, out: &mut [u8]) -> Result<usize> {
        let left = body.size().saturating_sub(offset).min(out.len() as u64) as usize;
        let out = &mut out[..left];
        let (root, level) = match body {
            Body::Inline(data) => {
                if left > 0 {
                    out.copy_from_slice(&data[offset as usize..][..left]);
                }
                return Ok(left);
            }
            Body::Tree { root, level, .. } => (*root, *level),
        };
        let mut done = 0;
        while done < left {
            // From the root down to the chunk; nodes come from the cache.
            let mut at = offset + done as u64;
            let mut hash = root;
            for level in (1..=level).rev() {
                let node = decode_node(level, &self.chunk_data(&hash, level).await?)?;
                let mut children = node.into_iter();
                hash = loop {
                    let (child, size) = children.next().ok_or(Error::Corrupt)?;
                    if at < size {
                        break child;
                    }
                    at -= size;
                };
            }
            let data = self.chunk_data(&hash, 0).await?;
            let part = data.get(at as usize..).unwrap_or(&[]);
            let n = part.len().min(left - done);
            if n == 0 {
                return Err(Error::Corrupt);
            }
            out[done..done + n].copy_from_slice(&part[..n]);
            done += n;
        }
        Ok(left)
    }
}

// ---- writing ---------------------------------------------------------------

/// A chunk of an upload.
enum Staged<B: BlockIo> {
    /// Written to reserved blocks.
    Fresh {
        blocks: Reservation<B>,
        len: u32,
        logical: u64,
        level: u8,
        children: Vec<ContentHash>,
    },
    /// Was in the store already; the guard keeps its blocks readable even if
    /// the last reference goes away before the upload is committed.
    Known(Chunk),
}

/// Chunks written ahead of the transaction that will refer to them. Dropping
/// it gives the blocks back.
pub(crate) struct Staging<B: BlockIo> {
    inner: Rc<Inner<B>>,
    guard: Option<ReadGuard<B>>,
    chunks: BTreeMap<ContentHash, Staged<B>>,
    /// Among them those the store has, but cannot read any more.
    damaged: Vec<ContentHash>,
    /// Number under which earlier parts are recorded in the store.
    upload: Option<u64>,
    records: u32,
}

impl<B: BlockIo> Drop for Staging<B> {
    fn drop(&mut self) {
        if let Some(upload) = self.upload {
            // The garbage collection may release the recorded parts now.
            self.inner.uploads.borrow_mut().remove(&upload);
        }
    }
}

impl<B: BlockIo> Staging<B> {
    fn new(inner: &Rc<Inner<B>>) -> Self {
        Staging {
            inner: inner.clone(),
            guard: None,
            chunks: BTreeMap::new(),
            damaged: Vec::new(),
            upload: None,
            records: 0,
        }
    }

    /// After a commit: the blocks in `txn` belong to the store now.
    pub fn consumed(&mut self, txn: &Txn<B>) {
        for chunk in self.chunks.values_mut() {
            if let Staged::Fresh { blocks, .. } = chunk {
                blocks.consume(&txn.taken);
            }
        }
    }

    async fn store(
        &mut self,
        level: u8,
        data: &[u8],
        logical: u64,
        children: Vec<ContentHash>,
    ) -> Result<ContentHash> {
        let hash = chunk_hash(level, data);
        if self.chunks.contains_key(&hash) {
            return Ok(hash);
        }
        let state = self.inner.state.get();
        // Lookup and use of the result must see the same generation.
        let guard = self.inner.guard(state.generation);
        let tree = Tree {
            inner: &self.inner,
            root: state.root,
            dirty: None,
        };
        if let Some(chunk) = tree.chunk(&hash).await? {
            if chunk.damaged {
                self.damaged.push(hash);
            } else {
                self.chunks.insert(hash, Staged::Known(chunk));
                // The oldest generation something was found in protects all.
                self.guard.get_or_insert(guard);
                return Ok(hash);
            }
        }
        drop(guard);
        let want = data.len().div_ceil(BLOCK_SIZE) as u32;
        let blocks = loop {
            match self.inner.reserve(want, Class::Data, false, false).await {
                Err(Error::NoSpace) if self.inner.reclaim().await? => {}
                result => break result?,
            }
        };
        write_blocks(&self.inner, &blocks.runs, data).await?;
        self.chunks.insert(
            hash,
            Staged::Fresh {
                blocks,
                len: data.len() as u32,
                logical,
                level,
                children,
            },
        );
        Ok(hash)
    }
}

/// Writes `data` to `runs`, padding the last block with zeros.
async fn write_blocks<B: BlockIo>(inner: &Inner<B>, runs: &[Extent], data: &[u8]) -> Result<()> {
    let mut rest = data;
    for run in runs {
        let len = run.blocks as usize * BLOCK_SIZE;
        if rest.len() >= len {
            inner.io.write(run.start, &rest[..len]).await?;
            rest = &rest[len..];
        } else {
            let mut padded = vec![0; len];
            padded[..rest.len()].copy_from_slice(rest);
            inner.io.write(run.start, &padded).await?;
            rest = &[];
        }
    }
    Ok(())
}

/// Content on its way into the store. Data can be written in pieces of any
/// size; memory use does not depend on the total. Nothing is visible until
/// the result of `finish` is used in a transaction.
pub struct ContentWriter<B: BlockIo> {
    staging: Staging<B>,
    buffer: Vec<u8>,
    /// Unfinished node per level; `true` = recorded by a checkpoint.
    levels: Vec<Vec<(Child, bool)>>,
    size: u64,
}

/// Content that is written but not yet part of a version.
pub struct StagedContent<B: BlockIo> {
    pub(crate) body: Body,
    pub(crate) staging: Staging<B>,
}

impl<B: BlockIo> StagedContent<B> {
    pub fn size(&self) -> u64 {
        self.body.size()
    }

    pub(crate) fn store(&self) -> &Rc<Inner<B>> {
        &self.staging.inner
    }
}

impl<B: BlockIo> ContentWriter<B> {
    pub(crate) fn new(inner: &Rc<Inner<B>>) -> Self {
        ContentWriter {
            staging: Staging::new(inner),
            buffer: Vec::new(),
            levels: Vec::new(),
            size: 0,
        }
    }

    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        for part in data.chunks(MAX_CHUNK) {
            self.buffer.extend_from_slice(part);
            self.size += part.len() as u64;
            let mut start = 0;
            while self.buffer.len() - start >= MAX_CHUNK {
                start += self.add_chunk(start).await?;
            }
            self.buffer.drain(..start);
        }
        Ok(())
    }

    /// Stores the next chunk from `start` on and returns its length.
    async fn add_chunk(&mut self, start: usize) -> Result<usize> {
        let rest = &self.buffer[start..];
        let len = cut(rest);
        let hash = self
            .staging
            .store(0, &rest[..len], len as u64, Vec::new())
            .await?;
        self.add_child(0, (hash, len as u64)).await?;
        if self.staging.chunks.len() >= CHECKPOINT {
            self.checkpoint().await?;
        }
        Ok(len)
    }

    async fn add_child(&mut self, level: usize, child: Child) -> Result<()> {
        let mut next = Some((level, child));
        while let Some((level, child)) = next.take() {
            if self.levels.len() <= level {
                self.levels.push(Vec::new());
            }
            let list = &mut self.levels[level];
            list.push((child, false));
            let ends = child.0.0[0] & NODE_MASK == 0 && list.len() >= NODE_MIN;
            if ends || list.len() == NODE_MAX {
                next = Some((level + 1, self.close_node(level).await?));
            }
        }
        Ok(())
    }

    async fn close_node(&mut self, level: usize) -> Result<Child> {
        let above = level as u8 + 1;
        if above > MAX_LEVEL {
            return Err(Error::Invalid);
        }
        let children: Vec<Child> = self.levels[level].iter().map(|(c, _)| *c).collect();
        let size = children.iter().map(|(_, size)| size).sum();
        let hash = self
            .staging
            .store(
                above,
                &encode_node(above, &children),
                size,
                children.iter().map(|(hash, _)| *hash).collect(),
            )
            .await?;
        self.levels[level].clear();
        Ok((hash, size))
    }

    /// Hands all chunks so far to the store, counted as references of this
    /// upload, so that memory stays bounded. After a crash the garbage
    /// collection finds the record and releases them.
    async fn checkpoint(&mut self) -> Result<()> {
        let mut txn = self.staging.inner.write(false).await?;
        let upload = *self.staging.upload.get_or_insert_with(|| {
            txn.counters.next_upload += 1;
            txn.counters.next_upload
        });
        self.staging.inner.uploads.borrow_mut().insert(upload);
        // Chunks below finished nodes are counted by those nodes.
        let mut held = Vec::new();
        for ((hash, _), recorded) in self.levels.iter().flatten() {
            if !recorded {
                txn.chunk_ref(*hash, Some(&self.staging)).await?;
                held.extend_from_slice(&hash.0);
            }
        }
        txn.heal(&self.staging).await?;
        for part in held.chunks(32 * UPLOAD_HASHES) {
            let key = Key::new(keys::UPLOAD).u64(upload).u32(self.staging.records);
            self.staging.records += 1;
            txn.put_long(&key.done(), part).await?;
        }
        txn.commit().await?;
        self.staging.consumed(&txn);
        self.staging.chunks.clear();
        self.staging.damaged.clear();
        self.staging.guard = None;
        for (_, recorded) in self.levels.iter_mut().flatten() {
            *recorded = true;
        }
        Ok(())
    }

    /// Completes the content.
    pub async fn finish(mut self) -> Result<StagedContent<B>> {
        let small = self.size <= INLINE as u64;
        let body = if small {
            Body::Inline(core::mem::take(&mut self.buffer))
        } else {
            let mut start = 0;
            while start < self.buffer.len() {
                start += self.add_chunk(start).await?;
            }
            self.buffer = Vec::new();
            let mut level = 0;
            let (root, _) = loop {
                let last = level + 1 == self.levels.len();
                match self.levels[level][..] {
                    [(only, _)] if last => break only,
                    [] => {}
                    _ => {
                        let node = self.close_node(level).await?;
                        self.add_child(level + 1, node).await?;
                    }
                }
                level += 1;
            };
            Body::Tree {
                root,
                level: level as u8,
                size: self.size,
            }
        };
        Ok(StagedContent {
            body,
            staging: self.staging,
        })
    }
}

// ---- reference counting ----------------------------------------------------

impl<B: BlockIo> Txn<B> {
    async fn put_chunk(&mut self, hash: &ContentHash, chunk: &Chunk) -> Result<()> {
        self.put(&keys::chunk(keys::CHUNK, hash), &chunk.encode())
            .await
    }

    /// Adds a reference to a chunk, taking it from `staging` if the store
    /// does not have it. Goes below a node only where the node is new.
    pub async fn chunk_ref(
        &mut self,
        hash: ContentHash,
        staging: Option<&Staging<B>>,
    ) -> Result<()> {
        let staged = |hash: &ContentHash| staging.and_then(|s| s.chunks.get(hash));
        let mut todo = vec![hash];
        while let Some(hash) = todo.pop() {
            if let Some(mut chunk) = self.tree().chunk(&hash).await? {
                if chunk.refs == 0 {
                    self.delete(&keys::chunk(keys::ORPHAN, &hash)).await?;
                } else {
                    self.counters.saved = self.counters.saved.saturating_add(chunk.logical);
                }
                chunk.refs += 1;
                self.put_chunk(&hash, &chunk).await?;
                continue;
            }
            let chunk = match staged(&hash).ok_or(Error::Corrupt)? {
                Staged::Fresh {
                    blocks,
                    len,
                    logical,
                    level,
                    children,
                } => {
                    todo.extend_from_slice(children);
                    self.taken.extend(blocks.runs.iter().copied());
                    Chunk {
                        refs: 1,
                        len: *len,
                        logical: *logical,
                        level: *level,
                        damaged: false,
                        birth: self.generation,
                        runs: blocks.runs.clone(),
                    }
                }
                Staged::Known(old) => {
                    // Its last reference vanished since; the old blocks are
                    // still there, but no longer ours.
                    let data = self.inner.read_chunk_at(&hash, old).await?;
                    if old.level > 0 {
                        let node = decode_node(old.level, &data)?;
                        todo.extend(node.iter().map(|(hash, _)| *hash));
                    }
                    self.write_chunk(old, &data, false).await?
                }
            };
            self.counters.chunks += 1;
            self.put_chunk(&hash, &chunk).await?;
        }
        Ok(())
    }

    /// Puts intact copies from `staging` in place of damaged chunks. They may
    /// lie anywhere below nodes that are intact and need no other change.
    pub async fn heal(&mut self, staging: &Staging<B>) -> Result<()> {
        for hash in &staging.damaged {
            let Some(Staged::Fresh { blocks, .. }) = staging.chunks.get(hash) else {
                continue;
            };
            let Some(mut chunk) = self.tree().chunk(hash).await? else {
                continue;
            };
            if !chunk.damaged {
                continue;
            }
            for run in &chunk.runs {
                self.free(*run, chunk.birth);
            }
            self.taken.extend(blocks.runs.iter().copied());
            chunk.runs = blocks.runs.clone();
            chunk.birth = self.generation;
            chunk.damaged = false;
            self.put_chunk(hash, &chunk).await?;
        }
        Ok(())
    }

    /// Writes a chunk to new blocks; `old` provides everything but the place.
    pub async fn write_chunk(
        &mut self,
        old: &Chunk,
        data: &[u8],
        contiguous: bool,
    ) -> Result<Chunk> {
        let want = data.len().div_ceil(BLOCK_SIZE) as u32;
        let blocks = self
            .inner
            .reserve(want, Class::Data, self.privileged, contiguous)
            .await?;
        write_blocks(&self.inner, &blocks.runs, data).await?;
        let runs = blocks.runs.clone();
        self.taken.extend(runs.iter().copied());
        self.own.push(blocks);
        Ok(Chunk {
            refs: 1,
            birth: self.generation,
            damaged: false,
            runs,
            ..*old
        })
    }

    /// Drops a reference. Data without references is freed at once; a node
    /// is queued, because its children may be many.
    pub async fn chunk_unref(&mut self, hash: &ContentHash) -> Result<()> {
        let mut chunk = self.tree().chunk(hash).await?.ok_or(Error::Corrupt)?;
        chunk.refs = chunk.refs.checked_sub(1).ok_or(Error::Corrupt)?;
        if chunk.refs > 0 {
            self.counters.saved = self.counters.saved.saturating_sub(chunk.logical);
            return self.put_chunk(hash, &chunk).await;
        }
        if chunk.level > 0 {
            self.put(&keys::chunk(keys::ORPHAN, hash), &[]).await?;
            return self.put_chunk(hash, &chunk).await;
        }
        self.remove_chunk(hash, &chunk).await
    }

    async fn remove_chunk(&mut self, hash: &ContentHash, chunk: &Chunk) -> Result<()> {
        for run in &chunk.runs {
            self.free(*run, chunk.birth);
        }
        self.counters.chunks = self.counters.chunks.saturating_sub(1);
        self.delete(&keys::chunk(keys::CHUNK, hash)).await?;
        Ok(())
    }

    /// Removes a queued node and its references. Returns the work done.
    pub async fn remove_orphan(&mut self, hash: &ContentHash) -> Result<usize> {
        self.delete(&keys::chunk(keys::ORPHAN, hash)).await?;
        let chunk = self.tree().chunk(hash).await?.ok_or(Error::Corrupt)?;
        let children = match self.inner.read_chunk_at(hash, &chunk).await {
            Ok(data) => decode_node(chunk.level, &data)?,
            // The list is lost: its children stay counted and occupy space,
            // but everything else can go on.
            Err(Error::Corrupt) => Vec::new(),
            Err(e) => return Err(e),
        };
        for (child, _) in &children {
            self.chunk_unref(child).await?;
        }
        self.remove_chunk(hash, &chunk).await?;
        Ok(children.len() + 1)
    }

    pub async fn body_ref(&mut self, body: &Body, staging: Option<&Staging<B>>) -> Result<()> {
        if let Body::Tree { root, .. } = body {
            self.chunk_ref(*root, staging).await?;
        }
        match staging {
            Some(staging) => self.heal(staging).await,
            None => Ok(()),
        }
    }

    pub async fn body_unref(&mut self, body: &Body) -> Result<()> {
        match body {
            Body::Tree { root, .. } => self.chunk_unref(root).await,
            Body::Inline(_) => Ok(()),
        }
    }
}
