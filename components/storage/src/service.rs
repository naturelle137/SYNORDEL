//! The contracts of `contracts/storage.sidl`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use synordel_contracts::common::{ObjectId, Origin, Property};
use synordel_contracts::storage::object_store::{Access, Medium, QueryPageResult, Snapshot, Stats};
use synordel_contracts::storage::{
    DataObject, ObjectInfo, ObjectStore, Query, Relation, StoreError, Transaction, VersionId,
    VersionInfo, data_object, object_store, transaction,
};
use synordel_contracts::{ClientEnd, Connection, pair};
use synordel_idl::ServeError;
use synordel_rt::exec::{self, join_all, yield_now};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, warn};
use synordel_store::{Cause, Content, Error, Reader, Verification};

use crate::convert;
use crate::medium::{Device, Store};
use crate::vault::Vault;

/// Longest answer of `DataObject.read`.
const MAX_READ: u32 = 60 << 10;
/// Versions looked at for one answer.
const MAX_HISTORY: usize = 1024;
/// Objects read for one page.
const PAGE: u32 = 256;
/// Memory a transaction may take before it is committed, apart from content.
const MAX_TRANSACTION: usize = 8 << 20;
/// Pieces in which content is moved from and to the memory of clients.
const PART: usize = 1 << 20;
const PARTS: usize = 4;

type Result<T> = core::result::Result<T, StoreError>;

/// `ObjectStore` for one client.
struct Service {
    vault: Rc<Vault>,
    /// Who asks, as the component manager says; author of changes for which
    /// no other is named.
    component: String,
}

/// Serves one client that may see the whole store.
pub async fn serve_store(
    vault: Rc<Vault>,
    component: String,
    connection: Connection<ObjectStore>,
) -> core::result::Result<(), ServeError> {
    vault.observe(connection.events());
    object_store::serve(connection, Service { vault, component }).await
}

impl Service {
    /// For changes that are not recorded in a version and whose token is not
    /// handed out.
    fn cause(&self, origin: Origin) -> Cause {
        Cause::new(convert::origin(origin), self.component.as_str(), "").without_undo()
    }

    fn author(&self, author: String) -> String {
        if author.is_empty() {
            self.component.clone()
        } else {
            author
        }
    }
}

impl object_store::Server for Service {
    async fn create(
        &self,
        _: &object_store::Context,
        kind: String,
        name: String,
        content: Vec<u8>,
        properties: Vec<Property>,
        origin: Origin,
        author: String,
    ) -> Result<ObjectInfo> {
        let cause = Cause::new(convert::origin(origin), self.author(author), "").without_undo();
        let properties = convert::properties(properties);
        let create =
            async |store: Store| store.create(&kind, &name, content, properties, cause).await;
        Ok(convert::object(self.vault.change(create).await?.value))
    }

    async fn info(&self, _: &object_store::Context, id: ObjectId) -> Result<ObjectInfo> {
        let info = async |store: Store| store.info(convert::id(id)).await;
        self.vault.read(info).await.map(convert::object)
    }

    async fn query(&self, _: &object_store::Context, query: Query) -> Result<Vec<ObjectInfo>> {
        let mut query = convert::query(query);
        // More never fit into a message.
        query.limit = match query.limit {
            0 => 4 * PAGE,
            limit => limit.min(4 * PAGE),
        };
        let found = async |store: Store| store.query(&query).await;
        let found = self.vault.read(found).await?;
        Ok(convert::fitting(found.into_iter().map(convert::object).collect()).0)
    }

    async fn query_page(
        &self,
        _: &object_store::Context,
        query: Query,
        skip: u32,
    ) -> Result<QueryPageResult> {
        let limit = match query.limit {
            0 => u32::MAX,
            limit => limit,
        };
        let mut query = convert::query(query);
        // One more shows whether there are others.
        let end = skip.saturating_add(PAGE).min(limit);
        query.limit = end.saturating_add(u32::from(end < limit)).max(1);
        let found = async |store: Store| store.query(&query).await;
        let mut found = self.vault.read(found).await?;
        let more = found.len() > end as usize;
        found.truncate(end as usize);
        let page = found.into_iter().skip(skip as usize);
        let (objects, all) = convert::fitting(page.map(convert::object).collect());
        Ok(QueryPageResult {
            objects,
            more: more || !all,
        })
    }

