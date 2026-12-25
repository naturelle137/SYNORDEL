//! An object store in memory behind the real contracts, for host tests of
//! components that use the storage service.
//!
//! ```ignore
//! let store = TestStore::new().await;
//! let settings = Builder::new()
//!     .connection("storage", store.provider())
//!     .spawn("settings", synordel_settings::run);
//! ```

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::storage::object_store::{
    Access, Medium, QueryAtResult, QueryPageResult, Snapshot, Stats,
};
use synordel_contracts::storage::{
    DataObject, ObjectInfo, ObjectStore, Query, Relation, StoreError, Transaction, VersionId,
    VersionInfo, data_object, object_store, transaction,
};
use synordel_contracts::{ClientEnd, Connection, Subscribers, pair};
use synordel_rt::abi::MESSAGE_MAX_BYTES;
use synordel_rt::exec::{self, JoinHandle};
use synordel_rt::idl::wire::to_bytes;
use synordel_rt::{Access as MapAccess, Channel, Memory, random, time};
use synordel_store as engine;

type Engine = engine::Store<engine::MemDisk>;
type Reply<T> = Result<T, StoreError>;

struct Environment;

impl engine::Environment for Environment {
    fn now(&self) -> i64 {
        time::unix_time()
    }
    fn random(&self, out: &mut [u8]) {
        random::fill(out);
    }
}

#[derive(Clone)]
pub struct TestStore {
    inner: Rc<Inner>,
}

struct Inner {
    engine: Engine,
    clients: RefCell<Subscribers<object_store::EventSender>>,
    connections: RefCell<Vec<JoinHandle<()>>>,
    /// All requests fail with `Device`.
    broken: Cell<bool>,
    /// Properties are written, but cannot be taken away.
    keeps_properties: Cell<bool>,
    /// States of the pages of queries under way, by generation.
    views: RefCell<BTreeMap<u64, Rc<View>>>,
}

type View = engine::View<engine::MemDisk>;

/// The page of `found` from `skip` on and whether there is more.
fn page(found: Vec<engine::ObjectInfo>, skip: u32) -> (Vec<ObjectInfo>, bool) {
    // Small, so that clients have to ask again.
    const PAGE: usize = 50;
    let rest = found.get(skip as usize..).unwrap_or_default().iter();
    let left = rest.len();
    let objects = fitting(rest.take(PAGE).cloned().map(info).collect());
    let more = objects.len() < left;
    (objects, more)
}

fn error(error: engine::Error) -> StoreError {
    match error {
        engine::Error::NotFound => StoreError::NotFound,
        engine::Error::Conflict => StoreError::Conflict,
        engine::Error::Denied => StoreError::Denied,
        engine::Error::NoSpace => StoreError::NoSpace,
        engine::Error::Corrupt => StoreError::Corrupt,
        engine::Error::Invalid | engine::Error::TooLarge => StoreError::Invalid,
        _ => StoreError::Device,
    }
}

fn id(id: ObjectId) -> engine::ObjectId {
    engine::ObjectId(id.bytes)
}

fn id_back(id: engine::ObjectId) -> ObjectId {
    ObjectId { bytes: id.0 }
}

fn version(id: VersionId) -> engine::VersionId {
    engine::VersionId(id.hash.bytes)
}

fn version_back(id: engine::VersionId) -> VersionId {
    VersionId {
        hash: synordel_contracts::common::ContentHash { bytes: id.0 },
    }
}

fn origin(origin: Origin) -> engine::Origin {
    match origin {
        Origin::User => engine::Origin::User,
        Origin::System => engine::Origin::System,
        Origin::Agent => engine::Origin::Agent,
        Origin::Application => engine::Origin::Application,
    }
}

fn origin_back(origin: engine::Origin) -> Origin {
    match origin {
        engine::Origin::User => Origin::User,
        engine::Origin::System => Origin::System,
        engine::Origin::Agent => Origin::Agent,
        engine::Origin::Application => Origin::Application,
    }
}

