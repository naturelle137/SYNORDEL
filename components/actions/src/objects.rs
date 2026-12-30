//! Actions on objects, carried out with transactions of the store.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_action_kit::{Failure, kind_matches};
use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::ComponentError;
use synordel_contracts::content::{fetch, query_all};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{
    ObjectInfo, ObjectStore, Query, Relation, StoreError, VersionId, VersionInfo, data_object,
    transaction,
};
use synordel_rt::Service;

use crate::call::{Call, Done};
use crate::catalogue::{COLLECTION, NOTE};
use crate::undo::Undo;

pub const CONTAINS: &str = "contains";
const TAGS: &str = "tags";
/// Relation made by `object.relate` without a kind.
const RELATED: &str = "related";
/// Largest content that is copied.
const LARGEST: u64 = 128 << 20;
/// Content that is copied inside of a message.
const SMALL: u64 = 16 << 10;
/// Longest text that lines can be added to: a transaction takes it as part of a
/// message.
const EDITABLE: usize = 48 << 10;
/// Attempts to add a line while somebody else writes.
const ATTEMPTS: usize = 3;
/// Objects a search returns.
const MOST_FOUND: usize = 500;
/// Collections in collections that are followed.
const MAX_DEPTH: usize = 64;

pub struct Objects {
    pub storage: Rc<Service<ObjectStore>>,
    pub components: Rc<Service<Components>>,
}

type Reply<T> = Result<T, CallError<StoreError>>;

fn contains(collection: ObjectId, object: ObjectId, origin: Origin) -> Relation {
    relation(collection, object, CONTAINS, origin)
}

fn relation(source: ObjectId, target: ObjectId, kind: &str, origin: Origin) -> Relation {
    Relation {
        source,
        target,
        kind: kind.into(),
        origin,
        // The user is certain; others can be wrong.
        confidence: if origin == Origin::User { 100 } else { 80 },
        time: 0,
    }
}

/// Collections and contexts that contain the object.
fn parents(relations: &[Relation], object: ObjectId) -> impl Iterator<Item = ObjectId> {
    relations
        .iter()
        .filter(move |r| r.kind == CONTAINS && r.target == object)
        .map(|r| r.source)
}

