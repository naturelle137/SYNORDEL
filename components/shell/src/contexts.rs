//! Contexts and their objects, as the store has them.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value};
use synordel_appkit::contracts::storage::object_store::Client as Store;
use synordel_appkit::contracts::storage::{ObjectInfo, Query, Relation, StoreError};
use synordel_appkit::{Explain, query_all};
use synordel_i18n::Locale;
use synordel_idl::CallError;
use synordel_rt::exec::select;
use synordel_rt::time::{sleep, timeout, unix_time};
use synordel_rt::{info, warn};

use crate::arrange::{SMALLEST, arrange, next_free_place, overlaps};
use crate::layout::{TILES as TILES_KEPT, Tile, read_tiles, read_views, write_tiles};
use crate::shell::Shell;
use crate::state::{Context, Opening};

pub const KIND: &str = "system/context";
pub const COLLECTION: &str = "system/collection";
pub const CONTAINS: &str = "contains";
/// Component in the versions this one writes.
pub(crate) const AUTHOR: &str = "shell";

const ORDER: &str = "order";
const ACTIVE: &str = "active";
const TILES: &str = "tiles";
pub(crate) const VIEWS: &str = "views";

/// Changes of the store come in groups.
const TOGETHER: Duration = Duration::from_millis(15);
/// Writes of positions and views wait for the next one this long.
const WRITE_DELAY: Duration = Duration::from_millis(150);
const RETRY: Duration = Duration::from_secs(2);
/// The plane before its size is known: that of a display of 1280 x 800.
const PLANE: (i32, i32) = (1224, 752);
/// What the first contexts of a new system show their objects in.
const FIRST_NOTE: (i32, i32) = (296, 296);
const FIRST_PICTURE: (i32, i32) = (296, 240);
const FIRST_COLLECTION: (i32, i32) = (296, 200);
/// Collections of a store without contexts that become one.
const FIRST: usize = 2;

type Reply<T> = Result<T, CallError<StoreError>>;

fn property<'a>(info: &'a ObjectInfo, name: &str) -> Option<&'a Value> {
    let found = info.properties.iter().find(|p| p.name == name);
    found.map(|property| &property.value)
}

fn number(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Int(number) | Value::Time(number)) => *number,
        _ => 0,
    }
}

fn bytes(value: Option<&Value>) -> &[u8] {
    match value {
        Some(Value::Bytes(bytes)) => bytes,
        _ => &[],
    }
}

/// Name of a context made from a collection: `Beispiel: Balkon` is long for a
/// tab.
fn short_name(name: &str) -> String {
    let part = name.rsplit(": ").next().unwrap_or(name).trim();
    let mut letters = part.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => name.into(),
    }
}

/// How a relation is read on the plane: from where something comes to what
/// became of it.
pub fn direction(relation: &Relation) -> (ObjectId, ObjectId) {
    match relation.kind == CONTAINS {
        true => (relation.source, relation.target),
        false => (relation.target, relation.source),
    }
}

/// Relations between the given objects.
pub(crate) async fn links_between(
    store: &Store,
    objects: &[ObjectId],
) -> Reply<Vec<(ObjectId, ObjectId)>> {
    let mut links = Vec::new();
    for id in objects {
        for relation in store.relations(*id).await? {
            let link = direction(&relation);
            let inside = objects.contains(&link.0) && objects.contains(&link.1);
            if inside && !links.contains(&link) {
                links.push(link);
            }
        }
    }
    Ok(links)
}

impl Shell {
    // ---- reading ------------------------------------------------------------

    async fn load(&self, store: &Store) -> Reply<Vec<Rc<Context>>> {
        let query = Query {
            kinds: [KIND.into()].into(),
            ..Query::default()
        };
        let mut contexts = Vec::new();
        for info in query_all(store, &query).await? {
            let query = Query {
                collection: Some(info.id),
                ..Query::default()
            };
            let members = query_all(store, &query).await?;
            contexts.push(self.read(&info, members));
        }
        contexts.sort_by_key(|(context, created)| (context.order, *created));
        Ok(contexts.into_iter().map(|(context, _)| context).collect())
    }

