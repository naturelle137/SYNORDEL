//! The public interface.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::content::{Body, ContentWriter, StagedContent};
use crate::error::{Error, Result};
use crate::gc::Progress;
use crate::inner::{Condition, DeviceInfo, FormatOptions, Inner, Options, ReadGuard};
use crate::io::{BLOCK_SIZE, BlockIo, Environment};
use crate::ops::{
    NewObject, check, check_branch, check_cause, check_kind, check_name, check_properties,
    check_property, check_relation,
};
use crate::page::Ptr;
use crate::tree::Tree;
use crate::txn::Txn;
use crate::types::*;
use crate::verify::{CheckReport, Verification};

/// A mounted store. Clones share it. All operations may run concurrently on
/// one executor: readers work on the generation that was current when they
/// started and never wait; changes queue.
pub struct Store<B: BlockIo> {
    inner: Rc<Inner<B>>,
}

impl<B: BlockIo> Clone for Store<B> {
    fn clone(&self) -> Self {
        Store {
            inner: self.inner.clone(),
        }
    }
}

/// Content of a new version: bytes, or the result of a `ContentWriter`.
pub enum Content<B: BlockIo> {
    Bytes(Vec<u8>),
    Staged(StagedContent<B>),
}

impl<B: BlockIo> From<Vec<u8>> for Content<B> {
    fn from(data: Vec<u8>) -> Self {
        Content::Bytes(data)
    }
}
impl<B: BlockIo> From<&[u8]> for Content<B> {
    fn from(data: &[u8]) -> Self {
        Content::Bytes(data.to_vec())
    }
}
impl<B: BlockIo> From<&str> for Content<B> {
    fn from(data: &str) -> Self {
        Content::Bytes(data.into())
    }
}
impl<B: BlockIo> From<StagedContent<B>> for Content<B> {
    fn from(data: StagedContent<B>) -> Self {
        Content::Staged(data)
    }
}

impl<B: BlockIo> Store<B> {
    // ---- life cycle --------------------------------------------------------

    /// Creates an empty store on the whole device. Destroys what was there.
    pub async fn format(io: &B, env: &dyn Environment, options: FormatOptions) -> Result<()> {
        Inner::format(io, env, options).await
    }

    /// Opens a store at its last committed generation. Nothing is written
    /// and nothing scanned; there is no difference between a clean and an
    /// unclean stop, and no unmount.
    pub async fn mount(io: B, env: Box<dyn Environment>, options: Options) -> Result<Self> {
        Ok(Store {
            inner: Inner::mount(io, env, options).await?,
        })
    }

    pub fn device(&self) -> DeviceInfo {
        let state = self.inner.state.get();
        DeviceInfo {
            uuid: self.inner.uuid,
            label: self.inner.label.clone(),
            capacity: self.inner.space.borrow().geometry.capacity,
            generation: state.generation,
            time: state.time,
        }
    }

    /// What mounting found out about the device.
    pub fn condition(&self) -> Condition {
        self.inner.condition
    }

    /// The block device below.
    pub fn io(&self) -> &B {
        &self.inner.io
    }

    pub fn stats(&self) -> Stats {
        let state = self.inner.state.get();
        let space = self.inner.space.borrow();
        let capacity = space.geometry.capacity;
        Stats {
            objects: state.counters.objects,
            versions: state.counters.versions,
            chunks: state.counters.chunks,
            capacity: capacity * BLOCK_SIZE as u64,
            used: (capacity - space.free()) * BLOCK_SIZE as u64,
            deduplicated: state.counters.saved,
            generation: state.generation,
        }
    }

    // ---- reading -----------------------------------------------------------

    /// The current generation, fixed for as long as the view exists.
    pub fn view(&self) -> View<B> {
        let state = self.inner.state.get();
        View {
            guard: self.inner.guard(state.generation),
            root: state.root,
        }
    }