pub fn tags(info: &ObjectInfo) -> Vec<String> {
    let property = info.properties.iter().find(|p| p.name == TAGS);
    match property.map(|property| &property.value) {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::Text(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn same_tag(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Objects {
    async fn store(&self, call: &Call) -> Result<object_store::Client, Failure> {
        let store = self.storage.client().await;
        store.map_err(|_| Failure::failed(call.texts().problem_storage()))
    }

    async fn begin(
        &self,
        store: &object_store::Client,
        call: &Call,
        summary: &str,
    ) -> Reply<transaction::Client> {
        let end = store.begin(call.origin, &call.author, summary).await?;
        Ok(end.into_client())
    }

    /// Runs changes in one transaction. Leaving out `commit` discards them.
    async fn change(
        &self,
        call: &Call,
        summary: String,
        changes: impl AsyncFnOnce(&transaction::Client) -> Reply<Value>,
    ) -> Result<Done, Failure> {
        let store = self.store(call).await?;
        let transaction = self.begin(&store, call, &summary).await;
        let transaction = transaction.map_err(|error| call.failure(error))?;
        let result = async {
            let value = changes(&transaction).await?;
            Ok((value, transaction.commit().await?))
        };
        let (value, done) = result.await.map_err(|error| call.failure(error))?;
        Ok(Done {
            value,
            summary,
            undo: (done.undo != 0).then_some(Undo::Store(done.undo)),
        })
    }

    async fn open(&self, call: &Call, id: ObjectId) -> Result<data_object::Client, Failure> {
        let store = self.store(call).await?;
        let access = Access {
            read: true,
            write: true,
            delegate: false,
        };
        let opened = store.open(id, access, &call.author).await;
        Ok(opened.map_err(|error| call.failure(error))?.into_client())
    }

    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        match call.action.as_str() {
            "object.create_note" => self.create_note(call).await,
            "object.append" => self.append(call).await,
            "object.open" => self.open_object(call).await,
            "object.rename" => self.rename(call).await,
            "object.set_property" => self.set_property(call).await,
            "object.tag" => self.tag(call, true).await,
            "object.untag" => self.tag(call, false).await,
            "object.relate" => self.relate(call).await,
            "object.unrelate" => self.unrelate(call).await,
            "object.recover" => self.recovery(call, false).await,
            "object.discard" => self.recovery(call, true).await,
            "object.erase" => self.erase(call).await,
            "object.duplicate" => self.duplicate(call).await,
            "object.restore_version" => self.restore(call).await,
            "object.branch" => self.branch(call).await,
            "object.switch_branch" => self.switch_branch(call).await,
            "object.find" => self.find(call).await,
            "collection.create" => self.create_collection(call).await,
            "collection.add" => self.collect(call, false).await,
            "collection.move" => self.collect(call, true).await,
            "collection.remove" => self.remove(call).await,
            "store.snapshot" => self.snapshot(call).await,
            "store.verify" => self.verify(call).await,
            action => {
                let texts = synordel_action_kit::Texts::new(call.locale);
                Err(Failure::failed(texts.problem_unknown(action)))
            }
        }
    }

    // ---- new objects --------------------------------------------------------

    async fn create(
        &self,
        call: &Call,
        kind: &str,
        name: &str,
        content: &str,
        summary: String,
        collection: Option<ObjectId>,
    ) -> Result<Done, Failure> {
        self.change(call, summary, async |transaction| {
            let id = transaction
                .create(kind, name, content.as_bytes(), &[])
                .await?;
            place(call, transaction, id, collection).await?;
            Ok(Value::Object(id))
        })
        .await
    }

    async fn create_note(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let text = call.arguments.text("text").unwrap_or("");
        let given = call.arguments.text("name").map(str::trim);
        let name = given
            .filter(|name| !name.is_empty())
            .map(ToString::to_string)
            .or_else(|| title(text))
            .unwrap_or_else(|| texts.note_default().into());
        let summary = texts.note_done(call.quote(&name));
        let collection = call.arguments.object("collection");
        self.create(call, NOTE, &name, text, summary, collection)
            .await
    }

    async fn create_collection(&self, call: &Call) -> Result<Done, Failure> {
        let name = self.new_name(call)?;
        let summary = call.texts().collection_create_done(call.quote(&name));
        self.create(call, COLLECTION, &name, "", summary, None)
            .await
    }

    fn new_name(&self, call: &Call) -> Result<String, Failure> {
        let name = call.arguments.text("name").unwrap_or("").trim();
        match name.is_empty() {
            true => Err(Failure::arguments(call.texts().rename_empty())),
            false => Ok(name.into()),
        }
    }

    async fn duplicate(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let info = call.info(id)?;
        let texts = call.texts();
        let name = match call.arguments.text("name").map(str::trim) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => texts.duplicate_name(&info.name),
        };
        let summary = texts.duplicate_done(call.quote(&name));
        let store = self.store(call).await?;
        let mut places = Vec::new();
        let relations = self.relations(call, id).await?;
        // The links of the text stay links in the copy.
        let mentions = relations
            .iter()
            .filter(|r| r.source == id && r.kind == "mentions");
        for parent in parents(&relations, id) {
            if self.may_change(call, parent).await? {
                places.push(parent);
            }
        }
        let object = self.open(call, id).await?;
        let content = fetch(&object, Some(info.head), LARGEST).await;
        let (data, size) = content.map_err(|error| call.failure(error))?;
        let data = data.ok_or_else(|| Failure::failed(texts.problem_storage()))?;
        let small = size <= SMALL;
        let mut bytes = alloc::vec![0; if small { size as usize } else { 0 }];
        if small {
            let read = data.read(0, &mut bytes);
            read.map_err(|_| Failure::failed(texts.problem_storage()))?;
        }
        let mut done = self
            .change(call, summary, async |transaction| {
                let kind = &info.kind;
                let copy = transaction.create(kind, &name, &bytes, &info.properties);
                let copy = copy.await?;
                for collection in places {
                    transaction
                        .relate(&contains(collection, copy, call.origin))
                        .await?;
                }
                transaction
                    .relate(&relation(copy, id, "derived-from", call.origin))
                    .await?;
                for mention in mentions {
                    let mut mention = mention.clone();
                    mention.source = copy;
                    transaction.relate(&mention).await?;
                }
                place(call, transaction, copy, None).await?;
                Ok(Value::Object(copy))
            })
            .await?;
        if !small && let Value::Object(copy) = done.value {
            // The content is too large for a transaction and follows after it.
            let filled = async {
                let object = self.open(call, copy).await?;
                let head = object.info().await.map_err(|e| call.failure(e))?.head;
                let written = object.commit_memory(head, data, size, "");
                written.await.map_err(|error| call.failure(error))
            };
            if let Err(failure) = filled.await {
                // Nothing half is left behind.
                let _ = store.set_recovery(copy, true).await;
                let _ = store.erase(copy).await;
                return Err(failure);
            }
            done.undo = Some(Undo::Discard(copy));
        }
        Ok(done)
    }

    // ---- one object ---------------------------------------------------------

    /// Adds a line at the end of a text.
    async fn append(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let texts = call.texts();
        let line = call.arguments.text("text").unwrap_or("").trim();
        if line.is_empty() {
            return Err(Failure::arguments(texts.append_empty()));
        }
        let store = self.store(call).await?;
        let object = self.open(call, id).await?;
        let summary = texts.append_done(call.name(id), call.quote(&shortened(line)));
        let mut attempt = 1;
        loop {
            let head = object.info().await.map_err(|e| call.failure(e))?.head;
            let content = fetch(&object, Some(head), EDITABLE as u64).await;
            let (data, size) = content.map_err(|error| call.failure(error))?;
            let too_long = || Failure::failed(texts.append_long(call.name(id)));
            let data = data.ok_or_else(too_long)?;
            if size as usize + line.len() > EDITABLE {
                return Err(too_long());
            }
            let mut bytes = alloc::vec![0; size as usize];
            let read = data.read(0, &mut bytes);
            read.map_err(|_| Failure::failed(texts.problem_storage()))?;
            let text = String::from_utf8(bytes);
            let mut text = text.map_err(|_| Failure::failed(texts.problem_kind(call.name(id))))?;
            add_line(&mut text, line);
            let written = async {
                let transaction = self.begin(&store, call, &summary).await?;
                let content = text.as_bytes();
                transaction.commit_object(id, head, content).await?;
                transaction.commit().await
            };
            match written.await {
                Ok(done) => {
                    return Ok(Done {
                        undo: (done.undo != 0).then_some(Undo::Store(done.undo)),
                        ..Done::new(summary)
                    });
                }
                Err(CallError::Service(StoreError::Conflict)) if attempt < ATTEMPTS => attempt += 1,
                Err(error) => return Err(call.failure(error)),
            }
        }
    }

    async fn open_object(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        self.launch_for(call, id, &[]).await
    }

    /// Opens an object with the application for its kind, which gets these
    /// arguments.
    pub(crate) async fn launch_for(
        &self,
        call: &Call,
        id: ObjectId,
        arguments: &[Property],
    ) -> Result<Done, Failure> {
        let info = call.info(id)?;
        let texts = call.texts();
        let name = call.name(id);
        let unavailable = || Failure::failed(texts.problem_components());
        let components = self.components.client().await.map_err(|_| unavailable())?;
        let _ = components.set_locale(call.locale.language.code());
        let all = components.list().await.map_err(|_| unavailable())?;
        // An application for exactly this kind before one for the group.
        let rank = |opens: &[String]| {
            let fitting = opens
                .iter()
                .filter(|pattern| kind_matches(pattern, &info.kind));
            fitting
                .map(|pattern| pattern.trim_end_matches('*').len())
                .max()
        };
        let best = all
            .iter()
            .filter(|component| component.application)
            .filter_map(|component| Some((rank(&component.opens)?, component)))
            .max_by_key(|(rank, _)| *rank);
        let Some((_, application)) = best else {
            return Err(Failure::failed(texts.open_nothing(&name)));
        };
        match components
            .launch(&application.id, Some(id), arguments)
            .await
        {
            Ok(_) => Ok(Done::new(texts.open_done(&name))),
            Err(CallError::Service(ComponentError::AlreadyRunning)) => Ok(Done::new(
                texts.open_running(call.quote(&application.label)),
            )),
            Err(CallError::Service(_)) => {
                let label = call.quote(&application.label);
                Err(Failure::failed(texts.open_failed(&label)))
            }
            Err(_) => Err(unavailable()),
        }
    }

    async fn rename(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let name = self.new_name(call)?;
        let texts = call.texts();
        if call.info(id)?.name == name {
            return Ok(Done::new(texts.rename_same(call.quote(&name))));
        }
        let summary = texts.rename_done(call.name(id), call.quote(&name));
        self.change(call, summary, async |transaction| {
            transaction.rename(id, &name).await?;
            Ok(Value::None)
        })
        .await
    }

    async fn set_property(&self, call: &Call) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let name = call.arguments.text("property").unwrap_or("").trim();
        if name.is_empty() {
            return Err(Failure::arguments(call.texts().rename_empty()));
        }
        let value = call.arguments.get("value").cloned().unwrap_or_default();
        let property = Property {
            name: name.into(),
            value,
        };
        let summary = call
            .texts()
            .property_done(call.quote(name), call.names(&all));
        self.change(call, summary, async |transaction| {
            for id in all {
                transaction.set_property(id, &property).await?;
            }
            Ok(Value::None)
        })
        .await
    }

    async fn tag(&self, call: &Call, add: bool) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let tag = call.arguments.text("tag").unwrap_or("").trim();
        if tag.is_empty() {
            return Err(Failure::arguments(call.texts().rename_empty()));
        }
        let mut changes = Vec::new();
        for &id in &all {
            let mut tags = tags(call.info(id)?);
            let had = tags.iter().any(|own| same_tag(own, tag));
            if had == add {
                continue;
            }
            match add {
                true => tags.push(tag.into()),
                false => tags.retain(|own| !same_tag(own, tag)),
            }
            let value = match tags.is_empty() {
                // `None` removes the property.
                true => Value::None,
                false => Value::List(tags.into_iter().map(Value::Text).collect()),
            };
            changes.push((id, value));
        }
        let texts = call.texts();
        let quoted = call.quote(tag);
        if changes.is_empty() {
            let names = call.names(&all);
            return Ok(Done::new(match add {
                true => texts.tag_same(&names, &quoted),
                false => texts.untag_same(&names, &quoted),
            }));
        }
        let changed: Vec<ObjectId> = changes.iter().map(|(id, _)| *id).collect();
        let names = call.names(&changed);
        let summary = match add {
            true => texts.tag_done(&names, &quoted),
            false => texts.untag_done(&quoted, &names),
        };
        self.change(call, summary, async |transaction| {
            for (id, value) in changes {
                let name = TAGS.into();
                transaction
                    .set_property(id, &Property { name, value })
                    .await?;
            }
            Ok(Value::None)
        })
        .await
    }

    // ---- relations ----------------------------------------------------------

    async fn relations(&self, call: &Call, id: ObjectId) -> Result<Vec<Relation>, Failure> {
        let store = self.store(call).await?;
        store
            .relations(id)
            .await
            .map_err(|error| call.failure(error))
    }

    /// Whether `inner` is `outer` or lies in it, however deep.
    async fn lies_in(
        &self,
        call: &Call,
        inner: ObjectId,
        outer: &BTreeSet<ObjectId>,
    ) -> Result<bool, Failure> {
        let mut open = Vec::from([inner]);
        let mut seen = BTreeSet::new();
        while let Some(next) = open.pop() {
            if outer.contains(&next) {
                return Ok(true);
            }
            if seen.insert(next) && seen.len() < MAX_DEPTH {
                let relations = self.relations(call, next).await?;
                open.extend(parents(&relations, next));
            }
        }
        Ok(false)
    }

    /// Whether the caller may change what is in the collection: it is one of
    /// those the caller is restricted to, or lies in all of them.
    async fn may_change(&self, call: &Call, collection: ObjectId) -> Result<bool, Failure> {
        if call.scopes.iter().all(|scope| *scope == collection) {
            return Ok(true);
        }
        let relations = self.relations(call, collection).await?;
        let above: Vec<ObjectId> = parents(&relations, collection).collect();
        let mut scopes = call.scopes.iter();
        Ok(scopes.all(|scope| *scope == collection || above.contains(scope)))
    }

    /// Whether an object that moves elsewhere leaves this one. It stays in the
    /// contexts, where it is on the desktop, and where the caller has no say.
    async fn is_left(&self, call: &Call, parent: ObjectId) -> Result<bool, Failure> {
        let store = self.store(call).await?;
        let info = match store.info(parent).await {
            Err(CallError::Service(StoreError::NotFound)) => return Ok(false),
            info => info.map_err(|error| call.failure(error))?,
        };
        Ok(info.kind == COLLECTION && self.may_change(call, parent).await?)
    }

    async fn collect(&self, call: &Call, leave: bool) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let collection = call.object("collection")?;
        let from = call.arguments.object("from");
        let texts = call.texts();
        // A collection inside of itself could never be reached again.
        let inner: BTreeSet<ObjectId> = all.iter().copied().collect();
        if self.lies_in(call, collection, &inner).await? {
            let reason = texts.problem_inside_itself(call.name(collection));
            return Err(Failure::arguments(reason));
        }
        let mut changes = Vec::new();
        // Many objects are often in the same collection.
        let mut left: BTreeMap<ObjectId, bool> =
            from.map(|from| (from, true)).into_iter().collect();
        for &id in &all {
            let own: Vec<ObjectId> = parents(&self.relations(call, id).await?, id).collect();
            let mut gone = Vec::new();
            for &parent in own.iter().filter(|parent| leave && **parent != collection) {
                let leaves = match left.get(&parent) {
                    Some(leaves) => *leaves,
                    None => from.is_none() && self.is_left(call, parent).await?,
                };
                left.insert(parent, leaves);
                if leaves {
                    gone.push(parent);
                }
            }
            let new = !own.contains(&collection);
            if new || !gone.is_empty() {
                changes.push((id, new, gone));
            }
        }
        let into = call.name(collection);
        if changes.is_empty() {
            let names = call.names(&all);
            return Ok(Done::new(texts.collection_add_same(&names, &into)));
        }
        let changed: Vec<ObjectId> = changes.iter().map(|change| change.0).collect();
        let names = call.names(&changed);
        let summary = match leave {
            true => texts.collection_move_done(&names, &into),
            false => texts.collection_add_done(&names, &into),
        };
        self.change(call, summary, async |transaction| {
            for (id, new, gone) in changes {
                for parent in gone {
                    transaction.unrelate(parent, id, CONTAINS).await?;
                }
                if new {
                    let link = contains(collection, id, call.origin);
                    transaction.relate(&link).await?;
                }
            }
            Ok(Value::None)
        })
        .await
    }

    async fn remove(&self, call: &Call) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let collection = call.object("collection")?;
        let mut inside = Vec::new();
        for &id in &all {
            let relations = self.relations(call, id).await?;
            if parents(&relations, id).any(|parent| parent == collection) {
                inside.push(id);
            }
        }
        let (texts, from) = (call.texts(), call.name(collection));
        if inside.is_empty() {
            let names = call.names(&all);
            return Ok(Done::new(texts.collection_remove_same(&names, &from)));
        }
        let summary = texts.collection_remove_done(call.names(&inside), &from);
        self.change(call, summary, async |transaction| {
            for id in inside {
                transaction.unrelate(collection, id, CONTAINS).await?;
            }
            Ok(Value::None)
        })
        .await
    }

    async fn relate(&self, call: &Call) -> Result<Done, Failure> {
        let (object, target) = (call.object("object")?, call.object("target")?);
        let kind = call.arguments.text("relation").unwrap_or(RELATED);
        // Membership has rules of its own, see `collect`.
        if object == target || kind.trim().is_empty() || kind == CONTAINS {
            return Err(Failure::arguments(call.texts().problem_refused()));
        }
        let names = (call.name(object), call.name(target));
        let summary = call.texts().relate_done(&names.0, &names.1);
        let link = relation(object, target, kind, call.origin);
        self.change(call, summary, async |transaction| {
            transaction.relate(&link).await?;
            Ok(Value::None)
        })
        .await
    }

    async fn unrelate(&self, call: &Call) -> Result<Done, Failure> {
        let (object, target) = (call.object("object")?, call.object("target")?);
        let kind = call.arguments.text("relation");
        let relations = self.relations(call, object).await?;
        let between: Vec<&Relation> = relations
            .iter()
            .filter(|r| {
                let ends = (r.source, r.target);
                ends == (object, target) || ends == (target, object)
            })
            .filter(|r| r.kind != CONTAINS && kind.is_none_or(|kind| kind == r.kind))
            .collect();
        let names = (call.name(object), call.name(target));
        let texts = call.texts();
        if between.is_empty() {
            return Ok(Done::new(texts.unrelate_same(&names.0, &names.1)));
        }
        let summary = texts.unrelate_done(&names.0, &names.1);
        self.change(call, summary, async |transaction| {
            for link in between {
                transaction
                    .unrelate(link.source, link.target, &link.kind)
                    .await?;
            }
            Ok(Value::None)
        })
        .await
    }

    // ---- Recovery -----------------------------------------------------------

    async fn recovery(&self, call: &Call, recovery: bool) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let mut changed = Vec::new();
        for &id in &all {
            if call.info(id)?.recovery != recovery {
                changed.push(id);
            }
        }
        let texts = call.texts();
        if changed.is_empty() {
            let names = call.names(&all);
            return Ok(Done::new(match recovery {
                true => texts.discard_same(&names),
                false => texts.recover_same(&names),
            }));
        }
        let names = call.names(&changed);
        let summary = match recovery {
            true => texts.discard_done(&names),
            false => texts.recover_done(&names),
        };
        self.change(call, summary, async |transaction| {
            for id in changed {
                transaction.set_recovery(id, recovery).await?;
            }
            Ok(Value::None)
        })
        .await
    }

    async fn erase(&self, call: &Call) -> Result<Done, Failure> {
        let all = call.arguments.objects("object");
        let store = self.store(call).await?;
        let mut erased = Vec::new();
        let mut problem = None;
        for (index, &id) in all.iter().enumerate() {
            let live = !call.info(id)?.recovery;
            let gone = async {
                if live {
                    store.set_recovery(id, true).await?;
                }
                store.erase(id).await
            };
            match gone.await {
                Ok(()) => erased.push(id),
                // Somebody was faster.
                Err(error @ CallError::Service(StoreError::NotFound)) => {
                    problem.get_or_insert((error, all.len()));
                }
                Err(error) => {
                    if live {
                        let _ = store.set_recovery(id, false).await;
                    }
                    problem = Some((error, index));
                    break;
                }
            }
        }
        let texts = call.texts();
        let Some((error, rest)) = problem else {
            return Ok(Done::new(texts.erase_done(call.names(&all))));
        };
        let failure = call.failure(error);
        if erased.is_empty() {
            return Err(failure);
        }
        // What is gone is gone and belongs into the log.
        let rest = &all[rest..];
        let erased = call.names(&erased);
        Ok(Done::new(match rest.is_empty() {
            true => texts.erase_done(erased),
            false => texts.erase_partly(erased, call.names(rest), failure.reason),
        }))
    }

    // ---- versions -----------------------------------------------------------

    async fn restore(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let info = call.info(id)?;
        let texts = call.texts();
        let name = call.name(id);
        let object = self.open(call, id).await?;
        let history = object
            .history()
            .await
            .map_err(|error| call.failure(error))?;
        let wanted = version_argument(call);
        let found: Option<&VersionInfo> = match (&wanted, call.arguments.time("at")) {
            (Some(wanted), _) => {
                let found = history.iter().find(|version| version.id == *wanted);
                if found.is_none() {
                    return Err(Failure::failed(texts.version_unknown(&name)));
                }
                found
            }
            (None, Some(at)) => {
                let found = history.iter().find(|version| version.time < at);
                if found.is_none() {
                    return Err(Failure::failed(texts.version_none(&name)));
                }
                found
            }
            (None, None) => history.iter().find(|version| version.id != info.head),
        };
        let Some(version) = found else {
            return Err(Failure::failed(texts.version_only(&name)));
        };
        let time = call.locale.date_time(version.time);
        let summary = texts.version_done(&name, &time);
        if version.id == info.head {
            return Ok(Done::new(summary));
        }
        let version = version.id;
        self.change(call, summary, async |transaction| {
            transaction.restore(id, version).await?;
            Ok(Value::None)
        })
        .await
    }

    async fn branch(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let branch = self.new_name(call)?;
        let version = version_argument(call).unwrap_or(call.info(id)?.head);
        let object = self.open(call, id).await?;
        let branches = object.branches().await;
        let texts = call.texts();
        if branches.is_ok_and(|all| all.contains(&branch)) {
            return Err(Failure::failed(texts.branch_exists(call.quote(&branch))));
        }
        let summary = texts.branch_done(call.quote(&branch), call.name(id));
        self.change(call, summary, async |transaction| {
            transaction.branch(id, &branch, version).await?;
            Ok(Value::None)
        })
        .await
    }

    async fn switch_branch(&self, call: &Call) -> Result<Done, Failure> {
        let id = call.object("object")?;
        let asked = self.new_name(call)?;
        let object = self.open(call, id).await?;
        let branches = object.branches().await.map_err(|e| call.failure(e))?;
        let texts = call.texts();
        let name = call.name(id);
        let found = branches.iter().find(|branch| **branch == asked);
        let found = found.or_else(|| branches.iter().find(|branch| same_tag(branch, &asked)));
        let Some(branch) = found else {
            let reason = texts.switch_none(&name, call.quote(&asked));
            return Err(Failure::failed(reason));
        };
        let summary = texts.switch_done(&name, call.quote(branch));
        if *branch == call.info(id)?.branch {
            return Ok(Done::new(summary));
        }
        self.change(call, summary, async |transaction| {
            transaction.switch_branch(id, branch).await?;
            Ok(Value::None)
        })
        .await
    }

    // ---- the whole store ----------------------------------------------------

    async fn find(&self, call: &Call) -> Result<Done, Failure> {
        let store = self.store(call).await?;
        let arguments = &call.arguments;
        let chosen = arguments.objects("object");
        if !chosen.is_empty() {
            let visible = |id: &ObjectId| {
                call.info(*id)
                    .is_ok_and(|info| !info.kind.starts_with("system/") || info.kind == COLLECTION)
            };
            let found: Vec<Value> = chosen
                .into_iter()
                .filter(visible)
                .map(Value::Object)
                .collect();
            return Ok(Done {
                summary: call.texts().find_done(found.len() as i64),
                value: Value::List(found),
                undo: None,
            });
        }
        let recovery = matches!(arguments.get("recovery"), Some(Value::Bool(true)));
        let kind = arguments.text("kind");
        let mut scopes = call.scopes.iter().copied();
        let query = Query {
            text: arguments.text("text").unwrap_or("").into(),
            kinds: kind.iter().map(ToString::to_string).collect(),
            collection: arguments.object("collection").or_else(|| scopes.next()),
            include_recovery: recovery,
            ..Query::default()
        };
        let limit = match arguments.int("limit") {
            Some(limit) => usize::try_from(limit).unwrap_or(0).min(MOST_FOUND),
            None => MOST_FOUND,
        };
        let (from, to) = (arguments.time("from"), arguments.time("to"));
        let tag = arguments.text("tag");
        let all = query_all(&store, &query, usize::MAX).await;
        let all = all.map_err(|error| call.failure(error))?;
        let fits = |info: &&ObjectInfo| {
            let internal = info.kind.starts_with("system/") && info.kind != COLLECTION;
            let within =
                |time: i64| from.is_none_or(|from| time >= from) && to.is_none_or(|to| time < to);
            !internal
                && (!recovery || info.recovery)
                && (within(info.created) || within(info.modified))
                && tag.is_none_or(|tag| tags(info).iter().any(|own| same_tag(own, tag)))
        };
        let found = all.iter().filter(fits).map(|info| info.id);
        let mut found: Vec<ObjectId> = found.collect();
        found.truncate(limit);
        let texts = call.texts();
        let summary = match arguments.text("text").map(str::trim) {
            // Says what was looked for, as it may not be what was meant.
            Some(text) if found.is_empty() && !text.is_empty() => {
                texts.find_nothing(call.quote(&shortened(text)))
            }
            _ => texts.find_done(found.len() as i64),
        };
        Ok(Done {
            summary,
            value: Value::List(found.into_iter().map(Value::Object).collect()),
            undo: None,
        })
    }

    async fn snapshot(&self, call: &Call) -> Result<Done, Failure> {
        let store = self.store(call).await?;
        let texts = call.texts();
        let name = match call.arguments.text("name").map(str::trim) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => texts.snapshot_default(call.locale.date_time(call.now)),
        };
        let generation = store.snapshot(&name).await;
        let generation = generation.map_err(|error| call.failure(error))?;
        Ok(Done {
            undo: Some(Undo::Snapshot(generation)),
            ..Done::new(texts.snapshot_done(call.quote(&name)))
        })
    }

    async fn verify(&self, call: &Call) -> Result<Done, Failure> {
        let store = self.store(call).await?;
        let damaged = store.verify().await.map_err(|error| call.failure(error))?;
        let texts = call.texts();
        let count = i64::try_from(damaged).unwrap_or(i64::MAX);
        Ok(Done {
            value: Value::Int(count),
            summary: match damaged {
                0 => texts.verify_good().into(),
                _ => texts.verify_bad(count),
            },
            undo: None,
        })
    }
}

