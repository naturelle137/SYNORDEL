//! What the interpreters see: an index of all objects and the catalogue of
//! actions, both kept up to date by events.

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::actions::Actions;
use synordel_contracts::common::ObjectId;
use synordel_contracts::content::query_all;
use synordel_contracts::storage::object_store::Access;
use synordel_contracts::storage::object_store::{self, Event};
use synordel_contracts::storage::{ObjectStore, Query, StoreError};
use synordel_i18n::Language;
use synordel_interpreter::{COLLECTION, Catalogue, Index, Knowledge, Search};
use synordel_rt::sync::Notify;
use synordel_rt::{Service, Startup, exec, time, warn};

/// Objects in the index; of more, the ones changed last.
const MAX_OBJECTS: u32 = 50_000;
/// More changes at once than this are read as a whole.
const MANY: usize = 400;
/// Changes often come in groups.
const PAUSE: Duration = Duration::from_millis(5);
/// How long an interpretation waits for changes that were just made. Normally
/// some milliseconds; an answer from an old index is worse than a late one.
const SETTLE: Duration = Duration::from_secs(3);
/// Objects a search by content can find.
const MOST_FOUND: usize = 1000;

type Reply<T> = Result<T, CallError<StoreError>>;

pub struct World {
    storage: Rc<Service<ObjectStore>>,
    index: RefCell<Index>,
    /// By language.
    catalogues: [RefCell<Rc<Catalogue>>; 2],
    pending: RefCell<BTreeSet<ObjectId>>,
    /// Everything has to be read again.
    stale: Cell<bool>,
    busy: Cell<bool>,
    more: Notify,
    settled: Notify,
}

impl World {
    pub fn new(storage: Rc<Service<ObjectStore>>) -> World {
        World {
            storage,
            index: RefCell::default(),
            catalogues: Default::default(),
            pending: RefCell::default(),
            stale: Cell::new(true),
            busy: Cell::new(false),
            more: Notify::new(),
            settled: Notify::new(),
        }
    }

    pub fn catalogue(&self, language: Language) -> Rc<Catalogue> {
        self.catalogues[language as usize].borrow().clone()
    }

    /// The first `most` characters of the content, on one line.
    pub async fn text(&self, id: ObjectId, most: usize) -> String {
        let Ok(store) = self.storage.client().await else {
            return String::new();
        };
        let access = Access {
            read: true,
            ..Access::default()
        };
        let Ok(data) = store.open(id, access, "intent").await else {
            return String::new();
        };
        let data = data.into_client();
        let bytes = data.read(0, 4 * most as u32).await.unwrap_or_default();
        // The last character may be cut off.
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_end_matches(char::REPLACEMENT_CHARACTER);
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        line.chars().take(most).collect()
    }

