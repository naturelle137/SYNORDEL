//! `synordel.system.Settings`: the user's configuration.
//!
//! All settings together are one object of kind `system/configuration` in the
//! store, so every change is a version that can be seen and restored; when an
//! older version is restored from outside, the settings follow. Until the
//! store is there, the defaults apply and nothing can be changed. The service
//! only keeps and announces values: the desktop applies them (theme, language,
//! layout, scale, motion), every other component follows the event `changed`.
#![no_std]

extern crate alloc;

mod definition;
mod document;

use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;

use synordel_contracts::common::{ObjectId, Origin, Value};
use synordel_contracts::content::fetch;
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings::{self, Context, EventSender, Setting, SettingsError};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Query, StoreError, data_object};
use synordel_contracts::{CallError, Connection, Contract, ServeError, Subscribers};
use synordel_i18n::Locale;
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::{Service as Remote, Startup, exec, info, time, warn};

use document::Document;

pub const KIND: &str = "system/configuration";
const NAME: &str = "Configuration";
/// The configuration is some hundred bytes; more is not one.
const MAX_SIZE: u64 = 64 << 10;
/// How long the system waits for the stored settings before it starts with the
/// defaults.
const PATIENCE: Duration = Duration::from_secs(1);
/// Longest time a change may take.
const LIMIT: Duration = Duration::from_secs(5);
/// Attempts when somebody else changes the object at the same time.
const ATTEMPTS: usize = 4;

struct Service {
    document: RefCell<Document>,
    object: RefCell<Option<ObjectId>>,
    storage: Remote<ObjectStore>,
    /// One change after the other.
    writing: Mutex<()>,
    clients: Subscribers<EventSender>,
    /// The stored settings have been read, or there are none.
    loaded: Notify,
}

fn failure(error: CallError<StoreError>) -> SettingsError {
    warn!("the store refuses the configuration: {error}");
    SettingsError::Storage
}

impl Service {
    fn value(&self, key: &str, definition: &definition::Definition) -> Value {
        let document = self.document.borrow();
        let stored = document.values.get(key);
        // A damaged or outdated value must not reach anybody.
        stored
            .and_then(|value| definition.accept(value))
            .unwrap_or_else(|| definition.default())
    }

    fn locale(&self) -> Locale {
        let key = "general.locale";
        match definition::find(key).map(|d| self.value(key, d)) {
            Some(Value::Text(tag)) => Locale::from_tag(&tag),
            _ => Locale::default(),
        }
    }

    /// All settings there are: the fixed ones and the stored volumes of
    /// components.
    fn keys(&self) -> impl Iterator<Item = String> + use<> {
        let fixed = definition::ALL.iter().map(|d| String::from(d.key));
        let document = self.document.borrow();
        let stored = document.values.keys();
        let stored = stored.filter(|key| definition::is_component_volume(key));
        fixed.chain(stored.cloned().collect::<Vec<_>>())
    }

    /// Takes over a document and announces what is different.
    fn replace(&self, new: Document) {
        let mut keys: BTreeSet<String> = self.keys().collect();
        let others = new.values.keys();
        keys.extend(
            others
                .filter(|key| definition::is_component_volume(key))
                .cloned(),
        );
        let value = |key: &String| definition::find(key).map(|d| self.value(key, d));
        let before: Vec<Option<Value>> = keys.iter().map(value).collect();
        self.document.replace(new);
        for (key, before) in keys.iter().zip(before) {
            if let Some(after) = value(key).filter(|after| before.as_ref() != Some(after)) {
                self.clients.emit(|client| client.changed(key, &after));
            }
        }
    }

    /// The object, if there is one. With several (a duplicate, a branch of a
    /// restored store) the oldest one counts.
    async fn find(
        &self,
        store: &object_store::Client,
    ) -> Result<Option<ObjectInfo>, CallError<StoreError>> {
        let query = Query {
            kinds: Vec::from([KIND.into()]),
            ..Query::default()
        };
        let found = store.query_page(&query, 0).await?.objects;
        Ok(found
            .into_iter()
            .min_by_key(|object| (object.created, object.id)))
    }

    /// Reads the current state; the version it belongs to is the base of the
    /// next change.
    async fn load(
        &self,
        store: &object_store::Client,
    ) -> Result<Option<(data_object::Client, ObjectInfo)>, CallError<StoreError>> {
        let Some(found) = self.find(store).await? else {
            self.object.replace(None);
            self.replace(Document::default());
            return Ok(None);
        };
        let access = Access {
            read: true,
            write: true,
            delegate: false,
        };
        let object = store
            .open(found.id, access, "settings")
            .await?
            .into_client();
        // Between both answers there may be a new version; its content then
        // belongs to a newer head, and the change is refused and repeated.
        let info = object.info().await?;
        let (data, size) = fetch(&object, Some(info.head), 16 * MAX_SIZE).await?;
        // Of one that is longer only the beginning counts.
        let mut bytes = alloc::vec![0; size.min(MAX_SIZE) as usize];
        match data {
            Some(data) => data.read(0, &mut bytes).map_err(CallError::Kernel)?,
            None => bytes = object.read(0, MAX_SIZE as u32).await?,
        }
        self.object.replace(Some(info.id));
        self.replace(Document::parse(&String::from_utf8_lossy(&bytes)));
        Ok(Some((object, info)))
    }