fn value(value: Value) -> engine::Value {
    match value {
        Value::None => engine::Value::None,
        Value::Bool(v) => engine::Value::Bool(v),
        Value::Int(v) => engine::Value::Int(v),
        Value::Float(v) => engine::Value::Float(v),
        Value::Text(v) => engine::Value::Text(v),
        Value::Time(v) => engine::Value::Time(v),
        Value::Object(v) => engine::Value::Object(id(v)),
        Value::Bytes(v) => engine::Value::Bytes(v),
        Value::List(v) => engine::Value::List(v.into_iter().map(self::value).collect()),
    }
}

fn value_back(value: engine::Value) -> Value {
    match value {
        engine::Value::None => Value::None,
        engine::Value::Bool(v) => Value::Bool(v),
        engine::Value::Int(v) => Value::Int(v),
        engine::Value::Float(v) => Value::Float(v),
        engine::Value::Text(v) => Value::Text(v),
        engine::Value::Time(v) => Value::Time(v),
        engine::Value::Object(v) => Value::Object(id_back(v)),
        engine::Value::Bytes(v) => Value::Bytes(v),
        engine::Value::List(v) => Value::List(v.into_iter().map(value_back).collect()),
    }
}

fn property(property: Property) -> engine::Property {
    engine::Property {
        name: property.name,
        value: value(property.value),
    }
}

fn info(info: engine::ObjectInfo) -> ObjectInfo {
    ObjectInfo {
        id: id_back(info.id),
        kind: info.kind,
        name: info.name,
        size: info.size,
        created: info.created,
        modified: info.modified,
        head: version_back(info.head),
        versions: info.versions,
        branch: info.branch,
        properties: info
            .properties
            .into_iter()
            .map(|p| Property {
                name: p.name,
                value: value_back(p.value),
            })
            .collect(),
        recovery: info.recovery,
    }
}

fn version_info(info: engine::VersionInfo) -> VersionInfo {
    VersionInfo {
        id: version_back(info.id),
        parents: info.parents.into_iter().map(version_back).collect(),
        time: info.time,
        origin: origin_back(info.origin),
        author: info.author,
        message: info.message,
        size: info.size,
        branch: info.branch,
    }
}

fn relation(relation: Relation) -> engine::Relation {
    engine::Relation {
        source: id(relation.source),
        target: id(relation.target),
        kind: relation.kind,
        origin: origin(relation.origin),
        confidence: relation.confidence.min(100) as u8,
        time: relation.time,
    }
}

fn relation_back(relation: engine::Relation) -> Relation {
    Relation {
        source: id_back(relation.source),
        target: id_back(relation.target),
        kind: relation.kind,
        origin: origin_back(relation.origin),
        confidence: relation.confidence.into(),
        time: relation.time,
    }
}

fn query(query: Query) -> engine::Query {
    engine::Query {
        text: query.text,
        kinds: query.kinds,
        collection: query.collection.map(id),
        related_to: query.related_to.map(id),
        recovery: match query.include_recovery {
            true => engine::RecoveryFilter::Include,
            false => engine::RecoveryFilter::Exclude,
        },
        limit: query.limit,
        whole_words: query.whole_words,
    }
}

/// As many objects as fit into a message, like the storage service.
fn fitting(mut objects: Vec<ObjectInfo>) -> Vec<ObjectInfo> {
    let mut room = MESSAGE_MAX_BYTES - 1024;
    let too_many = objects.iter().position(|object| {
        let size = to_bytes(object.clone()).map_or(usize::MAX, |bytes| bytes.len());
        let left = room.checked_sub(size);
        room = left.unwrap_or(0);
        left.is_none()
    });
    objects.truncate(too_many.unwrap_or(objects.len()));
    objects
}

impl TestStore {
    /// An empty store of 64 MiB.
    pub async fn new() -> TestStore {
        TestStore::with_blocks(16_384).await
    }

