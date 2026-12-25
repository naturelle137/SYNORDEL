//! What the commands need from the system.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::pin::Pin;

use synordel_appkit::contracts::actions::actions::AuditEntry;
use synordel_appkit::contracts::actions::{
    ActionDescriptor, ActionError, Actions, Effect, Mandate, Outcome,
};
use synordel_appkit::contracts::common::{ObjectId, Origin, Property};
use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::network::{NetworkActivity, OpenConnection, Usage};
use synordel_appkit::contracts::components::components::{Info, System};
use synordel_appkit::contracts::content::query_all;
use synordel_appkit::contracts::storage::object_store::{Access, Medium, Snapshot, Stats};
use synordel_appkit::contracts::storage::{
    ObjectInfo, ObjectStore, Query, Relation, StoreError, VersionInfo, data_object,
};
use synordel_appkit::{Explain, Kit, Link};
use synordel_i18n::Locale;
use synordel_idl::{CallError, Contract};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Notify;
use synordel_rt::time::{Duration, Instant};

pub type Answer<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;

/// Limits the user has set for this console.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    pub effect: Effect,
    pub scope: Option<ObjectId>,
    pub minutes: Option<u32>,
    pub budget: Option<u32>,
}

pub type ActionReport = Rc<dyn Fn(Rc<Vec<ActionDescriptor>>)>;

/// The services, with every error as a sentence for the user.
pub trait World {
    /// All objects that match, the newest first.
    fn objects(&self, query: Query) -> Answer<Vec<ObjectInfo>>;
    fn object(&self, id: ObjectId) -> Answer<ObjectInfo>;
    /// The beginning of the content, at most `limit` bytes.
    fn content(&self, id: ObjectId, limit: usize) -> Answer<Vec<u8>>;
    fn versions(&self, id: ObjectId) -> Answer<Vec<VersionInfo>>;
    fn relations(&self, id: ObjectId) -> Answer<Vec<Relation>>;
    fn components(&self) -> Answer<Vec<Info>>;
    fn network(&self) -> Answer<Vec<Usage>>;
    fn connections(&self) -> Answer<Vec<OpenConnection>>;
    fn system(&self) -> Answer<System>;
    fn log(&self, lines: u32) -> Answer<Vec<String>>;
    fn store(&self) -> Answer<(Stats, Medium)>;
    fn snapshots(&self) -> Answer<Vec<Snapshot>>;
    fn audit(&self, limit: u32) -> Answer<Vec<AuditEntry>>;
    fn preview(&self, action: &str, arguments: Vec<Property>) -> Answer<String>;
    fn invoke(&self, action: &str, arguments: Vec<Property>) -> Answer<Outcome>;
    fn undo(&self, token: u64) -> Answer<String>;
    /// Restricts all following actions, `None` lifts that again.
    fn limit(&self, limits: Option<Limits>) -> Answer<()>;
    /// Language of all sentences and names from now on.
    fn set_locale(&self, locale: Locale);
    /// Reports the actions now and after every change, without end.
    fn watch_actions(&self, report: ActionReport) -> Pin<Box<dyn Future<Output = ()>>>;
    /// Commands of earlier sessions, the oldest first.
    fn history(&self) -> Answer<Vec<String>>;
    /// Adds commands to those kept.
    fn remember(&self, lines: Vec<String>) -> Answer<()>;
}

/// Kind of the object with the commands of earlier sessions.
pub const HISTORY: &str = "console/history";
/// Commands kept, and their bytes: they are written with one message.
const KEPT: usize = 1000;
const KEPT_BYTES: usize = 48 << 10;
/// A longer command is not kept, it would push out all the others.
const LONGEST: usize = 4 << 10;
/// Objects a command works on at most.
const OBJECTS: usize = 20_000;
/// Bytes of one answer to `read`.
const PART: u32 = 48 * 1024;
const AUTHOR: &str = "console";

/// Actions with the limits of the user, if there are any.
struct Restricted {
    actions: <Actions as Contract>::Client,
    lease: u64,
}

struct Links {
    actions: Link<Actions>,
    store: Link<ObjectStore>,
    components: Link<Components>,
    network: Link<NetworkActivity>,
    restricted: RefCell<Option<Restricted>>,
}

pub struct Services {
    links: Rc<Links>,
    locale: Rc<Cell<Locale>>,
    /// The language has changed: the names of the actions are other ones.
    changed: Rc<Notify>,
}