    /// The state a snapshot preserves.
    pub async fn at(&self, generation: u64) -> Result<View<B>> {
        let now = self.view();
        let snapshot = now.tree().snapshot(generation).await?;
        Ok(View {
            guard: self.inner.guard(generation),
            root: snapshot.root,
        })
    }

    pub async fn info(&self, id: ObjectId) -> Result<ObjectInfo> {
        self.view().info(id).await
    }
    pub async fn query(&self, query: &Query) -> Result<Vec<ObjectInfo>> {
        self.view().query(query).await
    }
    pub async fn relations(&self, id: ObjectId) -> Result<Vec<Relation>> {
        self.view().relations(id).await
    }
    pub async fn history(&self, id: ObjectId, limit: usize) -> Result<Vec<VersionInfo>> {
        self.view().history(id, limit).await
    }
    pub async fn versions(&self, id: ObjectId) -> Result<Vec<VersionInfo>> {
        self.view().versions(id).await
    }
    pub async fn branches(&self, id: ObjectId) -> Result<Vec<(String, VersionId)>> {
        self.view().branches(id).await
    }
    /// Content of a version, the head if `None`, for reading in pieces.
    pub async fn open(&self, id: ObjectId, version: Option<VersionId>) -> Result<Reader<B>> {
        self.view().open(id, version).await
    }
    /// The whole content; for objects known to be small enough.
    pub async fn read(&self, id: ObjectId, version: Option<VersionId>) -> Result<Vec<u8>> {
        self.view().read(id, version).await
    }

    // ---- writing -----------------------------------------------------------

    /// Starts new content of any size. Nothing is visible before it is used
    /// in a transaction; dropping it leaves no trace.
    pub fn writer(&self) -> ContentWriter<B> {
        ContentWriter::new(&self.inner)
    }

    /// Collects changes that take effect together. Other tasks are not
    /// blocked until `commit`.
    pub fn begin(&self, cause: Cause) -> Transaction<B> {
        Transaction {
            store: self.clone(),
            cause,
            ops: Vec::new(),
        }
    }

    pub async fn create(
        &self,
        kind: &str,
        name: &str,
        content: impl Into<Content<B>>,
        properties: Vec<Property>,
        cause: Cause,
    ) -> Result<Committed<ObjectInfo>> {
        let mut tx = self.begin(cause);
        let id = tx.create(kind, name, content, properties).await?;
        let done = tx.apply().await?;
        self.with_object(done, id).await
    }

    /// Commits a new version. `Conflict` if `base` is not the head.
    pub async fn commit(
        &self,
        id: ObjectId,
        base: VersionId,
        content: impl Into<Content<B>>,
        cause: Cause,
    ) -> Result<Committed<VersionInfo>> {
        let mut tx = self.begin(cause);
        tx.commit_object(id, base, content).await?;
        tx.apply().await?.version()
    }

    /// Commits the content of an old version as the new head.
    pub async fn restore(
        &self,
        id: ObjectId,
        version: VersionId,
        cause: Cause,
    ) -> Result<Committed<VersionInfo>> {
        let mut tx = self.begin(cause);
        tx.restore(id, version)?;
        tx.apply().await?.version()
    }

