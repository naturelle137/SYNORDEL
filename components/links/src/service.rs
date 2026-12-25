use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_appkit::contracts::common::{ObjectId, Origin, Rect};
use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::compositor::Chooser;
use synordel_appkit::contracts::links::Links;
use synordel_appkit::contracts::links::links::{
    self, Context, EventSender, LinksError, MentionedByResult, Reference, Target,
};
use synordel_appkit::contracts::storage::object_store::{self, Access};
use synordel_appkit::contracts::storage::{ObjectInfo, ObjectStore, Query, Relation};
use synordel_appkit::contracts::{Contract, Subscribers};
use synordel_appkit::values::kind_matches;
use synordel_appkit::{Kit, Link, run_chooser};
use synordel_objects_ui::content;
use synordel_objects_ui::difference;
use synordel_objects_ui::draft::Draft;
use synordel_objects_ui::links as format;
use synordel_objects_ui::search::Wanted;
use synordel_rt::exec::{Either, join, select};
use synordel_rt::sync::Notify;
use synordel_rt::time::sleep;
use synordel_rt::{info, warn};

use crate::picker::{self, Choice, Entry, Picker};

/// The relation a choice makes, from the document to what was chosen.
pub const KIND: &str = "mentions";
/// Ids asked about at once, and ids of one text.
const ASKED: usize = 32;
const PRESENT: usize = 3000;
/// References in one answer.
const PAGE: usize = 20;
/// Characters of names and sentences in a reference.
const LONGEST: usize = 200;
/// Longest text searched for the sentence of a mention.
const MAX_TEXT: u64 = 1 << 20;
/// Objects looked at for a query.
const CANDIDATES: u32 = 300;
/// Ended grants remembered for one document.
const RETIRED: usize = 1000;
/// Changes of the store are told at most this often.
const PAUSE: Duration = Duration::from_millis(150);

struct Shared {
    kit: Kit,
    store: Link<ObjectStore>,
    components: Link<Components>,
    chooser: Link<Chooser>,
    /// Grants that ended because their text stopped mentioning them: undo and
    /// restoring a version bring them back. Forgotten with this component.
    retired: RefCell<BTreeMap<ObjectId, BTreeSet<ObjectId>>>,
    clients: Subscribers<EventSender>,
}

/// An open choice of one client.
#[derive(Default)]
struct Session {
    query: RefCell<String>,
    dismissed: Cell<bool>,
    changed: Notify,
}

struct Client {
    shared: Rc<Shared>,
    component: String,
    instance: u64,
    session: RefCell<Option<Rc<Session>>>,
}

fn failed<E: core::fmt::Debug>(error: E) -> LinksError {
    warn!("the store does not answer: {error:?}");
    LinksError::Store
}

fn shortened(text: &str) -> String {
    match text.char_indices().nth(LONGEST) {
        Some((at, _)) => alloc::format!("{}…", &text[..at]),
        None => text.into(),
    }
}

/// What the user may choose: their objects, and nothing of the system's own.
fn is_offered(info: &ObjectInfo) -> bool {
    let kind = info.kind.as_str();
    let container = matches!(kind, "system/collection" | "system/context");
    !info.recovery && (container || !(kind.starts_with("system/") || kind.starts_with("console/")))
}

impl Shared {
    async fn store(&self) -> Result<object_store::Client, LinksError> {
        self.store.client().await.ok_or(LinksError::Store)
    }

    async fn info(&self, id: ObjectId) -> Option<ObjectInfo> {
        self.store().await.ok()?.info(id).await.ok()
    }

    async fn relations(&self, id: ObjectId) -> Result<Vec<Relation>, LinksError> {
        let relations = self.store().await?.relations(id).await;
        relations.map_err(failed)
    }

    /// What `source` has been granted.
    async fn granted(&self, source: ObjectId) -> Result<Vec<Relation>, LinksError> {
        let mut relations = self.relations(source).await?;
        relations.retain(|r| r.source == source && r.kind == KIND);
        Ok(relations)
    }