type Failed<E> = CallError<E>;

/// A command waits for a service that is just starting again, but the user has
/// to be able to give up: whoever drops the future ends it.
async fn connected<C: Contract>(link: &Link<C>, locale: Locale) -> Result<C::Client, String> {
    let client = link.client().await;
    client.ok_or_else(|| Failed::<StoreError>::Disconnected.explain(locale))
}

impl Services {
    pub fn new(kit: &Kit) -> Services {
        Services {
            links: Rc::new(Links {
                actions: kit.link("actions"),
                store: kit.link("storage"),
                components: kit.link("components"),
                network: kit.link("activity"),
                restricted: RefCell::new(None),
            }),
            locale: Rc::default(),
            changed: Rc::default(),
        }
    }

    fn with<T: 'static, F>(&self, work: impl FnOnce(Rc<Links>, Locale) -> F) -> Answer<T>
    where
        F: Future<Output = Result<T, String>> + 'static,
    {
        Box::pin(work(self.links.clone(), self.locale.get()))
    }
}

impl Links {
    /// The connection that actions go through.
    async fn agent(&self, locale: Locale) -> Result<<Actions as Contract>::Client, String> {
        let restricted = self.restricted.borrow().as_ref().map(|r| r.actions.clone());
        let actions = match restricted {
            // Limits never vanish by themselves: without the service that
            // knows them nothing is allowed.
            Some(actions) => actions,
            None => connected(&self.actions, locale).await?,
        };
        let _ = actions.set_locale(locale.language.code());
        Ok(actions)
    }

    async fn open(&self, id: ObjectId, locale: Locale) -> Result<data_object::Client, String> {
        let access = Access {
            read: true,
            write: false,
            delegate: false,
        };
        let store = connected(&self.store, locale).await?;
        let object = store.open(id, access, AUTHOR).await;
        object
            .map(|object| object.into_client())
            .map_err(|error| error.explain(locale))
    }
}

async fn reason(
    actions: &<Actions as Contract>::Client,
    error: CallError<ActionError>,
    locale: Locale,
) -> String {
    let known = match error {
        CallError::Service(_) => actions.reason().await.unwrap_or_default(),
        _ => String::new(),
    };
    if known.is_empty() {
        error.explain(locale)
    } else {
        known
    }
}

/// The newest commands as the content of an object: one for each line.
fn encode(lines: &[String]) -> Vec<u8> {
    let mut size = 0;
    let short = lines.iter().rev().filter(|line| line.len() <= LONGEST);
    let newest = short.take(KEPT).take_while(|line| {
        size += line.len() + 1;
        size <= KEPT_BYTES
    });
    let newest: Vec<&String> = newest.collect();
    let mut content = String::new();
    for line in newest.into_iter().rev() {
        content.extend(line.chars().map(|c| if c.is_control() { ' ' } else { c }));
        content.push('\n');
    }
    content.into_bytes()
}

fn decode(content: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(content);
    let lines = text.lines().filter(|line| !line.is_empty());
    lines.map(String::from).collect()
}

async fn read_all(
    object: &data_object::Client,
    limit: usize,
) -> Result<Vec<u8>, CallError<StoreError>> {
    let mut content = Vec::new();
    while content.len() < limit {
        let part = object.read(content.len() as u64, PART).await?;
        if part.is_empty() {
            break;
        }
        content.extend_from_slice(&part);
    }
    content.truncate(limit);
    Ok(content)
}

fn history_query() -> Query {
    Query {
        kinds: Vec::from([String::from(HISTORY)]),
        limit: 1,
        ..Query::default()
    }
}

impl World for Services {
    fn objects(&self, query: Query) -> Answer<Vec<ObjectInfo>> {
        self.with(|links, locale| async move {
            let store = connected(&links.store, locale).await?;
            let found = query_all(&store, &query, OBJECTS).await;
            found.map_err(|error| error.explain(locale))
        })
    }

    fn object(&self, id: ObjectId) -> Answer<ObjectInfo> {
        self.with(move |links, locale| async move {
            let store = connected(&links.store, locale).await?;
            store.info(id).await.map_err(|error| error.explain(locale))
        })
    }