    pub async fn rename(&self, id: ObjectId, name: &str, cause: Cause) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.rename(id, name)?;
        tx.commit().await
    }

    /// `Value::None` removes the property.
    pub async fn set_property(
        &self,
        id: ObjectId,
        property: Property,
        cause: Cause,
    ) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.set_property(id, property)?;
        tx.commit().await
    }

    pub async fn relate(&self, relation: Relation, cause: Cause) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.relate(relation)?;
        tx.commit().await
    }

    pub async fn unrelate(
        &self,
        source: ObjectId,
        target: ObjectId,
        kind: &str,
        cause: Cause,
    ) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.unrelate(source, target, kind)?;
        tx.commit().await
    }

    pub async fn set_recovery(
        &self,
        id: ObjectId,
        recovery: bool,
        cause: Cause,
    ) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.set_recovery(id, recovery)?;
        tx.commit().await
    }

    /// Starts a branch at a version and makes it current.
    pub async fn branch(
        &self,
        id: ObjectId,
        name: &str,
        version: VersionId,
        cause: Cause,
    ) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.branch(id, name, version)?;
        tx.commit().await
    }

    pub async fn switch_branch(&self, id: ObjectId, name: &str, cause: Cause) -> Result<Committed> {
        let mut tx = self.begin(cause);
        tx.switch_branch(id, name)?;
        tx.commit().await
    }

    /// Reverts a transaction by a new one. `NotFound` for an unknown, used
    /// or outdated token; `Conflict`, without any effect, if something it
    /// changed was changed again.
    pub async fn undo(&self, token: u64, cause: Cause) -> Result<Committed> {
        check_cause(&cause)?;
        loop {
            let mut txn = self.inner.write(false).await?;
            let result = match txn.revert(token, &cause).await {
                Ok(()) => finish(&mut txn).await,
                Err(e) => Err(e),
            };
            drop(txn);
            match result {
                Err(Error::NoSpace) if self.inner.reclaim().await? => {}
                result => return result,
            }
        }
    }

    /// Erases an object in Recovery for good; `Denied` for others. Snapshots
    /// taken before keep it until they are deleted.
    pub async fn erase(&self, id: ObjectId) -> Result<Committed> {
        let mut txn = self.inner.write(true).await?;
        txn.erase(id).await?;
        let done = finish(&mut txn).await?;
        drop(txn);
        // Small objects are gone completely right away. The erasure itself is
        // durable; if this fails, a later step does it.
        let _ = self.inner.gc_step(256).await;
        Ok(done)
    }

    // ---- snapshots ---------------------------------------------------------

    /// Preserves the current state of the whole store under a name. Returns
    /// the generation that identifies it.
    pub async fn snapshot(&self, name: &str) -> Result<Committed<u64>> {
        check(name.len() <= MAX_SNAPSHOT_NAME)?;
        let mut txn = self.inner.write(false).await?;
        let snapshot = txn.take_snapshot(name).await?;
        Ok(finish(&mut txn).await?.with(snapshot))
    }

    /// Oldest first.
    pub async fn snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let all = self.view().tree().snapshots().await?;
        Ok(all
            .into_iter()
            .filter(|(_, s)| !s.deleted)
            .map(|(generation, s)| SnapshotInfo {
                generation,
                name: s.name,
                time: s.time,
            })
            .collect())
    }

    /// Its space comes back with the following `gc_step`s.
    pub async fn delete_snapshot(&self, generation: u64) -> Result<Committed> {
        let mut txn = self.inner.write(true).await?;
        txn.delete_snapshot(generation).await?;
        finish(&mut txn).await
    }

    // ---- maintenance -------------------------------------------------------

    /// Removes up to about `budget` records that wait for it, in one
    /// transaction. Call it when idle, while `more` is set.
    pub async fn gc_step(&self, budget: usize) -> Result<Progress> {
        self.inner.gc_step(budget).await
    }

    /// Moves up to `budget` fragmented chunks to contiguous space.
    pub async fn compact_step(&self, budget: usize) -> Result<Progress> {
        self.inner.compact_step(budget).await
    }

    /// Reads and checks about `blocks` blocks from the device.
    pub async fn verify_step(&self, v: &mut Verification, blocks: u64) -> Result<()> {
        self.inner.verify_step(v, blocks).await
    }

    /// Reads and checks everything.
    pub async fn verify(&self) -> Result<Verification> {
        let mut v = Verification::default();
        while !v.finished {
            self.verify_step(&mut v, 4096).await?;
        }
        Ok(v)
    }

    /// Proves that all structures agree. Blocks changes and needs memory in
    /// proportion to the store: for tools and tests.
    pub async fn check(&self) -> Result<CheckReport> {
        self.inner.check().await
    }

    async fn with_object(&self, done: Applied, id: ObjectId) -> Result<Committed<ObjectInfo>> {
        let info = done.objects.into_iter().find(|o| o.id == id);
        Ok(done.committed.with(info.ok_or(Error::Corrupt)?))
    }
}