    /// Records a grant; one that is there, also one the user made by hand,
    /// stays as it is.
    async fn grant(&self, source: ObjectId, target: ObjectId) -> Result<(), LinksError> {
        if self
            .granted(source)
            .await?
            .iter()
            .any(|r| r.target == target)
        {
            return Ok(());
        }
        let relation = Relation {
            source,
            target,
            kind: KIND.into(),
            origin: Origin::Application,
            confidence: 100,
            time: 0,
        };
        let related = self.store().await?.relate(&relation).await;
        related.map_err(failed)?;
        if let Some(retired) = self.retired.borrow_mut().get_mut(&source) {
            retired.remove(&target);
        }
        Ok(())
    }

    /// A collection or context the object is in.
    async fn place(&self, id: ObjectId) -> Option<String> {
        let relations = self.relations(id).await.ok()?;
        let parents = relations
            .iter()
            .filter(|r| r.target == id && r.kind == "contains");
        for parent in parents.take(4) {
            if let Some(info) = self.info(parent.source).await.filter(|i| !i.recovery) {
                return Some(shortened(&info.name));
            }
        }
        None
    }

    /// The objects for a query, `prefer` first.
    async fn candidates(
        &self,
        source: ObjectId,
        query: &str,
        prefer: Option<ObjectId>,
    ) -> Result<Vec<Entry>, LinksError> {
        let wanted = Wanted::new(query);
        let asked = Query {
            text: query.into(),
            limit: CANDIDATES,
            ..Query::default()
        };
        let found = self.store().await?.query(&asked).await.map_err(failed)?;
        let fits =
            |info: &ObjectInfo| info.id != source && is_offered(info) && wanted.covers(&info.name);
        let mut found: Vec<ObjectInfo> = found.into_iter().filter(|i| fits(i)).collect();
        if let Some(prefer) = prefer {
            match found.iter().position(|info| info.id == prefer) {
                Some(at) => {
                    let info = found.remove(at);
                    found.insert(0, info);
                }
                None => {
                    if let Some(info) = self.info(prefer).await.filter(|i| fits(i)) {
                        found.insert(0, info);
                    }
                }
            }
        }
        found.truncate(picker::ROWS);
        let mut entries = Vec::with_capacity(found.len());
        for info in found {
            entries.push(Entry {
                place: self.place(info.id).await,
                id: info.id,
                name: info.name,
                kind: info.kind,
            });
        }
        Ok(entries)
    }

    /// The text of an object as its editor shows it, with what is not a
    /// version yet.
    async fn text(&self, info: &ObjectInfo) -> Option<String> {
        let access = Access {
            read: true,
            write: false,
            delegate: false,
        };
        let store = self.store().await.ok()?;
        let object = store
            .open(info.id, access, "links")
            .await
            .ok()?
            .into_client();
        let text = content::text(&object, None, MAX_TEXT).await.ok()?;
        let draft = Draft::of(info).filter(|draft| draft.base == info.head);
        let drafted = draft.and_then(|draft| difference::apply(&text, &draft.change));
        Some(drafted.unwrap_or(text))
    }

    /// What mentions `id`, the last changed first.
    async fn referrers(&self, id: ObjectId) -> Result<Vec<ObjectInfo>, LinksError> {
        let mut referrers = Vec::new();
        for relation in self.relations(id).await? {
            if relation.target == id
                && relation.kind == KIND
                && let Some(info) = self.info(relation.source).await
                && !info.recovery
            {
                referrers.push(info);
            }
        }
        referrers.sort_by_key(|info| (core::cmp::Reverse(info.modified), info.id));
        Ok(referrers)
    }

    /// Shows the object: its window, or a new one of the application for its
    /// kind.
    async fn show(&self, info: &ObjectInfo) -> bool {
        if let Some(compositor) = self.chooser.client().await
            && compositor.focus_object(info.id).await == Ok(true)
        {
            return true;
        }
        let Some(components) = self.components.client().await else {
            return false;
        };
        let Ok(list) = components.list().await else {
            return false;
        };
        let opens = |patterns: &[String]| {
            patterns
                .iter()
                .any(|pattern| kind_matches(pattern, &info.kind))
        };
        let application = list.iter().find(|c| c.application && opens(&c.opens));
        match application {
            Some(application) => {
                let launched = components.launch(&application.id, Some(info.id), &[]).await;
                launched.is_ok()
            }
            None => false,
        }
    }
}