    fn content(&self, id: ObjectId, limit: usize) -> Answer<Vec<u8>> {
        self.with(move |links, locale| async move {
            let object = links.open(id, locale).await?;
            let content = read_all(&object, limit).await;
            content.map_err(|error| error.explain(locale))
        })
    }

    fn versions(&self, id: ObjectId) -> Answer<Vec<VersionInfo>> {
        self.with(move |links, locale| async move {
            let object = links.open(id, locale).await?;
            object
                .history()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn relations(&self, id: ObjectId) -> Answer<Vec<Relation>> {
        self.with(move |links, locale| async move {
            let store = connected(&links.store, locale).await?;
            store
                .relations(id)
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn components(&self) -> Answer<Vec<Info>> {
        self.with(|links, locale| async move {
            let components = connected(&links.components, locale).await?;
            let _ = components.set_locale(locale.language.code());
            components
                .list()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn network(&self) -> Answer<Vec<Usage>> {
        self.with(|links, locale| async move {
            let network = connected(&links.network, locale).await?;
            network
                .usage()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn connections(&self) -> Answer<Vec<OpenConnection>> {
        self.with(|links, locale| async move {
            let network = connected(&links.network, locale).await?;
            network
                .connections()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn system(&self) -> Answer<System> {
        self.with(|links, locale| async move {
            let components = connected(&links.components, locale).await?;
            components
                .system()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn log(&self, lines: u32) -> Answer<Vec<String>> {
        self.with(move |links, locale| async move {
            let components = connected(&links.components, locale).await?;
            components
                .log(lines)
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn store(&self) -> Answer<(Stats, Medium)> {
        self.with(|links, locale| async move {
            let store = connected(&links.store, locale).await?;
            let stats = store.stats().await.map_err(|error| error.explain(locale))?;
            let medium = store
                .medium()
                .await
                .map_err(|error| error.explain(locale))?;
            Ok((stats, medium))
        })
    }

    fn snapshots(&self) -> Answer<Vec<Snapshot>> {
        self.with(|links, locale| async move {
            let store = connected(&links.store, locale).await?;
            store
                .snapshots()
                .await
                .map_err(|error| error.explain(locale))
        })
    }

    fn audit(&self, limit: u32) -> Answer<Vec<AuditEntry>> {
        self.with(move |links, locale| async move {
            let actions = links.agent(locale).await?;
            match actions.audit(limit).await {
                Ok(entries) => Ok(entries),
                Err(error) => Err(reason(&actions, error, locale).await),
            }
        })
    }

    fn preview(&self, action: &str, arguments: Vec<Property>) -> Answer<String> {
        let action = String::from(action);
        self.with(move |links, locale| async move {
            let actions = links.agent(locale).await?;
            match actions.preview(&action, &arguments).await {
                Ok(sentence) => Ok(sentence),
                Err(error) => Err(reason(&actions, error, locale).await),
            }
        })
    }

    fn invoke(&self, action: &str, arguments: Vec<Property>) -> Answer<Outcome> {
        let action = String::from(action);
        self.with(move |links, locale| async move {
            let actions = links.agent(locale).await?;
            match actions.invoke_when_agreed(&action, &arguments).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => Err(reason(&actions, error, locale).await),
            }
        })
    }

    fn undo(&self, token: u64) -> Answer<String> {
        self.with(move |links, locale| async move {
            let actions = links.agent(locale).await?;
            match actions.undo(token).await {
                Ok(sentence) => Ok(sentence),
                Err(error) => Err(reason(&actions, error, locale).await),
            }
        })
    }

    fn limit(&self, limits: Option<Limits>) -> Answer<()> {
        self.with(move |links, locale| async move {
            let actions = connected(&links.actions, locale).await?;
            let _ = actions.set_locale(locale.language.code());
            let restricted = match limits {
                None => None,
                Some(limits) => {
                    let expires = limits.minutes.map_or(0, |minutes| {
                        (Instant::now() + Duration::from_secs(u64::from(minutes) * 60)).0
                    });
                    let mandate = Mandate {
                        holder: crate::texts::Texts::new(locale).name().into(),
                        actions: Vec::from([String::from("*")]),
                        scope: limits.scope,
                        max_effect: limits.effect,
                        expires,
                        budget: limits.budget.unwrap_or(0),
                    };
                    match actions.delegate(&mandate).await {
                        Ok(given) => Some(Restricted {
                            actions: given.actions.into_client(),
                            lease: given.lease,
                        }),
                        Err(error) => return Err(reason(&actions, error, locale).await),
                    }
                }
            };
            let before = links.restricted.replace(restricted);
            if let Some(before) = before {
                // Ends with its connection anyway.
                let _ = actions.revoke(before.lease).await;
            }
            Ok(())
        })
    }

    fn set_locale(&self, locale: Locale) {
        if self.locale.replace(locale) != locale {
            self.changed.notify_one();
        }
    }

    fn watch_actions(&self, report: ActionReport) -> Pin<Box<dyn Future<Output = ()>>> {
        let (links, changed) = (self.links.clone(), self.changed.clone());
        let locale = self.locale.clone();
        Box::pin(async move {
            let follow = |actions: <Actions as Contract>::Client| {
                let (report, changed, locale) = (report.clone(), changed.clone(), locale.clone());
                async move {
                    let mut events = actions.events();
                    loop {
                        let _ = actions.set_locale(locale.get().language.code());
                        let Ok(list) = actions.list().await else {
                            return;
                        };
                        report(Rc::new(list));
                        let next = select(events.next(), changed.notified()).await;
                        if let Either::First(None) = next {
                            return;
                        }
                    }
                }
            };
            links.actions.serve(follow).await;
        })
    }

    fn history(&self) -> Answer<Vec<String>> {
        self.with(|links, locale| async move {
            let store = connected(&links.store, locale).await?;
            let found = store.query(&history_query()).await;
            let found = found.map_err(|error| error.explain(locale))?;
            let Some(object) = found.first() else {
                return Ok(Vec::new());
            };
            let object = links.open(object.id, locale).await?;
            let content = read_all(&object, 1 << 20).await;
            content
                .map(|content| decode(&content))
                .map_err(|error| error.explain(locale))
        })
    }

    fn remember(&self, lines: Vec<String>) -> Answer<()> {
        self.with(|links, locale| async move {
            let explain = |error: CallError<StoreError>| error.explain(locale);
            let store = connected(&links.store, locale).await?;
            let found = store.query(&history_query()).await.map_err(explain)?;
            let Some(object) = found.first() else {
                let name = crate::texts::Texts::new(locale).history_name();
                let content = encode(&lines);
                let origin = Origin::Application;
                let created = store.create(HISTORY, name, &content, &[], origin, AUTHOR);
                return created.await.map(drop).map_err(explain);
            };
            let access = Access {
                read: true,
                write: true,
                delegate: false,
            };
            let opened = store.open(object.id, access, AUTHOR).await;
            let object = opened.map_err(explain)?.into_client();
            // Another console may write at the same moment.
            for _ in 0..4 {
                let base = object.info().await.map_err(explain)?.head;
                let mut all = decode(&read_all(&object, 1 << 20).await.map_err(explain)?);
                all.extend(lines.iter().cloned());
                match object.commit(base, &encode(&all), "").await {
                    Err(CallError::Service(StoreError::Conflict)) => continue,
                    result => return result.map(drop).map_err(explain),
                }
            }
            Err(StoreError::Conflict.explain(locale))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_is_one_command_for_each_line() {
        let lines = Vec::from([String::from("objects \"a\nb\""), String::from("count")]);
        assert_eq!(decode(&encode(&lines)), ["objects \"a b\"", "count"]);
        assert_eq!(decode(b"\xff\n\n x"), ["\u{fffd}", " x"]);
    }

    #[test]
    fn the_history_always_fits_into_a_message() {
        let line = |number: usize, length: usize| format!("{number:04}{}", "x".repeat(length - 4));
        let long: Vec<String> = (0..1500).map(|number| line(number, 100)).collect();
        let content = encode(&long);
        assert!(content.len() <= KEPT_BYTES);
        let kept = decode(&content);
        // The newest ones, and as many as there is room for.
        assert_eq!(kept.len(), KEPT_BYTES / 101);
        assert_eq!(kept[..], long[1500 - kept.len()..]);

        let short: Vec<String> = (0..1500).map(|number| line(number, 8)).collect();
        assert_eq!(decode(&encode(&short))[..], short[500..]);

        // One endless command does not push out the others.
        let mut mixed = short[..3].to_vec();
        mixed.insert(1, line(0, 70_000));
        assert_eq!(decode(&encode(&mixed))[..], short[..3]);
    }
}