    /// A context as the store has it, with what is about to be written.
    fn read(&self, info: &ObjectInfo, members: Vec<ObjectInfo>) -> (Rc<Context>, i64) {
        let pending = self.pending.borrow();
        let value = |name: &'static str| {
            let written = pending.get(&(info.id, name));
            written.or_else(|| property(info, name))
        };
        let members: Vec<Rc<ObjectInfo>> = members
            .into_iter()
            .filter(|member| member.kind != KIND)
            .map(Rc::new)
            .collect();
        let mut tiles = read_tiles(bytes(value(TILES)));
        tiles.retain(|tile| members.iter().any(|member| member.id == tile.object));
        let context = Context {
            id: info.id,
            name: info.name.clone(),
            order: number(value(ORDER)),
            active: number(value(ACTIVE)),
            tiles,
            views: read_views(bytes(value(VIEWS))),
            members,
        };
        (Rc::new(context), info.created)
    }

    fn plane_size(&self) -> (i32, i32) {
        match self.state.borrow().plane {
            (0, _) | (_, 0) => PLANE,
            plane => plane,
        }
    }

    /// Takes over what the store has and gives new objects a place.
    fn take(self: &Rc<Self>, mut contexts: Vec<Rc<Context>>) {
        let height = self.plane_size().1;
        for context in &mut contexts {
            let missing: Vec<ObjectId> = context
                .members
                .iter()
                .filter(|member| context.tiles.iter().all(|tile| tile.object != member.id))
                .map(|member| member.id)
                .collect();
            if missing.is_empty() {
                continue;
            }
            let own = Rc::make_mut(context);
            // Without room in the list they do not push out others.
            let room = TILES_KEPT.saturating_sub(own.tiles.len());
            let mut place = 0;
            // The oldest first, so that later ones follow below.
            for (index, object) in missing.into_iter().rev().enumerate() {
                let found = next_free_place(&mut place, &own.tiles, height, SMALLEST);
                let at = if index < room { own.tiles.len() } else { 0 };
                own.tiles.insert(at, Tile::small(object, found));
            }
            if room > 0 {
                self.queue(own.id, TILES, Value::Bytes(write_tiles(&own.tiles)));
            }
        }
        // What a collection holds may have changed with nothing else.
        self.changes.set(self.changes.get() + 1);
        let before = {
            let state = self.state.borrow();
            if state.contexts == contexts && state.current.is_some() {
                let selected = !state.selected.is_empty();
                drop(state);
                if selected {
                    // Its lines are read again.
                    self.change(|_| {});
                }
                return self.load_previews();
            }
            state.current
        };
        let ids: BTreeSet<ObjectId> = contexts.iter().map(|context| context.id).collect();
        // One that was closed and comes back brings its views along.
        self.restored.borrow_mut().retain(|id| ids.contains(id));
        let current = before
            .filter(|id| ids.contains(id))
            .or_else(|| contexts.iter().max_by_key(|c| c.active).map(|c| c.id));
        self.change(|state| {
            state.contexts = contexts;
            state.current = current;
            let context = state.current().cloned();
            let exists = |id: &ObjectId| context.as_ref().is_some_and(|c| c.member(*id).is_some());
            state.selected.retain(exists);
        });
        self.load_previews();
    }

    /// Reads the contexts for the first time and makes the first ones.
    pub(crate) async fn prepare_contexts(self: &Rc<Self>) -> Reply<()> {
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        if let Ok(medium) = store.medium().await {
            self.change(|state| state.medium = Some(medium));
        }
        let mut contexts = self.load(&store).await?;
        if contexts.is_empty() {
            self.choose_language().await;
            self.create_first(&store).await?;
            contexts = self.load(&store).await?;
            self.change(|state| state.greeting = true);
        }
        self.take(contexts);
        self.log_larger();
        Ok(())
    }

    /// Says what was taken over from the store, for whoever watches a start.
    fn log_larger(&self) {
        let state = self.state.borrow();
        let tiles = state.contexts.iter().flat_map(|context| &context.tiles);
        let larger: Vec<_> = tiles.filter(|tile| tile.size() != SMALLEST).collect();
        for tile in larger {
            info!("a tile is {} x {}", tile.width, tile.height);
        }
    }

    /// The collections of a new store become contexts; a store without any
    /// gets an empty one.
    async fn create_first(&self, store: &Store) -> Reply<()> {
        let query = Query {
            kinds: [COLLECTION.into()].into(),
            limit: FIRST as u32,
            ..Query::default()
        };
        let collections = store.query(&query).await?;
        let texts = self.texts();
        let plane = self.plane_size();
        let message = texts.context_first();
        let transaction = store.begin(Origin::System, AUTHOR, message).await?;
        let transaction = transaction.into_client();
        let now = unix_time();
        for (index, collection) in collections.iter().enumerate() {
            let query = Query {
                collection: Some(collection.id),
                ..Query::default()
            };
            // Objects made together have no order but that of their names.
            let mut members = query_all(store, &query).await?;
            members.sort_by(|a, b| a.name.cmp(&b.name));
            let mut objects: Vec<ObjectId> = members.iter().map(|member| member.id).collect();
            let links = links_between(store, &objects).await?;
            // One that leads on to another collection is where to begin.
            let mut first = Vec::new();
            for id in &objects {
                let relations = store.relations(*id).await?;
                let leads = |r: &Relation| {
                    let other = if r.source == *id { r.target } else { r.source };
                    r.kind != CONTAINS && collections.iter().any(|c| c.id == other)
                };
                if relations.iter().any(leads) {
                    first.push(*id);
                }
            }
            objects.sort_by_key(|id| !first.contains(id));
            if index == 0 {
                // The next step from here, last and without lines.
                objects.extend(collections.iter().skip(1).map(|other| other.id));
            }
            let mut sized = Vec::with_capacity(objects.len());
            for id in &objects {
                let kind = match members.iter().find(|member| member.id == *id) {
                    Some(member) => &member.kind,
                    None => COLLECTION,
                };
                sized.push((*id, first_size(kind)));
            }
            let tiles = arrange(&sized, &links, plane);
            let properties = first_properties(index, now, &tiles);
            let name = short_name(&collection.name);
            let context = transaction.create(KIND, &name, &[], &properties).await?;
            for object in objects {
                transaction.relate(&contains(context, object)).await?;
            }
        }
        if collections.is_empty() {
            let properties = first_properties(0, now, &[]);
            let name = texts.context_start();
            transaction.create(KIND, name, &[], &properties).await?;
        }
        transaction.commit().await?;
        info!("made the first contexts");
        Ok(())
    }

    /// Follows the store as long as the component lives.
    pub(crate) async fn follow_store(self: Rc<Self>) {
        let storage = self.links.storage.clone();
        storage
            .serve(|store| {
                let shell = self.clone();
                async move {
                    let mut events = store.events();
                    shell.retry_previews();
                    if let Ok(medium) = store.medium().await {
                        shell.change(|state| state.medium = Some(medium));
                        shell.warn_medium();
                    }
                    loop {
                        match shell.load(&store).await {
                            Ok(contexts) if contexts.is_empty() => {
                                // Somebody has erased the last one.
                                let made = shell.create_first(&store).await;
                                if made.is_err() {
                                    sleep(RETRY).await;
                                }
                                continue;
                            }
                            Ok(contexts) => {
                                shell.take(contexts);
                                shell.sync_context().await;
                                shell.restore_views();
                            }
                            Err(error) if error.is_disconnected() => return,
                            Err(error) => {
                                warn!("cannot read the contexts: {error}");
                                sleep(RETRY).await;
                            }
                        }
                        if events.next().await.is_none() {
                            return;
                        }
                        // The rest of the same change.
                        let rest = async { while events.next().await.is_some() {} };
                        let _ = timeout(TOGETHER, rest).await;
                        // The store may have been opened again since.
                        if let Ok(medium) = store.medium().await
                            && shell.state.borrow().medium.as_ref() != Some(&medium)
                        {
                            shell.change(|state| state.medium = Some(medium));
                            shell.warn_medium();
                        }
                    }
                }
            })
            .await;
    }

    // ---- writing ------------------------------------------------------------

    /// Writes a property soon, only the last value of several.
    pub(crate) fn queue(&self, object: ObjectId, name: &'static str, value: Value) {
        self.pending.borrow_mut().insert((object, name), value);
        self.write.notify_one();
    }

    /// Writes what is queued, one transaction for each context.
    pub(crate) async fn run_writer(self: Rc<Self>) {
        loop {
            let next = self.pending.borrow().keys().next().map(|key| key.0);
            let Some(object) = next else {
                self.written.notify_all();
                self.write.notified().await;
                sleep(WRITE_DELAY).await;
                continue;
            };
            let values: Vec<(&'static str, Value)> = {
                let pending = self.pending.borrow();
                let own = pending.iter().filter(|((id, _), _)| *id == object);
                own.map(|((_, name), value)| (*name, value.clone()))
                    .collect()
            };
            match self.write_properties(object, &values).await {
                Err(error) if error.service() != Some(StoreError::NotFound) => {
                    warn!("a context was not written: {error}");
                    sleep(RETRY).await;
                }
                // Written, or the context is gone.
                _ => {
                    let mut pending = self.pending.borrow_mut();
                    for (name, value) in values {
                        if pending.get(&(object, name)) == Some(&value) {
                            pending.remove(&(object, name));
                        }
                    }
                }
            }
        }
    }

    async fn write_properties(&self, id: ObjectId, values: &[(&'static str, Value)]) -> Reply<()> {
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        let transaction = store.begin(Origin::System, AUTHOR, "").await?;
        let transaction = transaction.into_client();
        for (name, value) in values {
            let property = Property {
                name: (*name).into(),
                value: value.clone(),
            };
            transaction.set_property(id, &property).await?;
        }
        transaction.commit().await.map(drop)
    }

    /// Waits until everything is in the store, but not for ever.
    pub(crate) async fn flush(&self) {
        let done = async {
            while !self.pending.borrow().is_empty() {
                select(self.written.notified(), sleep(TOGETHER)).await;
            }
        };
        let _ = timeout(RETRY, done).await;
    }

    // ---- changing contexts --------------------------------------------------

    /// Goes to another context.
    pub fn switch(self: &Rc<Self>, id: ObjectId) {
        {
            let state = self.state.borrow();
            if state.current == Some(id) || state.context(id).is_none() {
                return;
            }
        }
        self.enter(id);
        self.spawn(|shell| async move {
            shell.sync_context().await;
        });
    }

    /// The desktop shows this context now.
    pub(crate) fn enter(self: &Rc<Self>, id: ObjectId) {
        let now = unix_time();
        self.change(|state| {
            state.current = Some(id);
            state.selected.clear();
            state.hint = None;
            if let Some(context) = state.contexts.iter_mut().find(|c| c.id == id) {
                Rc::make_mut(context).active = now;
            }
        });
        self.queue(id, ACTIVE, Value::Time(now));
        self.moved_on();
        self.load_previews();
    }

    /// To the next or previous one, in a circle.
    pub fn step(self: &Rc<Self>, forward: bool) {
        let next = {
            let state = self.state.borrow();
            let count = state.contexts.len();
            let at = state
                .contexts
                .iter()
                .position(|c| Some(c.id) == state.current);
            at.map(|at| {
                let next = if forward { at + 1 } else { at + count - 1 };
                state.contexts[next % count].id
            })
        };
        if let Some(next) = next {
            self.switch(next);
        }
    }

    pub fn switch_to(self: &Rc<Self>, index: usize) {
        let id = self.state.borrow().contexts.get(index).map(|c| c.id);
        if let Some(id) = id {
            self.switch(id);
        }
    }

    /// Puts a context at another place among the tabs.
    pub fn reorder(&self, id: ObjectId, to: usize) {
        let changed = self.change(|state| {
            let Some(from) = state.contexts.iter().position(|c| c.id == id) else {
                return Vec::new();
            };
            let context = state.contexts.remove(from);
            let to = to.min(state.contexts.len());
            state.contexts.insert(to, context);
            let mut changed = Vec::new();
            for (index, context) in state.contexts.iter_mut().enumerate() {
                let order = index as i64 + 1;
                if context.order != order {
                    Rc::make_mut(context).order = order;
                    changed.push((context.id, order));
                }
            }
            changed
        });
        for (id, order) in changed {
            self.queue(id, ORDER, Value::Int(order));
        }
    }

    // ---- objects on the plane -----------------------------------------------

    /// New places and sizes of tiles in the current context.
    pub fn place(self: &Rc<Self>, moved: &[Tile]) {
        let written = self.change(|state| {
            let current = state.current?;
            let context = state.contexts.iter_mut().find(|c| c.id == current)?;
            let context = Rc::make_mut(context);
            for tile in moved {
                // The one that was moved last is in front.
                context.tiles.retain(|other| other.object != tile.object);
                context.tiles.push(*tile);
            }
            Some((current, write_tiles(&context.tiles)))
        });
        if let Some((context, tiles)) = written {
            self.queue(context, TILES, Value::Bytes(tiles));
            for tile in moved.iter().filter(|tile| tile.size() != SMALLEST) {
                info!("a tile is {} x {}", tile.width, tile.height);
            }
        }
        self.load_previews();
    }

    /// Orders all tiles of the current context by their relations.
    pub fn arrange(self: &Rc<Self>) {
        let objects: Option<Vec<(ObjectId, (i32, i32))>> = {
            let state = self.state.borrow();
            let context = state.current();
            context.map(|c| {
                let size = |id| c.tiles.iter().find(|t| t.object == id).map(Tile::size);
                let members = c.members.iter().rev();
                members
                    .map(|m| (m.id, size(m.id).unwrap_or(SMALLEST)))
                    .collect()
            })
        };
        let Some(objects) = objects else { return };
        self.spawn(|shell| async move {
            let Some(store) = shell.links.storage.client().await else {
                return;
            };
            let ids: Vec<ObjectId> = objects.iter().map(|(id, _)| *id).collect();
            let links = links_between(&store, &ids).await.unwrap_or_default();
            let tiles = arrange(&objects, &links, shell.plane_size());
            shell.place(&tiles);
        });
    }

    /// Puts objects on the plane of a context, at a point of it or where there
    /// is room. Returns the token of the store that takes it back, `None` if
    /// all are there already.
    pub(crate) async fn add_objects(
        self: &Rc<Self>,
        context: ObjectId,
        objects: &[ObjectId],
        at: Option<(i32, i32)>,
    ) -> Reply<Option<u64>> {
        let (new, mut tiles) = {
            let state = self.state.borrow();
            let own = state.context(context);
            let own = own.ok_or(CallError::Service(StoreError::NotFound))?;
            let new: Vec<ObjectId> = objects
                .iter()
                .copied()
                .filter(|id| own.member(*id).is_none())
                .collect();
            (new, own.tiles.clone())
        };
        if new.is_empty() {
            return Ok(None);
        }
        let height = self.plane_size().1;
        let mut place = 0;
        for (index, object) in new.iter().enumerate() {
            // Where it was dropped, unless a larger tile is there.
            let dropped = at.filter(|_| index == 0).map(|(x, y)| {
                let at = (x.div_euclid(8) * 8, y.div_euclid(8) * 8);
                Tile::small(*object, at)
            });
            let covers = |new: &Tile| {
                let mut large = tiles.iter().filter(|t| t.size() != SMALLEST);
                large.any(|tile| overlaps(tile, new))
            };
            let tile = dropped.filter(|new| !covers(new)).unwrap_or_else(|| {
                let found = next_free_place(&mut place, &tiles, height, SMALLEST);
                Tile::small(*object, found)
            });
            tiles.push(tile);
        }
        // Before the relation, or the reading would choose the place.
        self.queue(context, TILES, Value::Bytes(write_tiles(&tiles)));
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        // What was read may be behind: an action has often put its new object
        // here already. Relating it again would rewrite that relation, and
        // the action could no longer be taken back.
        let mut unrelated = Vec::new();
        for object in new {
            let relations = store.relations(object).await?;
            let held = |r: &Relation| r.kind == CONTAINS && r.source == context;
            if !relations.iter().any(held) {
                unrelated.push(object);
            }
        }
        if unrelated.is_empty() {
            return Ok(None);
        }
        let texts = self.texts();
        let message = texts.context_added();
        let transaction = store.begin(Origin::User, AUTHOR, message).await?;
        let transaction = transaction.into_client();
        for object in &unrelated {
            transaction.relate(&contains(context, *object)).await?;
        }
        Ok(Some(transaction.commit().await?.undo))
    }

    /// Takes objects off the plane of a context. They stay in the store.
    pub(crate) async fn remove_objects(
        &self,
        context: ObjectId,
        objects: &[ObjectId],
    ) -> Reply<Option<u64>> {
        let own: Vec<ObjectId> = {
            let state = self.state.borrow();
            let context = state.context(context);
            let context = context.ok_or(CallError::Service(StoreError::NotFound))?;
            let is_member = |id: &ObjectId| context.member(*id).is_some();
            objects.iter().copied().filter(is_member).collect()
        };
        if own.is_empty() {
            return Ok(None);
        }
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        let texts = self.texts();
        let message = texts.context_removed();
        let transaction = store.begin(Origin::User, AUTHOR, message).await?;
        let transaction = transaction.into_client();
        for object in own {
            transaction.unrelate(context, object, CONTAINS).await?;
        }
        Ok(Some(transaction.commit().await?.undo))
    }

    /// A new object the user has asked for in this context appears in it.
    pub(crate) async fn adopt(self: &Rc<Self>, object: ObjectId, at: Option<(i32, i32)>) {
        let Some(context) = self.state.borrow().current else {
            return;
        };
        if let Err(error) = self.add_objects(context, &[object], at).await {
            self.problem(error.explain(self.locale()));
        }
    }

    pub(crate) async fn create_context(self: &Rc<Self>, name: &str) -> Reply<ObjectId> {
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        let last = {
            let state = self.state.borrow();
            state.contexts.iter().map(|c| c.order).max().unwrap_or(0)
        };
        let properties = [Property {
            name: ORDER.into(),
            value: Value::Int(last + 1),
        }];
        let created = store
            .create(KIND, name, &[], &properties, Origin::User, AUTHOR)
            .await?;
        // The caller may go there at once.
        let contexts = self.load(&store).await?;
        self.take(contexts);
        Ok(created.id)
    }

    /// Moves a context to Recovery or back. Its views go with it.
    pub(crate) async fn put_away(self: &Rc<Self>, id: ObjectId, away: bool) -> Reply<()> {
        if away {
            self.save_views();
            self.flush().await;
        }
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        store.set_recovery(id, away).await?;
        if away {
            self.close_views(id).await;
        }
        let contexts = self.load(&store).await?;
        if !contexts.is_empty() {
            self.take(contexts);
        }
        self.sync_context().await;
        self.restore_views();
        Ok(())
    }

    /// A name nobody has used yet, for a new context.
    pub fn free_name(&self) -> String {
        let t = self.texts();
        let state = self.state.borrow();
        let is_free = |name: &str| state.contexts.iter().all(|c| c.name != name);
        let first = t.context_new().to_string();
        if is_free(&first) {
            return first;
        }
        (2..)
            .map(|number| t.context_numbered(number))
            .find(|name| is_free(name))
            .unwrap_or(first)
    }

    /// Greets the user of a new system once.
    pub(crate) fn greet(&self) {
        if core::mem::take(&mut self.state.borrow_mut().greeting) {
            self.open(Opening::Greeting);
        }
    }
}

/// How large a tile of the first contexts is.
fn first_size(kind: &str) -> (i32, i32) {
    match kind {
        COLLECTION => FIRST_COLLECTION,
        kind if kind.starts_with("image/") => FIRST_PICTURE,
        kind if kind.starts_with("text/") => FIRST_NOTE,
        _ => SMALLEST,
    }
}

fn contains(context: ObjectId, object: ObjectId) -> Relation {
    Relation {
        source: context,
        target: object,
        kind: CONTAINS.into(),
        origin: Origin::User,
        confidence: 100,
        time: 0,
    }
}

fn first_properties(index: usize, now: i64, tiles: &[Tile]) -> Vec<Property> {
    let property = |name: &str, value| Property {
        name: name.into(),
        value,
    };
    let order = index as i64 + 1;
    Vec::from([
        property(ORDER, Value::Int(order)),
        // The first one is where the user was last.
        property(ACTIVE, Value::Time(now - order)),
        property(TILES, Value::Bytes(write_tiles(tiles))),
    ])
}

/// What a line says from where it comes from. That two things are related says
/// the line itself.
pub fn relation_name(kind: &str, locale: Locale) -> String {
    match kind {
        "related" | "related-to" => String::new(),
        kind => synordel_appkit::relation_name(kind, kind == CONTAINS, locale),
    }
}

impl Shell {
    /// Takes back a transaction of this component.
    pub(crate) async fn undo_in_store(&self, token: u64) -> Reply<()> {
        let store = self.links.storage.client().await;
        let store = store.ok_or(CallError::Disconnected)?;
        let undone = store.undo(token, Origin::User, AUTHOR, "").await;
        undone.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_tabs() {
        assert_eq!(
            short_name("Beispiel: Balkon bepflanzen"),
            "Balkon bepflanzen"
        );
        assert_eq!(short_name("Example: planting"), "Planting");
        assert_eq!(short_name("Erste Schritte"), "Erste Schritte");
        assert_eq!(short_name("Offen: "), "Offen: ");
        assert_eq!(short_name(""), "");
    }
}