    async fn open(
        &self,
        _: &object_store::Context,
        id: ObjectId,
        access: Access,
        author: String,
    ) -> Result<ClientEnd<DataObject>> {
        let id = convert::id(id);
        let info = async |store: Store| store.info(id).await;
        self.vault.read(info).await?;
        let (client, server) = pair::<DataObject>().map_err(|_| StoreError::Device)?;
        let connection: Connection<DataObject> = server.into();
        let object = Object {
            vault: self.vault.clone(),
            id,
            access,
            author: self.author(author),
        };
        let vault = self.vault.clone();
        exec::spawn(async move {
            let number = vault.hold(id, connection.events());
            let author = object.author.clone();
            if let Err(error) = data_object::serve(connection, object).await {
                warn!("connection of {author} to an object ended: {error}");
            }
            vault.release(id, number);
        });
        Ok(client)
    }

    async fn relate(&self, _: &object_store::Context, relation: Relation) -> Result<()> {
        let cause = self.cause(relation.origin);
        let relation = convert::relation(relation)?;
        let relate = async |store: Store| store.relate(relation, cause).await;
        self.vault.change(relate).await.map(drop)
    }

    async fn unrelate(
        &self,
        _: &object_store::Context,
        source: ObjectId,
        target: ObjectId,
        kind: String,
    ) -> Result<()> {
        let (source, target) = (convert::id(source), convert::id(target));
        let cause = self.cause(Origin::User);
        let unrelate = async |store: Store| store.unrelate(source, target, &kind, cause).await;
        self.vault.change(unrelate).await.map(drop)
    }

    async fn relations(&self, _: &object_store::Context, id: ObjectId) -> Result<Vec<Relation>> {
        let relations = async |store: Store| store.relations(convert::id(id)).await;
        let relations = self.vault.read(relations).await?;
        let relations = relations.into_iter().map(convert::wire_relation).collect();
        Ok(convert::fitting(relations).0)
    }

    async fn set_recovery(
        &self,
        _: &object_store::Context,
        id: ObjectId,
        recovery: bool,
    ) -> Result<()> {
        let cause = self.cause(Origin::User);
        let set = async |store: Store| store.set_recovery(convert::id(id), recovery, cause).await;
        self.vault.change(set).await.map(drop)
    }

    async fn erase(&self, _: &object_store::Context, id: ObjectId) -> Result<()> {
        let erase = async |store: Store| store.erase(convert::id(id)).await;
        self.vault.change(erase).await.map(drop)
    }

    async fn begin(
        &self,
        _: &object_store::Context,
        origin: Origin,
        author: String,
        message: String,
    ) -> Result<ClientEnd<Transaction>> {
        let housekeeping = origin == Origin::System;
        let mut cause = Cause::new(convert::origin(origin), self.author(author), message);
        if housekeeping {
            // Such as the places of windows, written all the time.
            cause = cause.without_undo();
        }
        let (client, server) = pair::<Transaction>().map_err(|_| StoreError::Device)?;
        let changes = Changes {
            vault: self.vault.clone(),
            mount: self.vault.mount(),
            open: Mutex::new(Some(Collected {
                transaction: self.vault.store().begin(cause),
                size: 0,
            })),
        };
        exec::spawn(async move {
            if let Err(error) = transaction::serve(server, changes).await {
                warn!("connection to a transaction ended: {error}");
            }
        });
        Ok(client)
    }

    async fn snapshot(&self, _: &object_store::Context, name: String) -> Result<u64> {
        let snapshot = async |store: Store| store.snapshot(&name).await;
        Ok(self.vault.change(snapshot).await?.value)
    }

    async fn snapshots(&self, _: &object_store::Context) -> Result<Vec<Snapshot>> {
        let snapshots = async |store: Store| store.snapshots().await;
        let snapshots = self.vault.read(snapshots).await?;
        let mut snapshots: Vec<Snapshot> = snapshots
            .into_iter()
            .map(|snapshot| Snapshot {
                generation: snapshot.generation,
                name: snapshot.name,
                time: snapshot.time,
            })
            .collect();
        snapshots.reverse();
        Ok(convert::fitting(snapshots).0)
    }

    async fn stats(&self, _: &object_store::Context) -> Result<Stats> {
        let stats = self.vault.stats();
        Ok(Stats {
            objects: stats.objects,
            versions: stats.versions,
            chunks: stats.chunks,
            capacity: stats.capacity,
            used: stats.used,
            deduplicated: stats.deduplicated,
            generation: stats.generation,
        })
    }

    async fn verify(&self, cx: &object_store::Context) -> Result<u64> {
        let mut progress = Verification::default();
        while !progress.finished && !cx.connection().is_closed() {
            // A few milliseconds each, so that others are not kept waiting.
            let store = self.vault.store();
            let step = store.verify_step(&mut progress, 256).await;
            step.map_err(convert::error)?;
            yield_now().await;
        }
        Ok(progress.damaged_chunks + progress.damaged_pages)
    }