/// Puts a new object where it belongs, and into the caller's limits.
pub(crate) async fn place(
    call: &Call,
    transaction: &transaction::Client,
    id: ObjectId,
    collection: Option<ObjectId>,
) -> Reply<()> {
    let mut all: BTreeMap<ObjectId, ()> = call.scopes.iter().map(|id| (*id, ())).collect();
    all.extend(collection.map(|id| (id, ())));
    for collection in all.into_keys() {
        transaction
            .relate(&contains(collection, id, call.origin))
            .await?;
    }
    Ok(())
}

/// Puts `line` below the last one. In a list it becomes an entry like the
/// others.
fn add_line(text: &mut String, line: &str) {
    text.truncate(text.trim_end().len());
    let last = text.lines().next_back().unwrap_or("");
    let entry = last.trim_start();
    let indent = &last[..last.len() - entry.len()];
    let marks = ["- [ ] ", "- [x] ", "- ", "* "];
    let found = marks.iter().find(|mark| entry.starts_with(**mark));
    let mark = match found {
        // New tasks are open.
        Some(&"- [x] ") => "- [ ] ",
        Some(mark) => mark,
        None => "",
    };
    let own = marks.iter().any(|mark| line.starts_with(mark));
    let start = match (text.is_empty(), mark) {
        (true, _) => String::new(),
        (false, "") => "\n".into(),
        (false, _) if own => "\n".into(),
        (false, mark) => alloc::format!("\n{indent}{mark}"),
    };
    text.push_str(&start);
    text.push_str(line);
    text.push('\n');
}