    pub async fn with_blocks(blocks: u64) -> TestStore {
        let disk = engine::MemDisk::new(blocks);
        Engine::format(&disk, &Environment, engine::FormatOptions::default())
            .await
            .expect("format");
        let engine = Engine::mount(disk, Box::new(Environment), engine::Options::default())
            .await
            .expect("mount");
        TestStore {
            inner: Rc::new(Inner {
                engine,
                clients: RefCell::default(),
                connections: RefCell::default(),
                broken: Cell::new(false),
                keeps_properties: Cell::new(false),
                views: RefCell::default(),
            }),
        }
    }

    /// For `testing::Builder::connection`.
    pub fn provider(&self) -> impl Fn(Channel) + 'static {
        let store = self.clone();
        move |channel| store.serve(channel)
    }

    /// Answers one more client.
    pub fn serve(&self, channel: Channel) {
        let connection: Connection<ObjectStore> = channel.into();
        self.inner.clients.borrow().add(connection.events());
        let store = self.clone();
        let task = exec::spawn(async move {
            let _ = object_store::serve(connection, store).await;
        });
        self.inner.connections.borrow_mut().push(task);
    }

    /// Answers one more client of a single object with all rights, as the
    /// component manager opens the object an application was started with.
    pub fn serve_object(&self, object: ObjectId, author: &str, channel: Channel) {
        let object = Object {
            store: self.clone(),
            id: id(object),
            access: Access {
                read: true,
                write: true,
                delegate: false,
            },
            author: author.into(),
        };
        let connection: Connection<DataObject> = channel.into();
        let events = connection.events();
        let watched = object.id;
        let store = self.clone();
        let changes = store.client();
        let task = exec::spawn(async move {
            // The events of the object come from those of the store.
            let mut all = changes.events();
            let follow = async {
                while let Some(object_store::Event::Changed { id, .. }) = all.next().await {
                    if id == id_back(watched)
                        && let Ok(info) = changes.info(id).await
                    {
                        let _ = events.changed(info.head);
                    }
                }
            };
            exec::select(data_object::serve(connection, object), follow).await;
        });
        self.inner.connections.borrow_mut().push(task);
    }

    pub fn client(&self) -> object_store::Client {
        let (client, server) = Channel::create().expect("emulated kernel");
        self.serve(server);
        client.into()
    }

    /// Ends all connections, as a restart of the service does.
    pub fn restart(&self) {
        for task in self.inner.connections.take() {
            task.cancel();
        }
        // They hold the channels, too.
        self.inner.clients.take();
    }

    /// From now on (or no longer) every request fails.
    pub fn set_broken(&self, broken: bool) {
        self.inner.broken.set(broken);
    }

    /// From now on (or no longer) removing a property fails with `Device`,
    /// while everything else works.
    pub fn set_keeps_properties(&self, keeps: bool) {
        self.inner.keeps_properties.set(keeps);
    }

    /// Creates an object directly, as the user.
    pub async fn add(&self, kind: &str, name: &str, content: &str) -> ObjectId {
        let cause = engine::Cause::new(engine::Origin::User, "test", "");
        let done = self
            .inner
            .engine
            .create(kind, name, content, vec![], cause)
            .await
            .expect("create");
        self.changed(&done.changed, done.generation);
        id_back(done.value.id)
    }

    /// Puts `member` into `collection`.
    pub async fn contain(&self, collection: ObjectId, member: ObjectId) {
        let link = Relation {
            source: collection,
            target: member,
            kind: "contains".into(),
            origin: Origin::User,
            confidence: 100,
            time: 0,
        };
        let cause = engine::Cause::new(engine::Origin::User, "test", "");
        let done = self.inner.engine.relate(relation(link), cause).await;
        let done = done.expect("relate");
        self.changed(&done.changed, done.generation);
    }

    pub async fn info(&self, object: ObjectId) -> Option<ObjectInfo> {
        self.inner.engine.info(id(object)).await.ok().map(info)
    }

    pub async fn text(&self, object: ObjectId) -> String {
        let bytes = self.inner.engine.read(id(object), None).await;
        String::from_utf8(bytes.expect("read")).expect("text")
    }

    pub async fn members(&self, collection: ObjectId) -> Vec<ObjectId> {
        let request = Query {
            collection: Some(collection),
            ..Query::default()
        };
        let found = self.inner.engine.query(&query(request)).await;
        found
            .expect("query")
            .iter()
            .map(|o| id_back(o.id))
            .collect()
    }

    /// All objects of a kind, also those in Recovery.
    pub async fn all(&self, kind: &str) -> Vec<ObjectInfo> {
        let request = Query {
            kinds: vec![kind.into()],
            include_recovery: true,
            ..Query::default()
        };
        let found = self.inner.engine.query(&query(request)).await;
        found.expect("query").into_iter().map(info).collect()
    }

    pub async fn history(&self, object: ObjectId) -> Vec<VersionInfo> {
        let versions = self.inner.engine.history(id(object), 1000).await;
        versions
            .expect("history")
            .into_iter()
            .map(version_info)
            .collect()
    }

    pub fn generation(&self) -> u64 {
        self.inner.engine.stats().generation
    }

    fn engine(&self) -> Reply<&Engine> {
        match self.inner.broken.get() {
            true => Err(StoreError::Device),
            false => Ok(&self.inner.engine),
        }
    }

    fn changed(&self, objects: &[engine::ObjectId], generation: u64) {
        for object in objects {
            self.inner
                .clients
                .borrow()
                .emit(|client| client.changed(id_back(*object), generation));
        }
    }

    fn done<T>(&self, result: engine::Result<engine::Committed<T>>) -> Reply<engine::Committed<T>> {
        let done = result.map_err(error)?;
        self.changed(&done.changed, done.generation);
        Ok(done)
    }
}