impl Client {
    async fn document(&self) -> Result<ObjectId, LinksError> {
        let components = self.shared.components.client().await;
        let components = components.ok_or(LinksError::Store)?;
        let document = components.document(&self.component, self.instance).await;
        document.map_err(failed)?.ok_or(LinksError::NoDocument)
    }

    /// Shows the popup until the user has chosen or dismissed it.
    async fn choose_in(
        &self,
        session: &Session,
        source: ObjectId,
        anchor: Rect,
        prefer: Option<ObjectId>,
        confirm: bool,
    ) -> Result<Option<Entry>, LinksError> {
        let shared = &self.shared;
        let choice = Rc::new(Choice {
            confirm,
            ..Choice::default()
        });
        // The query the entries belong to.
        let mut asked: Option<String> = None;
        loop {
            let query = session.query.borrow().clone();
            if session.dismissed.get() {
                return Ok(None);
            }
            if asked.as_ref() != Some(&query) {
                choice.set(shared.candidates(source, &query, prefer).await?);
                asked = Some(query);
                // More may have been typed meanwhile.
                continue;
            }
            if choice.entries.borrow().is_empty() && !confirm {
                session.changed.notified().await;
                continue;
            }
            info!("choice for {}", self.component);
            let popup = run_chooser(
                &shared.kit,
                &shared.chooser,
                (&self.component, self.instance),
                anchor,
                picker::size(choice.entries.borrow().len()),
                Picker(choice.clone()),
            );
            // Until the popup ends, or has nothing left to show.
            let narrowing = async {
                loop {
                    session.changed.notified().await;
                    if session.dismissed.get() {
                        return Ok(());
                    }
                    let query = session.query.borrow().clone();
                    if asked.as_ref() == Some(&query) {
                        continue;
                    }
                    choice.set(shared.candidates(source, &query, prefer).await?);
                    asked = Some(query);
                    if choice.entries.borrow().is_empty() && !confirm {
                        return Ok::<(), LinksError>(());
                    }
                }
            };
            match select(popup, narrowing).await {
                Either::First(ended) => {
                    if ended.is_err() {
                        warn!("no popup for {}", self.component);
                    }
                    return Ok(choice.chosen.take());
                }
                Either::Second(result) => result?,
            }
        }
    }
}

impl links::Server for Client {
    async fn choose(
        &self,
        _: &Context,
        anchor: Rect,
        query: String,
        prefer: Option<ObjectId>,
        confirm: bool,
    ) -> Result<Option<Target>, LinksError> {
        if self.session.borrow().is_some() {
            return Err(LinksError::Busy);
        }
        let session = Rc::new(Session::default());
        session.query.replace(query);
        self.session.replace(Some(session.clone()));
        let chosen = async {
            let source = self.document().await?;
            let entry = self
                .choose_in(&session, source, anchor, prefer, confirm)
                .await?;
            let Some(entry) = entry else {
                return Ok(None);
            };
            self.shared.grant(source, entry.id).await?;
            info!("linked for {}", self.component);
            Ok(Some(Target {
                id: entry.id,
                name: shortened(&entry.name),
                kind: shortened(&entry.kind),
                recovery: false,
            }))
        }
        .await;
        self.session.replace(None);
        chosen
    }

    async fn query(&self, _: &Context, text: String) {
        if let Some(session) = self.session.borrow().as_ref() {
            session.query.replace(text);
            session.changed.notify_one();
        }
    }

    async fn dismiss(&self, _: &Context) {
        if let Some(session) = self.session.borrow().as_ref() {
            session.dismissed.set(true);
            session.changed.notify_one();
        }
    }