    pub fn index(&self) -> core::cell::Ref<'_, Index> {
        self.index.borrow()
    }

    /// Waits until known changes are part of the index, but not for long.
    pub async fn settle(&self) {
        let quiet = async {
            while self.stale.get() || self.busy.get() || !self.pending.borrow().is_empty() {
                self.settled.notified().await;
            }
        };
        let _ = time::timeout(SETTLE, quiet).await;
    }

    /// Until there are objects and actions to understand anything with.
    pub async fn prepare(&self) {
        while self.stale.get()
            || self.busy.get()
            || self
                .catalogues
                .iter()
                .any(|known| known.borrow().actions.is_empty())
        {
            self.settled.notified().await;
        }
    }

    // ---- objects ------------------------------------------------------------

    /// Follows the store, also over its restarts.
    pub async fn follow_store(&self) {
        loop {
            let Ok(store) = self.storage.available().await else {
                return;
            };
            self.stale.set(true);
            let mut events = store.events();
            let listen = async {
                self.more.notify_one();
                while let Some(event) = events.next().await {
                    let Event::Changed { id, .. } = event;
                    // An id of zeros: some events are missing.
                    if id == ObjectId::default() {
                        self.stale.set(true);
                    } else {
                        self.pending.borrow_mut().insert(id);
                    }
                    self.more.notify_one();
                }
            };
            exec::select(listen, self.update(&store)).await;
            // From now on the index is old, not only when the store is back.
            self.stale.set(true);
            self.busy.set(false);
            time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn update(&self, store: &object_store::Client) {
        loop {
            self.more.notified().await;
            time::sleep(PAUSE).await;
            let pending = self.pending.take();
            let everything = self.stale.replace(false) || pending.len() > MANY;
            self.busy.set(true);
            let result = match everything {
                true => self.read_all(store).await,
                false => self.read(store, pending).await,
            };
            self.busy.set(false);
            if let Err(error) = result
                && !error.is_disconnected()
            {
                warn!("the objects cannot be read: {error}");
                self.stale.set(true);
                time::sleep(Duration::from_secs(1)).await;
                self.more.notify_one();
            }
            self.settled.notify_all();
        }
    }

    async fn read_all(&self, store: &object_store::Client) -> Reply<()> {
        let query = Query {
            include_recovery: true,
            limit: MAX_OBJECTS,
            ..Query::default()
        };
        let mut index = Index::default();
        let mut collections = Vec::new();
        for object in &query_all(store, &query, usize::MAX).await? {
            index.insert(object);
            if object.kind == COLLECTION {
                collections.push(object.id);
            }
        }
        for collection in collections {
            if let Some(members) = members(store, collection).await? {
                index.set_members(collection, members);
            }
        }
        self.index.replace(index);
        Ok(())
    }

    async fn read(&self, store: &object_store::Client, changed: BTreeSet<ObjectId>) -> Reply<()> {
        for id in changed {
            let info = match store.info(id).await {
                Ok(info) => info,
                Err(CallError::Service(StoreError::NotFound)) => {
                    self.index.borrow_mut().remove(id);
                    continue;
                }
                Err(error) => return Err(error),
            };
            let members = match info.kind == COLLECTION {
                true => members(store, id).await?,
                false => None,
            };
            let mut index = self.index.borrow_mut();
            index.insert(&info);
            if let Some(members) = members {
                index.set_members(id, members);
            }
        }
        Ok(())
    }

    // ---- actions ------------------------------------------------------------

    /// Follows the list of actions in one language.
    pub async fn follow_actions(&self, startup: &Startup, language: Language) {
        // A connection of its own, because the language belongs to it.
        let service = startup.service::<Actions>("actions");
        loop {
            let Ok(actions) = service.available().await else {
                return;
            };
            let mut events = actions.events();
            let _ = actions.set_locale(language.code());
            loop {
                match actions.list().await {
                    Ok(all) => {
                        let catalogue = Catalogue::new(all);
                        if language == Language::German {
                            for problem in &catalogue.problems {
                                warn!("phrase of {problem}");
                            }
                        }
                        self.catalogues[language as usize].replace(Rc::new(catalogue));
                        self.settled.notify_all();
                    }
                    Err(error) if error.is_disconnected() => break,
                    Err(error) => warn!("the actions cannot be read: {error}"),
                }
                if events.next().await.is_none() {
                    break;
                }
            }
            time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Members of a collection, `None` if it is gone.
async fn members(
    store: &object_store::Client,
    collection: ObjectId,
) -> Reply<Option<BTreeSet<ObjectId>>> {
    let query = Query {
        collection: Some(collection),
        include_recovery: true,
        limit: MAX_OBJECTS,
        ..Query::default()
    };
    match query_all(store, &query, usize::MAX).await {
        Ok(found) => Ok(Some(found.iter().map(|object| object.id).collect())),
        Err(CallError::Service(StoreError::NotFound)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The world as one interpretation sees it.
pub struct View<'a> {
    pub world: &'a World,
    pub catalogue: Rc<Catalogue>,
}

impl Knowledge for View<'_> {
    fn look<R>(&self, with: impl FnOnce(&Index, &Catalogue) -> R) -> R {
        with(&self.world.index.borrow(), &self.catalogue)
    }

    async fn search(&self, wanted: &Search) -> Vec<ObjectId> {
        let query = Query {
            text: wanted.text.clone(),
            whole_words: wanted.whole,
            limit: MOST_FOUND as u32,
            ..Query::default()
        };
        let Ok(store) = self.world.storage.client().await else {
            return Vec::new();
        };
        match query_all(&store, &query, MOST_FOUND).await {
            Ok(found) => found
                .iter()
                .map(|object| object.id)
                .take(MOST_FOUND)
                .collect(),
            Err(error) => {
                warn!("the search in the contents failed: {error}");
                Vec::new()
            }
        }
    }
}