impl object_store::Server for TestStore {
    async fn create(
        &self,
        _: &object_store::Context,
        kind: String,
        name: String,
        content: Vec<u8>,
        properties: Vec<Property>,
        cause: Origin,
        author: String,
    ) -> Reply<ObjectInfo> {
        let properties = properties.into_iter().map(property).collect();
        let cause = engine::Cause::new(origin(cause), author, "");
        let result = self
            .engine()?
            .create(&kind, &name, content, properties, cause)
            .await;
        Ok(info(self.done(result)?.value))
    }

    async fn info(&self, _: &object_store::Context, object: ObjectId) -> Reply<ObjectInfo> {
        self.engine()?
            .info(id(object))
            .await
            .map(info)
            .map_err(error)
    }

    async fn query(&self, _: &object_store::Context, request: Query) -> Reply<Vec<ObjectInfo>> {
        let found = self.engine()?.query(&query(request)).await;
        let found = found.map_err(error)?.into_iter().map(info);
        Ok(fitting(found.collect()))
    }

    async fn open(
        &self,
        _: &object_store::Context,
        object: ObjectId,
        access: Access,
        author: String,
    ) -> Reply<ClientEnd<DataObject>> {
        self.engine()?.info(id(object)).await.map_err(error)?;
        let (client, server) = pair::<DataObject>().map_err(|_| StoreError::Device)?;
        let object = Object {
            store: self.clone(),
            id: id(object),
            access,
            author,
        };
        exec::spawn(data_object::serve(server, object));
        Ok(client)
    }

    async fn relate(&self, _: &object_store::Context, link: Relation) -> Reply<()> {
        let cause = engine::Cause::new(origin(link.origin), "", "");
        let result = self.engine()?.relate(relation(link), cause).await;
        self.done(result).map(|_| ())
    }

    async fn unrelate(
        &self,
        _: &object_store::Context,
        source: ObjectId,
        target: ObjectId,
        kind: String,
    ) -> Reply<()> {
        let cause = engine::Cause::new(engine::Origin::User, "", "");
        let result = self
            .engine()?
            .unrelate(id(source), id(target), &kind, cause)
            .await;
        self.done(result).map(|_| ())
    }

    async fn relations(&self, _: &object_store::Context, object: ObjectId) -> Reply<Vec<Relation>> {
        let found = self.engine()?.relations(id(object)).await;
        Ok(found
            .map_err(error)?
            .into_iter()
            .map(relation_back)
            .collect())
    }