    async fn undo(
        &self,
        _: &object_store::Context,
        token: u64,
        origin: Origin,
        author: String,
        message: String,
    ) -> Result<u64> {
        let cause = Cause::new(convert::origin(origin), self.author(author), message);
        let undo = async |store: Store| store.undo(token, cause).await;
        Ok(self.vault.change(undo).await?.undo)
    }

    async fn delete_snapshot(&self, _: &object_store::Context, generation: u64) -> Result<()> {
        let delete = async |store: Store| store.delete_snapshot(generation).await;
        self.vault.change(delete).await.map(drop)
    }

    async fn medium(&self, _: &object_store::Context) -> Medium {
        self.vault.medium().clone()
    }
}

// ---- one object --------------------------------------------------------------

/// The capability on one object.
struct Object {
    vault: Rc<Vault>,
    id: synordel_store::ObjectId,
    access: Access,
    author: String,
}

impl Object {
    fn may_read(&self) -> Result<()> {
        if self.access.read {
            Ok(())
        } else {
            Err(StoreError::Denied)
        }
    }

    fn may_write(&self) -> Result<()> {
        if self.access.write {
            Ok(())
        } else {
            Err(StoreError::Denied)
        }
    }

    /// The contract hands out no token for changes of a single object.
    fn cause(&self, message: String) -> Cause {
        let origin = synordel_store::Origin::Application;
        Cause::new(origin, self.author.as_str(), message).without_undo()
    }

    /// Whether `data` is worth a transfer: the usual reason for a conflict is
    /// known before.
    async fn check_base(&self, base: VersionId) -> Result<()> {
        let info = async |store: Store| store.info(self.id).await;
        if self.vault.read(info).await?.head != convert::version(base) {
            return Err(StoreError::Conflict);
        }
        Ok(())
    }
}

/// Copies the content of a version into `target`, several parts at once.
async fn load(reader: &Reader<Rc<Device>>, target: &mut [u8]) -> core::result::Result<(), Error> {
    for (window, group) in target.chunks_mut(PART * PARTS).enumerate() {
        let parts = group.chunks_mut(PART).enumerate().map(|(index, part)| {
            let offset = ((window * PARTS + index) * PART) as u64;
            reader.read_at(offset, part)
        });
        for result in join_all(parts).await {
            result?;
        }
    }
    Ok(())
}

/// Copies `size` bytes from the memory of a client into the store. The client
/// may change them meanwhile; what counts is the copy.
async fn upload(
    store: &Store,
    data: &Memory,
    size: u64,
) -> core::result::Result<Content<Rc<Device>>, Error> {
    let mut writer = store.writer();
    let mut buffer = vec![0; PART.min(usize::try_from(size).unwrap_or(PART))];
    let mut offset = 0;
    while offset < size {
        let length = (size - offset).min(buffer.len() as u64) as usize;
        let part = &mut buffer[..length];
        // A client that takes its memory away or lies about the size.
        data.read(offset as usize, part)
            .map_err(|_| Error::Invalid)?;
        writer.write(part).await?;
        offset += length as u64;
        yield_now().await;
    }
    Ok(writer.finish().await?.into())
}

impl data_object::Server for Object {
    async fn info(&self, _: &data_object::Context) -> Result<ObjectInfo> {
        let info = async |store: Store| store.info(self.id).await;
        self.vault.read(info).await.map(convert::object)
    }

    async fn read(&self, _: &data_object::Context, offset: u64, length: u32) -> Result<Vec<u8>> {
        self.may_read()?;
        self.vault
            .read(async |store: Store| {
                let reader = store.open(self.id, None).await?;
                let left = reader.size().saturating_sub(offset);
                let length = left.min(length.min(MAX_READ).into());
                let mut data = vec![0; length as usize];
                let count = reader.read_at(offset, &mut data).await?;
                data.truncate(count);
                Ok(data)
            })
            .await
    }

    async fn content(
        &self,
        _: &data_object::Context,
        version: Option<VersionId>,
    ) -> Result<data_object::ContentResult> {
        self.may_read()?;
        let version = version.map(convert::version);
        let copy = async |store: Store| {
            let reader = store.open(self.id, version).await?;
            let size = reader.size();
            let length = usize::try_from(size).map_err(|_| Error::TooLarge)?;
            if !self.vault.has_room(size) {
                return Err(Error::TooLarge);
            }
            // At least one page: there is no empty memory.
            let memory = Memory::create_committed(length.max(1)).map_err(|_| Error::TooLarge)?;
            if length > 0 {
                let mapping = memory.map_range(0, length, synordel_rt::Access::ReadWrite);
                let mut mapping = mapping.map_err(|_| Error::TooLarge)?;
                load(&reader, mapping.as_mut_slice()).await?;
            }
            Ok((memory, size))
        };
        let (data, size) = self.vault.read(copy).await?;
        Ok(data_object::ContentResult { data, size })
    }