impl Committed {
    fn with<T>(self, value: T) -> Committed<T> {
        Committed {
            value,
            generation: self.generation,
            undo: self.undo,
            changed: self.changed,
        }
    }
}

async fn finish<B: BlockIo>(txn: &mut Txn<B>) -> Result<Committed> {
    let undo = txn.store_undo().await?;
    let generation = txn.commit().await?;
    Ok(Committed {
        value: (),
        generation,
        undo,
        changed: txn.changed.iter().copied().collect(),
    })
}

// ---- views -----------------------------------------------------------------

/// A consistent, unchanging state of the store. Blocks freed after it was
/// taken are not reused while it exists, so do not keep it longer than needed.
pub struct View<B: BlockIo> {
    guard: ReadGuard<B>,
    root: Ptr,
}

impl<B: BlockIo> View<B> {
    fn tree(&self) -> Tree<'_, B> {
        Tree {
            inner: &self.guard.inner,
            root: self.root,
            dirty: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.guard.generation
    }

    pub async fn info(&self, id: ObjectId) -> Result<ObjectInfo> {
        Ok(self.tree().object(&id).await?.info(id))
    }

    pub async fn query(&self, query: &Query) -> Result<Vec<ObjectInfo>> {
        self.tree().query(query).await
    }

    /// Relations from and to the object.
    pub async fn relations(&self, id: ObjectId) -> Result<Vec<Relation>> {
        self.tree().relations(&id).await
    }

    /// Up to `limit` versions that led to the head, newest first.
    pub async fn history(&self, id: ObjectId, limit: usize) -> Result<Vec<VersionInfo>> {
        self.tree().history(&id, limit).await
    }

    /// Versions on all branches, newest first.
    pub async fn versions(&self, id: ObjectId) -> Result<Vec<VersionInfo>> {
        self.tree().versions(&id).await
    }

    /// Names and heads of all branches.
    pub async fn branches(&self, id: ObjectId) -> Result<Vec<(String, VersionId)>> {
        self.tree().branches(&id).await
    }

    pub async fn open(&self, id: ObjectId, version: Option<VersionId>) -> Result<Reader<B>> {
        let version = match version {
            Some(version) => version,
            None => self.tree().object(&id).await?.head,
        };
        // An erased object's versions may still wait for their removal.
        if !self.tree().object_exists(&id).await? {
            return Err(Error::NotFound);
        }
        Ok(Reader {
            body: self.tree().version(&id, &version).await?.body,
            version,
            view: View {
                guard: self.guard.clone(),
                root: self.root,
            },
        })
    }

    pub async fn read(&self, id: ObjectId, version: Option<VersionId>) -> Result<Vec<u8>> {
        let reader = self.open(id, version).await?;
        let size = usize::try_from(reader.size()).map_err(|_| Error::TooLarge)?;
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(|_| Error::TooLarge)?;
        data.resize(size, 0);
        reader.read_at(0, &mut data).await?;
        Ok(data)
    }
}

/// Content of one version. Stays readable whatever happens to the object.
pub struct Reader<B: BlockIo> {
    view: View<B>,
    body: Body,
    version: VersionId,
}

impl<B: BlockIo> Reader<B> {
    pub fn size(&self) -> u64 {
        self.body.size()
    }

    pub fn version(&self) -> VersionId {
        self.version
    }

    /// Fills `out` from `offset` on; returns the bytes read, fewer than asked
    /// for only at the end. Every chunk is verified.
    pub async fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.view.tree().read_body(&self.body, offset, out).await
    }
}

// ---- transactions ----------------------------------------------------------

enum Op<B: BlockIo> {
    Create(NewObject, StagedContent<B>),
    Commit {
        id: ObjectId,
        base: VersionId,
        merged: Vec<VersionId>,
        content: StagedContent<B>,
    },
    Restore(ObjectId, VersionId),
    Rename(ObjectId, String),
    SetProperty(ObjectId, Property),
    Relate(Relation),
    Unrelate(ObjectId, ObjectId, String),
    SetRecovery(ObjectId, bool),
    Branch(ObjectId, String, VersionId),
    Switch(ObjectId, String),
    SetTime(ObjectId, i64),
}