    async fn set_recovery(
        &self,
        _: &object_store::Context,
        object: ObjectId,
        recovery: bool,
    ) -> Reply<()> {
        let cause = engine::Cause::new(engine::Origin::User, "", "");
        let result = self
            .engine()?
            .set_recovery(id(object), recovery, cause)
            .await;
        self.done(result).map(|_| ())
    }

    async fn erase(&self, _: &object_store::Context, object: ObjectId) -> Reply<()> {
        let result = self.engine()?.erase(id(object)).await;
        self.done(result).map(|_| ())
    }

    async fn begin(
        &self,
        _: &object_store::Context,
        cause: Origin,
        author: String,
        message: String,
    ) -> Reply<ClientEnd<Transaction>> {
        let cause = engine::Cause::new(origin(cause), author, message);
        let (client, server) = pair::<Transaction>().map_err(|_| StoreError::Device)?;
        let changes = Changes {
            store: self.clone(),
            transaction: RefCell::new(Some(self.engine()?.begin(cause))),
        };
        exec::spawn(transaction::serve(server, changes));
        Ok(client)
    }

    async fn snapshot(&self, _: &object_store::Context, name: String) -> Reply<u64> {
        let result = self.engine()?.snapshot(&name).await;
        Ok(self.done(result)?.value)
    }

    async fn snapshots(&self, _: &object_store::Context) -> Reply<Vec<Snapshot>> {
        let found = self.engine()?.snapshots().await.map_err(error)?;
        Ok(found
            .into_iter()
            .map(|s| Snapshot {
                generation: s.generation,
                name: s.name,
                time: s.time,
            })
            .collect())
    }

    async fn stats(&self, _: &object_store::Context) -> Reply<Stats> {
        let stats = self.engine()?.stats();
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

    async fn verify(&self, _: &object_store::Context) -> Reply<u64> {
        self.engine()?.verify().await.map_err(error)?;
        Ok(0)
    }

    async fn undo(
        &self,
        _: &object_store::Context,
        token: u64,
        cause: Origin,
        author: String,
        message: String,
    ) -> Reply<u64> {
        let cause = engine::Cause::new(origin(cause), author, message);
        let result = self.engine()?.undo(token, cause).await;
        Ok(self.done(result)?.undo)
    }

    async fn query_page(
        &self,
        _: &object_store::Context,
        request: Query,
        skip: u32,
    ) -> Reply<QueryPageResult> {
        let found = self.engine()?.query(&query(request)).await;
        let (objects, more) = page(found.map_err(error)?, skip);
        Ok(QueryPageResult { objects, more })
    }

    async fn query_at(
        &self,
        _: &object_store::Context,
        request: Query,
        skip: u32,
        generation: u64,
    ) -> Reply<QueryAtResult> {
        let view = match generation {
            0 => Rc::new(self.engine()?.view()),
            _ => {
                let held = self.inner.views.borrow().get(&generation).cloned();
                held.ok_or(StoreError::Conflict)?
            }
        };
        let found = view.query(&query(request)).await.map_err(error)?;
        let generation = view.generation();
        let (objects, more) = page(found, skip);
        if more {
            self.inner.views.borrow_mut().insert(generation, view);
        }
        Ok(QueryAtResult {
            objects,
            more,
            generation,
        })
    }

    async fn medium(&self, _: &object_store::Context) -> Medium {
        Medium::default()
    }

    async fn delete_snapshot(&self, _: &object_store::Context, generation: u64) -> Reply<()> {
        let result = self.engine()?.delete_snapshot(generation).await;
        self.done(result).map(|_| ())
    }
}

struct Object {
    store: TestStore,
    id: engine::ObjectId,
    access: Access,
    author: String,
}

impl Object {
    fn read(&self) -> Reply<&Engine> {
        match self.access.read {
            true => self.store.engine(),
            false => Err(StoreError::Denied),
        }
    }

    fn write(&self) -> Reply<&Engine> {
        match self.access.write {
            true => self.store.engine(),
            false => Err(StoreError::Denied),
        }
    }