/// The beginning of a text for a sentence about it.
fn shortened(text: &str) -> String {
    title(text).unwrap_or_default()
}

/// The first line of a text as a name.
fn title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let mut out = String::new();
    for word in line.split_whitespace() {
        if !out.is_empty() && out.chars().count() + word.chars().count() > 48 {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.chars().count() > 60 {
        out = out.chars().take(59).collect();
        out.push('…');
    }
    Some(out)
}

fn version_argument(call: &Call) -> Option<VersionId> {
    let bytes = call.arguments.bytes("version")?.try_into().ok()?;
    Some(VersionId {
        hash: synordel_contracts::common::ContentHash { bytes },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_continue_what_is_there() {
        let add = |text: &str, line: &str| {
            let mut text = String::from(text);
            add_line(&mut text, line);
            text
        };
        assert_eq!(add("", "Milch"), "Milch\n");
        assert_eq!(add("Brot\n\n", "Milch"), "Brot\nMilch\n");
        assert_eq!(
            add("# Einkauf\n- Brot", "Milch"),
            "# Einkauf\n- Brot\n- Milch\n"
        );
        assert_eq!(
            add("  - [x] Brot\n", "Milch"),
            "  - [x] Brot\n  - [ ] Milch\n"
        );
        assert_eq!(add("- Brot\n", "- Milch"), "- Brot\n- Milch\n");
    }

    #[test]
    fn titles() {
        assert_eq!(title("Milch kaufen").as_deref(), Some("Milch kaufen"));
        assert_eq!(
            title("\n  \nErste Zeile\nzweite").as_deref(),
            Some("Erste Zeile")
        );
        assert_eq!(title(" \n").as_deref(), None);
        let long = "Wort ".repeat(40);
        let title = title(&long).unwrap();
        assert!(
            title.ends_with('…') && title.chars().count() < 60,
            "{title}"
        );
        assert!(super::title(&"x".repeat(500)).unwrap().chars().count() <= 60);
    }
}