/// Changes that become visible and durable together or not at all. Arguments
/// are checked when a change is added, the state of the store at `commit`.
/// Dropping it discards everything.
pub struct Transaction<B: BlockIo> {
    store: Store<B>,
    cause: Cause,
    ops: Vec<Op<B>>,
}

struct Applied {
    committed: Committed,
    objects: Vec<ObjectInfo>,
    versions: Vec<VersionInfo>,
}

impl Applied {
    fn version(self) -> Result<Committed<VersionInfo>> {
        let version = self.versions.into_iter().next_back();
        Ok(self.committed.with(version.ok_or(Error::Corrupt)?))
    }
}

impl<B: BlockIo> Transaction<B> {
    async fn stage(&self, content: Content<B>) -> Result<StagedContent<B>> {
        match content {
            Content::Staged(staged) if Rc::ptr_eq(staged.store(), &self.store.inner) => Ok(staged),
            Content::Staged(_) => Err(Error::Invalid),
            Content::Bytes(data) => {
                let mut writer = self.store.writer();
                writer.write(&data).await?;
                writer.finish().await
            }
        }
    }

    /// The identity is final; the object exists after `commit`.
    pub async fn create(
        &mut self,
        kind: &str,
        name: &str,
        content: impl Into<Content<B>>,
        properties: Vec<Property>,
    ) -> Result<ObjectId> {
        check_kind(kind)?;
        check_name(name)?;
        check_properties(&properties)?;
        let content = self.stage(content.into()).await?;
        let mut id = [0; 16];
        self.store.inner.env.random(&mut id);
        let id = ObjectId(id);
        let new = NewObject {
            id,
            kind: kind.into(),
            name: name.into(),
            // `None` means absent.
            properties: properties
                .into_iter()
                .filter(|p| p.value != Value::None)
                .collect(),
        };
        self.ops.push(Op::Create(new, content));
        Ok(id)
    }

    pub async fn commit_object(
        &mut self,
        id: ObjectId,
        base: VersionId,
        content: impl Into<Content<B>>,
    ) -> Result<()> {
        self.merge(id, base, Vec::new(), content).await
    }

    /// Like `commit_object`, with further versions as parents.
    pub async fn merge(
        &mut self,
        id: ObjectId,
        base: VersionId,
        merged: Vec<VersionId>,
        content: impl Into<Content<B>>,
    ) -> Result<()> {
        check(merged.len() <= 64)?;
        let content = self.stage(content.into()).await?;
        self.ops.push(Op::Commit {
            id,
            base,
            merged,
            content,
        });
        Ok(())
    }

    pub fn restore(&mut self, id: ObjectId, version: VersionId) -> Result<()> {
        self.ops.push(Op::Restore(id, version));
        Ok(())
    }

    pub fn rename(&mut self, id: ObjectId, name: &str) -> Result<()> {
        check_name(name)?;
        self.ops.push(Op::Rename(id, name.into()));
        Ok(())
    }

    pub fn set_property(&mut self, id: ObjectId, property: Property) -> Result<()> {
        check_property(&property)?;
        self.ops.push(Op::SetProperty(id, property));
        Ok(())
    }

    pub fn relate(&mut self, relation: Relation) -> Result<()> {
        check_relation(&relation)?;
        self.ops.push(Op::Relate(relation));
        Ok(())
    }

    pub fn unrelate(&mut self, source: ObjectId, target: ObjectId, kind: &str) -> Result<()> {
        check(kind.len() <= MAX_RELATION_KIND)?;
        self.ops.push(Op::Unrelate(source, target, kind.into()));
        Ok(())
    }