    async fn mentions(
        &self,
        _: &Context,
        mut ids: Vec<ObjectId>,
    ) -> Result<Vec<Target>, LinksError> {
        let source = self.document().await?;
        ids.truncate(ASKED);
        let granted = self.shared.granted(source).await?;
        let mut targets = Vec::new();
        for id in ids {
            if granted.iter().any(|r| r.target == id)
                && let Some(info) = self.shared.info(id).await
            {
                targets.push(Target {
                    id,
                    name: shortened(&info.name),
                    kind: shortened(&info.kind),
                    recovery: info.recovery,
                });
            }
        }
        Ok(targets)
    }

    async fn present(&self, _: &Context, ids: Vec<ObjectId>) -> Result<(), LinksError> {
        let source = self.document().await?;
        let present: BTreeSet<ObjectId> = ids.into_iter().take(PRESENT).collect();
        let shared = &self.shared;
        let granted = shared.granted(source).await?;
        for relation in &granted {
            // Only what a choice has made; not what the user related by hand.
            if relation.origin != Origin::Application || present.contains(&relation.target) {
                continue;
            }
            let store = shared.store().await?;
            let ended = store.unrelate(source, relation.target, KIND).await;
            ended.map_err(failed)?;
            info!("a mention has ended");
            let mut retired = shared.retired.borrow_mut();
            let own = retired.entry(source).or_default();
            if own.len() < RETIRED {
                own.insert(relation.target);
            }
        }
        let back: Vec<ObjectId> = match shared.retired.borrow().get(&source) {
            Some(retired) => retired.intersection(&present).copied().collect(),
            None => Vec::new(),
        };
        for target in back {
            if shared.info(target).await.is_some() {
                shared.grant(source, target).await?;
            }
        }
        Ok(())
    }

    async fn mentioned_by(&self, _: &Context, skip: u32) -> Result<MentionedByResult, LinksError> {
        let source = self.document().await?;
        let referrers = self.shared.referrers(source).await?;
        let skip = skip as usize;
        let mut references = Vec::new();
        for info in referrers.iter().skip(skip).take(PAGE) {
            let text = self.shared.text(info).await;
            let sentence = text.and_then(|text| format::sentence(&text, &source, LONGEST));
            // Related by hand, or the text is a picture by now.
            references.push(Reference {
                id: info.id,
                name: shortened(&info.name),
                kind: shortened(&info.kind),
                sentence: sentence.unwrap_or_default(),
            });
        }
        Ok(MentionedByResult {
            references,
            more: referrers.len() > skip + PAGE,
        })
    }

    async fn open(&self, _: &Context, id: ObjectId) -> bool {
        let Ok(source) = self.document().await else {
            return false;
        };
        let Ok(relations) = self.shared.relations(source).await else {
            return false;
        };
        // Either end of a mention of this document, and nothing else.
        let known = relations.iter().any(|r| {
            r.kind == KIND
                && (r.source == source && r.target == id || r.target == source && r.source == id)
        });
        if !known {
            return false;
        }
        match self.shared.info(id).await {
            Some(info) if !info.recovery => self.shared.show(&info).await,
            _ => false,
        }
    }
}

/// Tells all clients that something is different, once for many changes.
async fn follow(shared: &Shared) {
    shared
        .store
        .serve(|store| async move {
            let mut events = store.events();
            shared.clients.emit(|client| client.changed());
            while events.next().await.is_some() {
                sleep(PAUSE).await;
                shared.clients.emit(|client| client.changed());
            }
        })
        .await;
}

/// Serves the contract until the component has to finish.
pub async fn run_service(kit: Kit) {
    let shared = Rc::new(Shared {
        store: kit.link("storage"),
        components: kit.link("components"),
        chooser: kit.link("chooser"),
        retired: RefCell::default(),
        clients: Subscribers::default(),
        kit,
    });
    let serving = shared.kit.startup().serve_clients(|client| {
        let shared = shared.clone();
        async move {
            if client.contract != Links::NAME {
                return Ok(());
            }
            let connection: synordel_appkit::contracts::Connection<Links> = client.channel.into();
            shared.clients.add(connection.events());
            let client = Client {
                shared,
                component: client.component,
                instance: client.instance,
                session: RefCell::default(),
            };
            links::serve(connection, client).await
        }
    });
    let following = follow(&shared);
    join(serving, following).await;
}