    async fn commit(
        &self,
        _: &data_object::Context,
        base: VersionId,
        data: Vec<u8>,
        message: String,
    ) -> Result<VersionInfo> {
        self.may_write()?;
        let base = convert::version(base);
        let cause = self.cause(message);
        let commit = async |store: Store| store.commit(self.id, base, data, cause).await;
        let done = self.vault.change(commit).await?;
        Ok(convert::version_info(done.value))
    }

    async fn commit_memory(
        &self,
        _: &data_object::Context,
        base: VersionId,
        data: Memory,
        size: u64,
        message: String,
    ) -> Result<VersionInfo> {
        self.may_write()?;
        let available = data.size().map_err(|_| StoreError::Invalid)?;
        if size > available as u64 {
            return Err(StoreError::Invalid);
        }
        let turn = self.vault.upload().await;
        self.check_base(base).await?;
        let copy = async |store: Store| {
            let mount = self.vault.mount();
            let content = upload(&store, &data, size).await?;
            Ok((mount, store, content))
        };
        let (mount, store, content) = self.vault.read(copy).await?;
        drop(turn);
        let base = convert::version(base);
        let cause = self.cause(message);
        // The content belongs to the store it was copied into.
        let commit = async |_: Store| store.commit(self.id, base, content, cause).await;
        let done = self.vault.change_since(mount, commit).await?;
        Ok(convert::version_info(done.value))
    }

    async fn rename(&self, _: &data_object::Context, name: String) -> Result<()> {
        self.may_write()?;
        let cause = self.cause(String::new());
        let rename = async |store: Store| store.rename(self.id, &name, cause).await;
        self.vault.change(rename).await.map(drop)
    }

    async fn set_property(&self, _: &data_object::Context, property: Property) -> Result<()> {
        self.may_write()?;
        let cause = self.cause(String::new());
        let property = convert::property(property);
        let set = async |store: Store| store.set_property(self.id, property, cause).await;
        self.vault.change(set).await.map(drop)
    }

    async fn history(&self, _: &data_object::Context) -> Result<Vec<VersionInfo>> {
        self.may_read()?;
        let history = async |store: Store| store.history(self.id, MAX_HISTORY).await;
        let history = self.vault.read(history).await?;
        let history = history.into_iter().map(convert::version_info).collect();
        Ok(convert::fitting(history).0)
    }

    async fn restore(&self, _: &data_object::Context, version: VersionId) -> Result<VersionInfo> {
        self.may_write()?;
        let cause = self.cause(String::new());
        let version = convert::version(version);
        let restore = async |store: Store| store.restore(self.id, version, cause).await;
        let done = self.vault.change(restore).await?;
        Ok(convert::version_info(done.value))
    }

    async fn branch(
        &self,
        _: &data_object::Context,
        name: String,
        version: VersionId,
    ) -> Result<()> {
        self.may_write()?;
        let cause = self.cause(String::new());
        let version = convert::version(version);
        let branch = async |store: Store| store.branch(self.id, &name, version, cause).await;
        self.vault.change(branch).await.map(drop)
    }

    async fn switch_branch(&self, _: &data_object::Context, name: String) -> Result<()> {
        self.may_write()?;
        let cause = self.cause(String::new());
        let switch = async |store: Store| store.switch_branch(self.id, &name, cause).await;
        self.vault.change(switch).await.map(drop)
    }

    async fn branches(&self, _: &data_object::Context) -> Result<Vec<String>> {
        self.may_read()?;
        let branches = async |store: Store| store.branches(self.id).await;
        let branches = self.vault.read(branches).await?;
        let names = branches.into_iter().map(|(name, _)| name).collect();
        Ok(convert::fitting(names).0)
    }

    async fn versions(&self, _: &data_object::Context) -> Result<Vec<VersionInfo>> {
        self.may_read()?;
        let versions = async |store: Store| store.versions(self.id).await;
        let versions = self.vault.read(versions).await?;
        let versions = versions.into_iter().map(convert::version_info).collect();
        Ok(convert::fitting(versions).0)
    }
}

// ---- several changes at once ---------------------------------------------------