    /// Makes `time` the time of creation and of the last change. Not undone.
    pub fn set_time(&mut self, id: ObjectId, time: i64) -> Result<()> {
        self.ops.push(Op::SetTime(id, time));
        Ok(())
    }

    pub fn set_recovery(&mut self, id: ObjectId, recovery: bool) -> Result<()> {
        self.ops.push(Op::SetRecovery(id, recovery));
        Ok(())
    }

    pub fn branch(&mut self, id: ObjectId, name: &str, version: VersionId) -> Result<()> {
        check_branch(name)?;
        self.ops.push(Op::Branch(id, name.into(), version));
        Ok(())
    }

    pub fn switch_branch(&mut self, id: ObjectId, name: &str) -> Result<()> {
        check_branch(name)?;
        self.ops.push(Op::Switch(id, name.into()));
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Applies everything atomically. On an error nothing has changed.
    pub async fn commit(self) -> Result<Committed> {
        Ok(self.apply().await?.committed)
    }

    async fn apply(mut self) -> Result<Applied> {
        check_cause(&self.cause)?;
        // Moving things to Recovery must work on a full store.
        let shrinks = |op: &Op<B>| matches!(op, Op::SetRecovery(_, true) | Op::Unrelate(..));
        let privileged = !self.ops.is_empty() && self.ops.iter().all(shrinks);
        let inner = self.store.inner.clone();
        loop {
            let mut txn = inner.write(privileged).await?;
            match self.run(&mut txn).await {
                Ok(applied) => {
                    for op in &mut self.ops {
                        if let Op::Create(_, content) | Op::Commit { content, .. } = op {
                            content.staging.consumed(&txn);
                        }
                    }
                    return Ok(applied);
                }
                Err(Error::NoSpace) => {
                    drop(txn);
                    if !inner.reclaim().await? {
                        return Err(Error::NoSpace);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn run(&self, txn: &mut Txn<B>) -> Result<Applied> {
        let cause = &self.cause;
        let mut objects = Vec::new();
        let mut versions = Vec::new();
        for op in &self.ops {
            let version = match op {
                Op::Create(new, content) => {
                    txn.create(new, &content.body, Some(&content.staging), cause)
                        .await?;
                    objects.push(new.id);
                    None
                }
                Op::Commit {
                    id,
                    base,
                    merged,
                    content,
                } => {
                    let staging = Some(&content.staging);
                    let version = txn
                        .commit_object(*id, *base, merged, &content.body, staging, cause)
                        .await?;
                    Some((*id, version))
                }
                Op::Restore(id, version) => Some((*id, txn.restore(*id, *version, cause).await?)),
                op => {
                    match op {
                        Op::Rename(id, name) => txn.rename(*id, name).await,
                        Op::SetProperty(id, property) => txn.set_property(*id, property).await,
                        Op::Relate(relation) => txn.relate(relation).await,
                        Op::Unrelate(source, target, kind) => {
                            txn.unrelate(*source, *target, kind).await
                        }
                        Op::SetRecovery(id, recovery) => txn.set_recovery(*id, *recovery).await,
                        Op::Branch(id, name, version) => txn.branch(*id, name, *version).await,
                        Op::SetTime(id, time) => txn.set_time(*id, *time).await,
                        Op::Switch(id, name) => txn.switch_branch(*id, name).await,
                        Op::Create(..) | Op::Commit { .. } | Op::Restore(..) => Ok(()),
                    }?;
                    None
                }
            };
            versions.extend(version);
        }
        let mut applied = Applied {
            committed: Committed {
                value: (),
                generation: 0,
                undo: 0,
                changed: Vec::new(),
            },
            objects: Vec::new(),
            versions: Vec::new(),
        };
        for id in objects {
            applied.objects.push(txn.tree().object(&id).await?.info(id));
        }
        for (id, version) in versions {
            let info = txn.tree().version(&id, &version).await?.info(version);
            applied.versions.push(info);
        }
        if !cause.undoable {
            txn.undo.clear();
        }
        applied.committed = finish(txn).await?;
        Ok(applied)
    }
}