    fn cause(&self, message: &str) -> engine::Cause {
        engine::Cause::new(engine::Origin::User, self.author.as_str(), message)
    }
}

impl data_object::Server for Object {
    async fn info(&self, _: &data_object::Context) -> Reply<ObjectInfo> {
        self.read()?.info(self.id).await.map(info).map_err(error)
    }

    async fn read(&self, _: &data_object::Context, offset: u64, length: u32) -> Reply<Vec<u8>> {
        let reader = Object::read(self)?
            .open(self.id, None)
            .await
            .map_err(error)?;
        let mut out = vec![0; (length as usize).min(32 << 10)];
        let count = reader.read_at(offset, &mut out).await.map_err(error)?;
        out.truncate(count);
        Ok(out)
    }

    async fn content(
        &self,
        _: &data_object::Context,
        _: Option<VersionId>,
    ) -> Reply<data_object::ContentResult> {
        Err(StoreError::Invalid)
    }

    async fn content_into(
        &self,
        _: &data_object::Context,
        id: Option<VersionId>,
        data: Memory,
    ) -> Reply<u64> {
        let bytes = Object::read(self)?.read(self.id, id.map(version)).await;
        let bytes = bytes.map_err(error)?;
        let room = data.size().map_err(|_| StoreError::Invalid)?;
        if bytes.len() <= room {
            data.write(0, &bytes).map_err(|_| StoreError::Invalid)?;
        }
        Ok(bytes.len() as u64)
    }

    async fn commit(
        &self,
        _: &data_object::Context,
        base: VersionId,
        data: Vec<u8>,
        message: String,
    ) -> Reply<VersionInfo> {
        let cause = self.cause(&message);
        let result = self.write()?.commit(self.id, version(base), data, cause);
        let result = result.await;
        Ok(version_info(self.store.done(result)?.value))
    }

    async fn commit_memory(
        &self,
        _: &data_object::Context,
        base: VersionId,
        data: Memory,
        size: u64,
        message: String,
    ) -> Reply<VersionInfo> {
        let mut bytes = vec![0; usize::try_from(size).map_err(|_| StoreError::Invalid)?];
        data.map(MapAccess::Read)
            .and_then(|mapping| mapping.read_bytes(0, &mut bytes))
            .map_err(|_| StoreError::Invalid)?;
        let cause = self.cause(&message);
        let result = self.write()?.commit(self.id, version(base), bytes, cause);
        let result = result.await;
        Ok(version_info(self.store.done(result)?.value))
    }

    async fn rename(&self, _: &data_object::Context, name: String) -> Reply<()> {
        let result = self.write()?.rename(self.id, &name, self.cause("")).await;
        self.store.done(result).map(|_| ())
    }

    async fn set_property(&self, _: &data_object::Context, new: Property) -> Reply<()> {
        if self.store.inner.keeps_properties.get() && new.value == Value::None {
            return Err(StoreError::Device);
        }
        let result = self
            .write()?
            .set_property(self.id, property(new), self.cause(""))
            .await;
        self.store.done(result).map(|_| ())
    }

    async fn history(&self, _: &data_object::Context) -> Reply<Vec<VersionInfo>> {
        let found = Object::read(self)?.history(self.id, 200).await;
        Ok(found
            .map_err(error)?
            .into_iter()
            .map(version_info)
            .collect())
    }

    async fn restore(&self, _: &data_object::Context, id: VersionId) -> Reply<VersionInfo> {
        let result = self
            .write()?
            .restore(self.id, version(id), self.cause(""))
            .await;
        Ok(version_info(self.store.done(result)?.value))
    }

    async fn branch(&self, _: &data_object::Context, name: String, at: VersionId) -> Reply<()> {
        let cause = self.cause("");
        let result = self.write()?.branch(self.id, &name, version(at), cause);
        let result = result.await;
        self.store.done(result).map(|_| ())
    }