    async fn store_change(
        &self,
        key: &str,
        definition: &definition::Definition,
        value: Value,
        author: &str,
    ) -> Result<(), SettingsError> {
        let _guard = self.writing.lock().await;
        let message = definition.change(&value, self.locale());
        for _ in 0..ATTEMPTS {
            let store = self.storage.client().await;
            let store = store.map_err(|_| SettingsError::Storage)?;
            let current = self.load(&store).await.map_err(failure)?;
            if self.value(key, definition) == value {
                return Ok(());
            }
            let mut new = self.document.borrow().clone();
            if value == definition.default() {
                new.values.remove(key);
            } else {
                new.values.insert(key.into(), value.clone());
            }
            let content = new.text();
            let result = match current {
                Some((object, info)) => object
                    .commit(info.head, content.as_bytes(), &message)
                    .await
                    .map(|_| info.id),
                None => {
                    let origin = Origin::User;
                    let content = content.as_bytes();
                    store
                        .create(KIND, NAME, content, &[], origin, author)
                        .await
                        .map(|info| info.id)
                }
            };
            match result {
                Ok(id) => {
                    self.object.replace(Some(id));
                    self.replace(new);
                    return Ok(());
                }
                Err(CallError::Service(StoreError::Conflict)) => {}
                Err(error) => return Err(failure(error)),
            }
        }
        warn!("the configuration changes all the time");
        Err(SettingsError::Storage)
    }

    /// Follows the object in the store, also after a restart of the store.
    async fn follow(&self) {
        loop {
            let Ok(store) = self.storage.available().await else {
                // The manifest has no store for us.
                self.loaded.notify_one();
                return;
            };
            let mut events = store.events();
            {
                let _guard = self.writing.lock().await;
                if let Err(error) = self.load(&store).await {
                    warn!("the configuration cannot be read, using the last known: {error}");
                }
            }
            self.loaded.notify_one();
            while let Some(event) = events.next().await {
                let object_store::Event::Changed { id, .. } = event;
                let known = *self.object.borrow();
                // An id of zeros: some events are missing.
                if id != ObjectId::default() && known.is_some_and(|known| known != id) {
                    continue;
                }
                // Ours, or it may be the first one of its kind. A change of our
                // own is over when the lock is free, and reads as no change.
                let _guard = self.writing.lock().await;
                let ours = match known {
                    Some(_) => true,
                    None if id == ObjectId::default() => true,
                    None => store.info(id).await.is_ok_and(|info| info.kind == KIND),
                };
                if ours && let Err(error) = self.load(&store).await {
                    warn!("the configuration cannot be read, using the last known: {error}");
                }
            }
            // The next connection must not come from a store that just ended.
            time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// One client.
struct Client {
    service: Rc<Service>,
    component: String,
    locale: RefCell<Option<Locale>>,
}

impl settings::Server for Client {
    async fn all(&self, _: &Context) -> Vec<Setting> {
        let locale = self.locale.borrow().unwrap_or(self.service.locale());
        let describe = |key: String| {
            let definition = definition::find(&key)?;
            let value = self.service.value(&key, definition);
            Some(definition.describe(&key, value, locale))
        };
        self.service.keys().filter_map(describe).collect()
    }

    async fn get(&self, _: &Context, key: String) -> Result<Value, SettingsError> {
        let definition = definition::find(&key).ok_or(SettingsError::UnknownKey)?;
        Ok(self.service.value(&key, definition))
    }

    async fn set(&self, _: &Context, key: String, value: Value) -> Result<(), SettingsError> {
        let definition = definition::find(&key).ok_or(SettingsError::UnknownKey)?;
        let value = definition.accept(&value).ok_or(SettingsError::BadValue)?;
        let change = self
            .service
            .store_change(&key, definition, value.clone(), &self.component);
        match time::timeout(LIMIT, change).await {
            Ok(Ok(())) => {
                info!("{key} changed by {}", self.component);
                Ok(())
            }
            Ok(Err(error)) => Err(error),
            Err(_) => {
                warn!("the store does not answer");
                Err(SettingsError::Storage)
            }
        }
    }

    async fn set_locale(&self, _: &Context, locale: String) {
        self.locale.replace(Some(Locale::from_tag(&locale)));
    }
}

/// The component. Grants: `storage`, the object store.
pub async fn run(startup: Startup) {
    let service = Rc::new(Service {
        document: RefCell::default(),
        object: RefCell::default(),
        storage: startup.service("storage"),
        writing: Mutex::new(()),
        clients: Subscribers::default(),
        loaded: Notify::new(),
    });
    let loaded = service.loaded.notified();
    let follower = service.clone();
    let _following = exec::spawn(async move { follower.follow().await }).cancel_on_drop();
    if time::timeout(PATIENCE, loaded).await.is_err() {
        warn!("no object store yet, starting with the defaults");
    }
    startup
        .serve_clients(|client| {
            let service = service.clone();
            async move { serve(service, client).await }
        })
        .await;
}

async fn serve(service: Rc<Service>, client: synordel_rt::Incoming) -> Result<(), ServeError> {
    if client.contract != Settings::NAME {
        return Ok(());
    }
    let connection: Connection<Settings> = client.channel.into();
    service.clients.add(connection.events());
    let client = Client {
        service,
        component: client.component,
        locale: RefCell::new(None),
    };
    settings::serve(connection, client).await
}