struct Collected {
    transaction: synordel_store::Transaction<Rc<Device>>,
    /// Bytes of names, properties and so on.
    size: usize,
}

/// `Transaction` for one client. The lock keeps the order of its requests; a
/// transaction that is over leaves nothing.
struct Changes {
    vault: Rc<Vault>,
    /// The store it was begun on.
    mount: u64,
    open: Mutex<Option<Collected>>,
}

impl Changes {
    /// Adds one change that takes about `size` bytes of memory.
    async fn add<T>(
        &self,
        size: usize,
        change: impl AsyncFnOnce(
            &mut synordel_store::Transaction<Rc<Device>>,
        ) -> core::result::Result<T, Error>,
    ) -> Result<T> {
        let mut open = self.open.lock().await;
        let collected = open.as_mut().ok_or(StoreError::Invalid)?;
        collected.size = collected.size.saturating_add(size + 256);
        if collected.size > MAX_TRANSACTION {
            return Err(StoreError::Invalid);
        }
        change(&mut collected.transaction)
            .await
            .map_err(convert::error)
    }
}

/// Memory of properties, roughly.
fn weight(properties: &[Property]) -> usize {
    let size = |property: &Property| synordel_idl::wire::to_bytes(property.clone());
    properties
        .iter()
        .map(|property| size(property).map_or(0, |bytes| 4 * bytes.len()))
        .sum()
}

impl transaction::Server for Changes {
    async fn create(
        &self,
        _: &transaction::Context,
        kind: String,
        name: String,
        content: Vec<u8>,
        properties: Vec<Property>,
    ) -> Result<ObjectId> {
        let size = name.len() + weight(&properties) + content.len().min(2048);
        let properties = convert::properties(properties);
        self.add(size, async |transaction| {
            transaction.create(&kind, &name, content, properties).await
        })
        .await
        .map(convert::wire_id)
    }

    async fn commit_object(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        base: VersionId,
        content: Vec<u8>,
    ) -> Result<()> {
        let (id, base) = (convert::id(id), convert::version(base));
        self.add(content.len().min(2048), async |transaction| {
            transaction.commit_object(id, base, content).await
        })
        .await
    }

    async fn rename(&self, _: &transaction::Context, id: ObjectId, name: String) -> Result<()> {
        self.add(name.len(), async |transaction| {
            transaction.rename(convert::id(id), &name)
        })
        .await
    }

    async fn set_property(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        property: Property,
    ) -> Result<()> {
        let size = weight(core::slice::from_ref(&property));
        let property = convert::property(property);
        self.add(size, async |transaction| {
            transaction.set_property(convert::id(id), property)
        })
        .await
    }

    async fn relate(&self, _: &transaction::Context, relation: Relation) -> Result<()> {
        let relation = convert::relation(relation)?;
        self.add(0, async |transaction| transaction.relate(relation))
            .await
    }

    async fn unrelate(
        &self,
        _: &transaction::Context,
        source: ObjectId,
        target: ObjectId,
        kind: String,
    ) -> Result<()> {
        let (source, target) = (convert::id(source), convert::id(target));
        self.add(0, async |transaction| {
            transaction.unrelate(source, target, &kind)
        })
        .await
    }

    async fn set_recovery(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        recovery: bool,
    ) -> Result<()> {
        self.add(0, async |transaction| {
            transaction.set_recovery(convert::id(id), recovery)
        })
        .await
    }

    async fn restore(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        version: VersionId,
    ) -> Result<()> {
        self.add(0, async |transaction| {
            transaction.restore(convert::id(id), convert::version(version))
        })
        .await
    }

    async fn branch(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        name: String,
        version: VersionId,
    ) -> Result<()> {
        self.add(name.len(), async |transaction| {
            transaction.branch(convert::id(id), &name, convert::version(version))
        })
        .await
    }

    async fn switch_branch(
        &self,
        _: &transaction::Context,
        id: ObjectId,
        name: String,
    ) -> Result<()> {
        self.add(name.len(), async |transaction| {
            transaction.switch_branch(convert::id(id), &name)
        })
        .await
    }

    async fn commit(&self, _: &transaction::Context) -> Result<transaction::CommitResult> {
        let collected = self.open.lock().await.take();
        let transaction = collected.ok_or(StoreError::Invalid)?.transaction;
        let commit = async |_: Store| transaction.commit().await;
        let done = self.vault.change_since(self.mount, commit).await?;
        Ok(transaction::CommitResult {
            generation: done.generation,
            undo: done.undo,
        })
    }

    async fn abort(&self, _: &transaction::Context) {
        self.open.lock().await.take();
    }
}