    async fn switch_branch(&self, _: &data_object::Context, name: String) -> Reply<()> {
        let result = self.write()?.switch_branch(self.id, &name, self.cause(""));
        let result = result.await;
        self.store.done(result).map(|_| ())
    }

    async fn branches(&self, _: &data_object::Context) -> Reply<Vec<String>> {
        let found = Object::read(self)?.branches(self.id).await;
        Ok(found.map_err(error)?.into_iter().map(|b| b.0).collect())
    }

    async fn versions(&self, _: &data_object::Context) -> Reply<Vec<VersionInfo>> {
        let found = Object::read(self)?.versions(self.id).await;
        Ok(found
            .map_err(error)?
            .into_iter()
            .map(version_info)
            .collect())
    }
}

struct Changes {
    store: TestStore,
    transaction: RefCell<Option<engine::Transaction<engine::MemDisk>>>,
}

impl Changes {
    fn change(
        &self,
        change: impl FnOnce(&mut engine::Transaction<engine::MemDisk>) -> engine::Result<()>,
    ) -> Reply<()> {
        let mut transaction = self.transaction.borrow_mut();
        change(transaction.as_mut().ok_or(StoreError::Invalid)?).map_err(error)
    }

    fn take(&self) -> Reply<engine::Transaction<engine::MemDisk>> {
        self.transaction.take().ok_or(StoreError::Invalid)
    }
}

impl transaction::Server for Changes {
    async fn create(
        &self,
        _: &transaction::Context,
        kind: String,
        name: String,
        content: Vec<u8>,
        properties: Vec<Property>,
    ) -> Reply<ObjectId> {
        let mut transaction = self.take()?;
        let properties = properties.into_iter().map(property).collect();
        let result = transaction.create(&kind, &name, content, properties).await;
        self.transaction.replace(Some(transaction));
        result.map(id_back).map_err(error)
    }

    async fn commit_object(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        base: VersionId,
        content: Vec<u8>,
    ) -> Reply<()> {
        let mut transaction = self.take()?;
        let result = transaction
            .commit_object(id(object), version(base), content)
            .await;
        self.transaction.replace(Some(transaction));
        result.map_err(error)
    }

    async fn rename(&self, _: &transaction::Context, object: ObjectId, name: String) -> Reply<()> {
        self.change(|t| t.rename(id(object), &name))
    }

    async fn set_property(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        new: Property,
    ) -> Reply<()> {
        self.change(|t| t.set_property(id(object), property(new)))
    }

    async fn relate(&self, _: &transaction::Context, link: Relation) -> Reply<()> {
        self.change(|t| t.relate(relation(link)))
    }

    async fn unrelate(
        &self,
        _: &transaction::Context,
        source: ObjectId,
        target: ObjectId,
        kind: String,
    ) -> Reply<()> {
        self.change(|t| t.unrelate(id(source), id(target), &kind))
    }

    async fn set_recovery(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        recovery: bool,
    ) -> Reply<()> {
        self.change(|t| t.set_recovery(id(object), recovery))
    }

    async fn set_time(&self, _: &transaction::Context, object: ObjectId, time: i64) -> Reply<()> {
        self.change(|t| t.set_time(id(object), time))
    }

    async fn commit(&self, _: &transaction::Context) -> Reply<transaction::CommitResult> {
        self.store.engine()?;
        let result = self.take()?.commit().await;
        let done = self.store.done(result)?;
        Ok(transaction::CommitResult {
            generation: done.generation,
            undo: done.undo,
        })
    }

    async fn abort(&self, _: &transaction::Context) {
        self.transaction.take();
    }

    async fn restore(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        at: VersionId,
    ) -> Reply<()> {
        self.change(|t| t.restore(id(object), version(at)))
    }

    async fn branch(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        name: String,
        at: VersionId,
    ) -> Reply<()> {
        self.change(|t| t.branch(id(object), &name, version(at)))
    }

    async fn switch_branch(
        &self,
        _: &transaction::Context,
        object: ObjectId,
        name: String,
    ) -> Reply<()> {
        self.change(|t| t.switch_branch(id(object), &name))
    }
}
