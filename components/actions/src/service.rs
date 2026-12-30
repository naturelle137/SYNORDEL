//! `synordel.system.Actions` and `synordel.system.Consent`.
//!
//! Every call takes the same way: find the action, check the arguments, check
//! the mandate (action, effect, scope), ask for consent if nothing can bring
//! it back, take it from the budget, carry it out, write it down.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_action_kit::{
    Arguments, DEFAULT_LOCALE, Failure, MAX_LINES, Names, check, fill, follow_locale, further,
    kind_matches, quote,
};
use synordel_contracts::actions::actions::{self, AuditEntry, DelegateResult};
use synordel_contracts::actions::consent::{self, Request};
use synordel_contracts::actions::{
    ActionDescriptor, ActionError, ActionProvider, Actions, Consent, Effect, Mandate, Outcome,
};
use synordel_contracts::common::{ObjectId, Origin, Property, Value, ValueType};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::Info;
use synordel_contracts::settings::Settings;
use synordel_contracts::storage::{ObjectInfo, ObjectStore, StoreError};
use synordel_contracts::{CallError, ClientEnd, Connection, Contract, ServeError, Subscribers};
use synordel_i18n::Locale;
use synordel_rt::exec::Either;
use synordel_rt::sync::Mutex;
use synordel_rt::time::Instant;
use synordel_rt::{Incoming, Service, Startup, exec, info, time, warn};

use crate::Texts;
use crate::alike;
use crate::audit::{self, Audit, Entry};
use crate::call::{Call, Done, store_failure};
use crate::catalogue;
use crate::consent::Consents;
use crate::export::Export;
use crate::import::Import;
use crate::mandate::{Node, Refusal};
use crate::media::Media;
use crate::network::Network;
use crate::objects::Objects;
use crate::policy;
use crate::registry::{Provider, Registry, unknown};
use crate::system::System;
use crate::tasks::Tasks;
use crate::undo::{Obstacle, Undo};

/// Objects of a question whose names are told apart.
const MAX_NAMED: usize = 20;
/// Steps whose undoing is told one by one.
const MAX_TOLD: usize = 8;
/// Entries one request can get; they have to fit into a message.
const MAX_AUDIT: usize = 100;
/// Delegations of one client that are not revoked.
const MAX_LEASES: usize = 256;

/// What all clients share.
pub struct Hub {
    storage: Rc<Service<ObjectStore>>,
    components: Rc<Service<Components>>,
    settings: Rc<Service<Settings>>,
    objects: Objects,
    system: System,
    import: Import,
    export: Export,
    tasks: Tasks,
    network: Network,
    media: Media,
    registry: Registry,
    audit: Audit,
    /// What `system.undo` could not take back: who asked, 0 for the user, and
    /// the group of the entries. It goes on with what was before, until there
    /// is something new.
    stuck: RefCell<BTreeSet<(u64, u64)>>,
    consents: Consents,
    /// Language and time zone of the user.
    locale: Cell<Locale>,
    clients: Subscribers<actions::EventSender>,
    desktop: Subscribers<consent::EventSender>,
    last: Cell<u64>,
}

/// Who carries out an action.
enum Source {
    Objects,
    System,
    Import,
    Export,
    Tasks,
    Network,
    Media,
    Undo,
    Provider(Rc<Provider>),
}

impl Hub {
    pub fn new(startup: &Startup) -> Rc<Hub> {
        let storage = Rc::new(startup.service("storage"));
        let components = Rc::new(startup.service("components"));
        let settings = Rc::new(startup.service("settings"));
        let exchange = Rc::new(startup.service("exchange"));
        Rc::new(Hub {
            objects: Objects {
                storage: storage.clone(),
                components: components.clone(),
            },
            system: System {
                components: components.clone(),
                settings: settings.clone(),
                storage: storage.clone(),
            },
            import: Import {
                storage: storage.clone(),
                exchange: exchange.clone(),
                one: Mutex::default(),
            },
            export: Export {
                storage: storage.clone(),
                exchange,
                writer: startup.service("exchange-write"),
                one: Mutex::default(),
            },
            tasks: Tasks::new(Objects {
                storage: storage.clone(),
                components: components.clone(),
            }),
            network: Network {
                components: components.clone(),
                control: startup.service("network"),
                activity: startup.service("activity"),
            },
            media: Media {
                storage: storage.clone(),
                playback: startup.service("playback"),
            },
            storage,
            components,
            settings,
            registry: Registry::default(),
            audit: Audit::new(),
            stuck: RefCell::default(),
            consents: Consents::default(),
            locale: Cell::new(DEFAULT_LOCALE),
            clients: Subscribers::default(),
            desktop: Subscribers::default(),
            last: Cell::new(0),
        })
    }

    fn number(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    fn changed(&self) {
        self.clients.emit(|client| client.changed());
    }

    pub async fn keep_audit(&self) {
        self.audit.keep(&self.storage).await;
    }

    pub async fn finish(&self) {
        self.audit.flush(&self.storage).await;
    }

    /// Language and time zone follow the settings.
    pub async fn follow_settings(&self) {
        let changed = |locale: Locale| {
            self.audit.name(Texts::new(locale).audit_name());
            if self.locale.replace(locale) != locale {
                self.registry.set_locale(locale);
                self.changed();
            }
        };
        follow_locale(&self.settings, changed).await;
    }

    /// Components may come and go with a new generation only, so their names
    /// are asked for when they are needed.
    async fn known_components(&self, locale: Locale) -> Vec<Info> {
        let ask = async {
            let components = self.components.client().await.ok()?;
            let _ = components.set_locale(locale.language.code());
            components.list().await.ok()
        };
        let answer = time::timeout(Duration::from_secs(2), ask).await;
        answer.ok().flatten().unwrap_or_default()
    }

    async fn list(&self, locale: Locale) -> Vec<ActionDescriptor> {
        let mut all = catalogue::describe(locale, &self.known_components(locale).await);
        all.extend(self.registry.list());
        all
    }

    async fn find(&self, action: &str, locale: Locale) -> Option<(ActionDescriptor, Source)> {
        if !catalogue::is_reserved(action) {
            let (found, provider) = self.registry.find(action)?;
            return Some((found, Source::Provider(provider)));
        }
        let components = match action.starts_with("component.") || action.starts_with("network.") {
            true => self.known_components(locale).await,
            false => Vec::new(),
        };
        let all = catalogue::describe(locale, &components);
        let found = all.into_iter().find(|known| known.id == action)?;
        let source = if action == "system.undo" {
            Source::Undo
        } else if action == "exchange.export" {
            Source::Export
        } else if action.starts_with("exchange.") {
            Source::Import
        } else if action.starts_with("task.") {
            Source::Tasks
        } else if action.starts_with("network.") {
            Source::Network
        } else if action.starts_with("media.") {
            Source::Media
        } else if action.starts_with("system.") || action.starts_with("component.") {
            Source::System
        } else {
            Source::Objects
        };
        Some((found, source))
    }

    /// Takes back one entry of the log.
    async fn revert(&self, entry: &Entry, author: &str, locale: Locale) -> Result<(), Obstacle> {
        let texts = Texts::new(locale);
        if entry.undone {
            return Err(Obstacle::lasting(Failure::failed(texts.undo_again())));
        }
        let expired =
            || Obstacle::lasting(Failure::new(ActionError::Expired, texts.undo_expired()));
        let undo = entry.undo.as_ref().ok_or_else(expired)?;
        let store = async || {
            let store = self.storage.client().await;
            store.map_err(|_| Obstacle::passing(Failure::failed(texts.problem_storage())))
        };
        let failure = |error| match error {
            CallError::Service(StoreError::Conflict) => {
                Obstacle::lasting(Failure::failed(texts.undo_changed()))
            }
            CallError::Service(StoreError::NotFound) => expired(),
            error => Obstacle::passing(store_failure(error, &texts)),
        };
        match undo {
            Undo::Store(token) => {
                let message = texts.undo_done(&entry.summary);
                let store = store().await?;
                let done = store.undo(*token, entry.origin, author, &message).await;
                done.map(|_| ()).map_err(failure)
            }
            Undo::Discard(id) => {
                let done = store().await?.set_recovery(*id, true).await;
                done.map_err(failure)
            }
            Undo::Snapshot(generation) => {
                let done = store().await?.delete_snapshot(*generation).await;
                done.map_err(failure)
            }
            Undo::Task {
                note,
                line,
                words,
                done,
            } => {
                let task = (*note, *line, words);
                self.tasks
                    .revert(task, !*done, entry.origin, author, locale)
                    .await
            }
            Undo::Setting { key, old, new } => {
                let language = locale.language.code();
                self.system.unset(&texts, language, key, old, new).await
            }
            Undo::Unblock(component) => self.network.unblock(&texts, component).await,
            Undo::Provider { provider, token } => {
                self.registry.undo(*provider, *token, &texts).await
            }
        }?;
        self.audit.set_undone(entry.token);
        Ok(())
    }
}

/// One connection with its mandate.
struct Client {
    hub: Rc<Hub>,
    /// Component behind the first mandate of the chain.
    component: Rc<str>,
    node: Rc<Node>,
    locale: Cell<Option<Locale>>,
    reason: RefCell<String>,
    leases: RefCell<BTreeMap<u64, Rc<Node>>>,
}

/// A call that has passed the checks, but was not carried out.
/// Names of the objects of a call, with what tells them apart.
struct Told<'a> {
    objects: &'a BTreeMap<ObjectId, ObjectInfo>,
    remarks: &'a BTreeMap<ObjectId, String>,
}

impl Names for Told<'_> {
    fn name(&self, id: ObjectId) -> Option<String> {
        self.objects.get(&id).map(|info| info.name.clone())
    }

    fn remark(&self, id: ObjectId) -> Option<String> {
        self.remarks.get(&id).cloned()
    }
}

struct Checked {
    descriptor: ActionDescriptor,
    source: Source,
    call: Call,
}

fn now() -> u64 {
    Instant::now().0
}

/// The user's word on a call that nothing can take back.
enum Word<'a> {
    /// The user is asked, and the caller is told to come again.
    None,
    /// The user is asked, and the call waits as long as its caller is there.
    Wait(&'a actions::Context),
    /// It was given before.
    Token(u64),
}

impl Client {
    fn new(hub: Rc<Hub>, component: Rc<str>, node: Rc<Node>, locale: Option<Locale>) -> Client {
        Client {
            hub,
            component,
            node,
            locale: Cell::new(locale),
            reason: RefCell::default(),
            leases: RefCell::default(),
        }
    }

    fn locale(&self) -> Locale {
        let user = self.hub.locale.get();
        match self.locale.get() {
            Some(locale) => locale.zone(user.zone),
            None => user,
        }
    }

    fn fail(&self, failure: Failure) -> ActionError {
        self.reason.replace(failure.reason);
        failure.error
    }

    fn refusal(&self, refusal: Refusal, action: &str) -> Failure {
        let texts = Texts::new(self.locale());
        let holder = &self.node.holder;
        let denied = |reason| Failure::new(ActionError::Denied, reason);
        match refusal {
            Refusal::Action => denied(texts.denied_action(holder, action)),
            Refusal::Effect => denied(texts.denied_effect(holder)),
            Refusal::Observe => denied(texts.denied_observe(holder)),
            Refusal::Expired => Failure::new(ActionError::Expired, texts.denied_expired(holder)),
            Refusal::Revoked => Failure::new(ActionError::Expired, texts.denied_revoked(holder)),
            Refusal::Budget => Failure::new(ActionError::Expired, texts.denied_budget(holder)),
        }
    }

    /// Everything about a call that can be checked without doing it.
    async fn check(&self, action: &str, arguments: Vec<Property>) -> Result<Checked, Failure> {
        let locale = self.locale();
        // First, so that a delegate learns nothing about what it may not do.
        let allowed = self.node.allows(action, Effect::Observe, now());
        allowed.map_err(|refusal| self.refusal(refusal, action))?;
        let found = self.hub.find(action, locale).await;
        let (descriptor, source) = found.ok_or_else(|| unknown(action, locale))?;
        let allowed = self.node.allows(action, descriptor.effect, now());
        allowed.map_err(|refusal| self.refusal(refusal, &descriptor.label))?;
        let arguments = check(&descriptor, arguments, locale)?;
        let objects = self.look_up(&descriptor, &arguments).await?;
        self.check_scopes(&descriptor, &arguments).await?;
        // Other components do not know the scope, so they would take what they
        // think fit for an object that is not named.
        if let (Source::Provider(_), Some(scope)) = (&source, self.node.scopes().first())
            && descriptor.effect != Effect::Observe
            && descriptor.parameters.iter().any(|parameter| {
                parameter.r#type == ValueType::Object
                    && arguments.objects(&parameter.name).is_empty()
            })
        {
            return Err(self.outside(*scope).await);
        }
        let mut checked = Checked {
            call: Call {
                action: action.into(),
                arguments,
                origin: self.node.origin,
                author: self.node.holder.clone(),
                locale,
                now: time::unix_time(),
                objects,
                scopes: self.node.scopes(),
            },
            descriptor,
            source,
        };
        if matches!(checked.source, Source::Export) {
            self.weigh(&mut checked).await?;
        }
        Ok(checked)
    }

    /// An export that would replace files cannot be taken back. Which ones is
    /// part of what the user agrees to.
    async fn weigh(&self, checked: &mut Checked) -> Result<(), Failure> {
        let mark = self.hub.export.plan(&checked.call).await?.mark();
        if mark.is_some() {
            checked.descriptor.effect = Effect::Irreversible;
            let allowed = self
                .node
                .allows(&checked.call.action, checked.descriptor.effect, now());
            allowed.map_err(|refusal| self.refusal(refusal, &checked.descriptor.label))?;
        }
        let arguments = core::mem::take(&mut checked.call.arguments);
        let mark = mark.map_or(Value::None, Value::Bytes);
        checked.call.arguments = arguments.with("replace", mark);
        Ok(())
    }

    /// The objects of a call; each has to exist and be of a kind that fits.
    async fn look_up(
        &self,
        descriptor: &ActionDescriptor,
        arguments: &Arguments,
    ) -> Result<BTreeMap<ObjectId, ObjectInfo>, Failure> {
        let texts = Texts::new(self.locale());
        let mut out = BTreeMap::new();
        if arguments.all_objects().is_empty() {
            return Ok(out);
        }
        let store = self.hub.storage.client().await;
        let store = store.map_err(|_| Failure::failed(texts.problem_storage()))?;
        for parameter in &descriptor.parameters {
            for id in arguments.objects(&parameter.name) {
                let info = match out.remove(&id) {
                    Some(info) => info,
                    None => {
                        let info = store.info(id).await;
                        info.map_err(|error| store_failure(error, &texts))?
                    }
                };
                // Nobody rewrites the log or the configuration as an object. A
                // context the user has closed is a thing like others.
                let closed = info.kind == catalogue::CONTEXT && info.recovery;
                let internal = info.kind.starts_with("system/")
                    && info.kind != catalogue::COLLECTION
                    && !closed;
                let guarded = info.kind == audit::KIND
                    || internal && descriptor.effect == Effect::Irreversible;
                let fits = parameter.kinds.is_empty()
                    || parameter
                        .kinds
                        .iter()
                        .any(|kind| kind_matches(kind, &info.kind));
                if !fits || guarded && descriptor.effect != Effect::Observe {
                    let name = quote(&info.name, self.locale());
                    return Err(Failure::arguments(texts.problem_kind(&name)));
                }
                out.insert(id, info);
            }
        }
        Ok(out)
    }

    /// Whether every object is a member of every collection the chain is
    /// restricted to. The collection itself may only be named where the action
    /// asks for a collection, to put something into it or take it out.
    async fn check_scopes(
        &self,
        descriptor: &ActionDescriptor,
        arguments: &Arguments,
    ) -> Result<(), Failure> {
        for scope in self.node.scopes() {
            for parameter in &descriptor.parameters {
                let collection = parameter
                    .kinds
                    .iter()
                    .any(|kind| kind == catalogue::COLLECTION);
                for id in arguments.objects(&parameter.name) {
                    if !(id == scope && collection || self.is_member(scope, id).await) {
                        return Err(self.outside(scope).await);
                    }
                }
            }
        }
        Ok(())
    }

    async fn is_member(&self, collection: ObjectId, object: ObjectId) -> bool {
        let Ok(store) = self.hub.storage.client().await else {
            return false;
        };
        store.relations(object).await.is_ok_and(|relations| {
            relations
                .iter()
                .any(|r| r.kind == "contains" && r.source == collection && r.target == object)
        })
    }

    async fn outside(&self, scope: ObjectId) -> Failure {
        let locale = self.locale();
        let name = match self.hub.storage.client().await {
            Ok(store) => store.info(scope).await.map(|info| info.name).ok(),
            Err(_) => None,
        };
        let name = quote(&name.unwrap_or_default(), locale);
        let reason = Texts::new(locale).denied_scope(&self.node.holder, &name);
        Failure::new(ActionError::Denied, reason)
    }

    /// The sentence the user is asked with: objects that share their name are
    /// told apart. A caller is not told that there are others.
    async fn question(&self, checked: &Checked) -> Result<String, Failure> {
        let mut remarks = BTreeMap::new();
        if let Ok(store) = self.hub.storage.client().await {
            let named = checked.call.objects.values().take(MAX_NAMED);
            for info in named {
                if let Some(remark) = alike::telling(&store, info, checked.call.locale).await {
                    remarks.insert(info.id, remark);
                }
            }
        }
        // The files of an export are named by its own question.
        match remarks.is_empty() || matches!(checked.source, Source::Export) {
            true => self.sentence(checked).await,
            false => Ok(self.filled(checked, &remarks)),
        }
    }

    fn filled(&self, checked: &Checked, remarks: &BTreeMap<ObjectId, String>) -> String {
        let call = &checked.call;
        let names = Told {
            objects: &call.objects,
            remarks,
        };
        let arguments = call.arguments.as_slice();
        fill(
            &checked.descriptor,
            arguments,
            &names,
            call.locale,
            call.now,
        )
    }

    /// One sentence about a checked call.
    async fn sentence(&self, checked: &Checked) -> Result<String, Failure> {
        let call = &checked.call;
        if checked.descriptor.sentence.is_empty()
            && let Source::Provider(provider) = &checked.source
        {
            return provider.preview(call).await;
        }
        // What is in the folder is not known to the sentence.
        if matches!(checked.source, Source::Import) {
            return self.hub.import.preview(call).await;
        }
        if matches!(checked.source, Source::Export) {
            return self.hub.export.preview(call).await;
        }
        Ok(self.filled(checked, &BTreeMap::new()))
    }

    fn entry(&self, action: &str, summary: &str, allowed: bool, undo: Option<Undo>) -> Entry {
        // The steps of a plan are taken back together.
        let plan = self
            .node
            .parent()
            .is_some_and(|parent| parent.is_root() && policy::plans_for_user(&self.component));
        Entry {
            token: 0,
            time: time::unix_time(),
            holder: self.node.holder.clone(),
            origin: self.node.origin,
            action: action.into(),
            summary: summary.into(),
            allowed,
            undone: false,
            group: if plan { self.group() } else { 0 },
            undo,
            chain: self.node.chain().map(|node| node.id).collect(),
        }
    }

    /// A number for all calls of this mandate that no other one has, also after
    /// a restart.
    fn group(&self) -> u64 {
        let known = |entry: &Entry| entry.chain.first() == Some(&self.node.id);
        let first = self.hub.audit.select(known, usize::MAX);
        first.last().map_or(0, |entry| entry.group)
    }

    async fn call(
        &self,
        action: &str,
        arguments: Vec<Property>,
        word: Word<'_>,
    ) -> Result<Outcome, Failure> {
        let checked = match self.check(action, arguments).await {
            Ok(checked) => checked,
            Err(failure) => {
                if matches!(failure.error, ActionError::Denied | ActionError::Expired) {
                    let entry = self.entry(action, &failure.reason, false, None);
                    self.hub.audit.add(entry);
                    info!("{} was refused {action}", self.node.holder);
                }
                return Err(failure);
            }
        };
        let texts = Texts::new(checked.call.locale);
        if checked.descriptor.effect == Effect::Irreversible {
            self.consent(&checked, word, &texts).await?;
        }
        // Nothing has been awaited since for a mandate that is still good.
        let spent = self.node.spend(now());
        spent.map_err(|refusal| self.refusal(refusal, &checked.descriptor.label))?;
        let ends = matches!(action, "system.shutdown" | "system.restart");
        if ends {
            // Afterwards there may be no time for it.
            let summary = self.sentence(&checked).await?;
            self.hub.audit.add(self.entry(action, &summary, true, None));
            self.hub.audit.flush(&self.hub.storage).await;
        }
        let result = match &checked.source {
            Source::Objects => self.hub.objects.invoke(&checked.call).await,
            Source::System => self.hub.system.invoke(&checked.call).await,
            Source::Import => self.hub.import.invoke(&checked.call).await,
            Source::Export => self.hub.export.invoke(&checked.call).await,
            Source::Tasks => self.hub.tasks.invoke(&checked.call).await,
            Source::Network => self.hub.network.invoke(&checked.call).await,
            Source::Media => self.hub.media.invoke(&checked.call).await,
            Source::Provider(provider) => provider.invoke(&checked.call).await,
            Source::Undo => self.undo_last(&texts).await,
        };
        let mut done = result?;
        if checked.descriptor.effect == Effect::Observe {
            self.restrict(&mut done.value).await;
        }
        // What the user looks at is nobody's business; what others look at is
        // the user's.
        let observes = checked.descriptor.effect == Effect::Observe;
        let observed = observes && (self.node.is_root() || self.is_user());
        let undo = if ends || observed || matches!(checked.source, Source::Undo) {
            0
        } else {
            let has_undo = done.undo.is_some();
            let entry = self.entry(action, &done.summary, true, done.undo);
            let token = self.hub.audit.add(entry);
            // An agent that only looks around changes nothing about it.
            if !observes {
                self.hub.stuck.borrow_mut().clear();
            }
            if has_undo { token } else { 0 }
        };
        Ok(Outcome {
            value: done.value,
            summary: done.summary,
            undo,
        })
    }

    async fn consent(
        &self,
        checked: &Checked,
        word: Word<'_>,
        texts: &Texts,
    ) -> Result<(), Failure> {
        let consents = &self.hub.consents;
        let (action, arguments) = (&checked.call.action, &checked.call.arguments);
        if let Word::Token(token) = word {
            return match consents.redeem(token, action, arguments, now()) {
                true => Ok(()),
                false => Err(Failure::new(
                    ActionError::NeedsConsent,
                    texts.denied_token(),
                )),
            };
        }
        if consents.answered(&self.node, action, arguments, now()) {
            return Ok(());
        }
        let preview = self.sentence(checked).await?;
        // The shell asks by itself, for its own calls and for plans; everybody
        // else has no other way to the user's word.
        let shell = self.node.is_root() && policy::may_consent(&self.component);
        if !shell && !policy::plans_for_user(&self.component) {
            let waits = matches!(word, Word::Wait(_));
            let call = (action.as_str(), arguments);
            let time = checked.call.now;
            let question = self.question(checked).await?;
            let request = consents.ask(&self.node, call, &question, waits, now(), time);
            if let Some(request) = request {
                self.hub.desktop.emit(|desktop| desktop.requested(&request));
            }
            if let Word::Wait(caller) = word {
                let answer = consents.wait(&self.node, action, arguments);
                match exec::select(answer, caller.closed()).await {
                    Either::First(true)
                        if consents.answered(&self.node, action, arguments, now()) =>
                    {
                        return Ok(());
                    }
                    Either::First(_) => {}
                    Either::Second(_) => consents.withdraw(&self.node, action, arguments),
                }
                return Err(Failure::new(
                    ActionError::Denied,
                    texts.denied_refused(&preview),
                ));
            }
        }
        let reason = texts.denied_consent(&preview);
        Err(Failure::new(ActionError::NeedsConsent, reason))
    }

    /// Leaves out objects a restricted delegate must not see.
    async fn restrict(&self, value: &mut Value) {
        for scope in self.node.scopes() {
            match value {
                Value::Object(id) => {
                    if !self.is_member(scope, *id).await {
                        *value = Value::None;
                        return;
                    }
                }
                Value::List(items) => {
                    let mut kept = Vec::new();
                    for item in items.drain(..) {
                        let visible = match &item {
                            Value::Object(id) => self.is_member(scope, *id).await,
                            // A row, such as a task with its note.
                            Value::List(row) => {
                                let mut visible = true;
                                for part in row {
                                    visible &= match part {
                                        Value::Object(id) => self.is_member(scope, *id).await,
                                        Value::List(_) => false,
                                        _ => true,
                                    };
                                }
                                visible
                            }
                            _ => true,
                        };
                        if visible {
                            kept.push(item);
                        }
                    }
                    *items = kept;
                }
                _ => {}
            }
        }
    }

    /// `system.undo`: the newest action, with everything of the same plan.
    async fn undo_last(&self, texts: &Texts) -> Result<Done, Failure> {
        let own = self.node.id;
        let user = self.is_user();
        let who = if user { 0 } else { own };
        let stuck = &self.hub.stuck;
        let mine = |entry: &Entry| user || entry.chain.contains(&own);
        let open = |entry: &Entry| {
            entry.undo.is_some()
                && !entry.undone
                && mine(entry)
                && !stuck.borrow().contains(&(who, entry.group))
        };
        let newest = self.hub.audit.select(open, 1).pop();
        let Some(Entry { group, .. }) = newest else {
            // The next time begins with the newest again.
            stuck.borrow_mut().retain(|(other, _)| *other != who);
            return Err(Failure::failed(texts.undo_nothing()));
        };
        let all = self
            .hub
            .audit
            .select(|entry| open(entry) && entry.group == group, usize::MAX);
        for entry in &all {
            let reverted = self.hub.revert(entry, &self.node.holder, self.locale());
            reverted.await.map_err(|obstacle| {
                if obstacle.lasting {
                    stuck.borrow_mut().insert((who, group));
                }
                obstacle.failure
            })?;
        }
        let summaries: Vec<String> = all.iter().rev().map(|e| e.summary.clone()).collect();
        let summary = match summaries.len() > MAX_TOLD {
            true => texts.undo_many(summaries.len() as i64),
            false => texts.undo_done(summaries.join(" ")),
        };
        let entry = self.entry("system.undo", &summary, true, None);
        self.hub.audit.add(entry);
        Ok(Done::new(summary))
    }

    /// Whether the user acts through this connection directly, or through a
    /// plan they have confirmed.
    fn is_user(&self) -> bool {
        self.node.origin == Origin::User
    }

    async fn undo(&self, token: u64) -> Result<String, Failure> {
        let texts = Texts::new(self.locale());
        let alive = self.node.alive(now());
        alive.map_err(|refusal| self.refusal(refusal, ""))?;
        let entry = self.hub.audit.find(token);
        let expired = || Failure::new(ActionError::Expired, texts.undo_expired());
        let entry = entry.ok_or_else(expired)?;
        // Others can only take back what they did themselves.
        if !self.is_user() && !entry.chain.contains(&self.node.id) {
            return Err(expired());
        }
        let reverted = self.hub.revert(&entry, &self.node.holder, self.locale());
        reverted.await.map_err(|obstacle| obstacle.failure)?;
        // It may have been in the way of another one.
        self.hub.stuck.borrow_mut().clear();
        let summary = texts.undo_done(&entry.summary);
        let entry = self.entry("system.undo", &summary, true, None);
        self.hub.audit.add(entry);
        Ok(summary)
    }

    async fn serve(self, connection: Connection<Actions>) -> Result<(), ServeError> {
        self.hub.clients.add(connection.events());
        let ending = Rc::new(self);
        let result = actions::serve(connection, Shared(ending.clone())).await;
        // Whoever gave a mandate can no longer take it back, so it ends.
        for node in ending.leases.borrow().values() {
            node.revoke();
        }
        result
    }
}

/// The server keeps one reference, `serve` the other for the end.
struct Shared(Rc<Client>);

impl actions::Server for Shared {
    async fn list(&self, _: &actions::Context) -> Vec<ActionDescriptor> {
        let client = &self.0;
        let mut all = client.hub.list(client.locale()).await;
        // Only what the mandate allows at all.
        all.retain(|action| client.node.allows(&action.id, action.effect, now()).is_ok());
        all
    }

    async fn preview(
        &self,
        _: &actions::Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<String, ActionError> {
        let preview = async {
            let checked = self.0.check(&action, arguments).await?;
            self.0.sentence(&checked).await
        };
        preview.await.map_err(|failure| self.0.fail(failure))
    }

    async fn invoke(
        &self,
        _: &actions::Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<Outcome, ActionError> {
        let result = self.0.call(&action, arguments, Word::None).await;
        result.map_err(|failure| self.0.fail(failure))
    }

    async fn invoke_when_agreed(
        &self,
        cx: &actions::Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<Outcome, ActionError> {
        let result = self.0.call(&action, arguments, Word::Wait(cx)).await;
        result.map_err(|failure| self.0.fail(failure))
    }

    async fn effect(
        &self,
        _: &actions::Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<Effect, ActionError> {
        let checked = self.0.check(&action, arguments).await;
        let checked = checked.map_err(|failure| self.0.fail(failure))?;
        Ok(checked.descriptor.effect)
    }

    async fn undo(&self, _: &actions::Context, token: u64) -> Result<String, ActionError> {
        let result = self.0.undo(token).await;
        result.map_err(|failure| self.0.fail(failure))
    }

    async fn delegate(
        &self,
        _: &actions::Context,
        mandate: Mandate,
    ) -> Result<DelegateResult, ActionError> {
        let client = &self.0;
        let hub = &client.hub;
        let wider = || {
            let reason = Texts::new(client.locale()).denied_wider();
            Failure::new(ActionError::Denied, reason)
        };
        client
            .leases
            .borrow_mut()
            .retain(|_, node| node.alive(now()).is_ok());
        if client.leases.borrow().len() >= MAX_LEASES {
            return Err(client.fail(wider()));
        }
        // What the user's plan does is the user's; everybody else is an agent.
        let origin = match client.node.is_root() {
            true => policy::of(&client.component).delegates,
            false => Origin::Agent,
        };
        let id = hub.number();
        let node = client.node.narrow(id, mandate, origin, now());
        let node = Rc::new(node.ok_or_else(|| client.fail(wider()))?);
        let pair = synordel_contracts::pair::<Actions>();
        let (actions, end) = pair.map_err(|_| ActionError::Failed)?;
        let delegate = Client::new(
            hub.clone(),
            client.component.clone(),
            node.clone(),
            client.locale.get(),
        );
        client.leases.borrow_mut().insert(id, node);
        exec::spawn(async move {
            let _ = delegate.serve(end.into()).await;
        });
        Ok(DelegateResult { actions, lease: id })
    }

    async fn revoke(&self, _: &actions::Context, lease: u64) -> Result<(), ActionError> {
        // Only those who gave it know the lease of this connection.
        let node = self.0.leases.borrow_mut().remove(&lease);
        match node {
            Some(node) => {
                node.revoke();
                Ok(())
            }
            None => Err(ActionError::Expired),
        }
    }

    async fn audit(
        &self,
        _: &actions::Context,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, ActionError> {
        let client = &self.0;
        let own = client.node.id;
        let user = client.node.is_root() && client.is_user();
        let limit = (limit as usize).min(MAX_AUDIT);
        let found = client
            .hub
            .audit
            .select(|entry| user || entry.chain.contains(&own), limit);
        Ok(found
            .into_iter()
            .map(|entry| AuditEntry {
                time: entry.time,
                holder: entry.holder,
                origin: entry.origin,
                action: entry.action,
                summary: entry.summary,
                allowed: entry.allowed,
                undo: if entry.undo.is_some() && !entry.undone {
                    entry.token
                } else {
                    0
                },
                undone: entry.undone,
            })
            .collect())
    }

    async fn register(
        &self,
        cx: &actions::Context,
        provider: ClientEnd<ActionProvider>,
        actions: Vec<ActionDescriptor>,
    ) -> Result<(), ActionError> {
        let client = &self.0;
        if !client.node.is_root() {
            return Err(client.fail(client.refusal(Refusal::Action, "")));
        }
        let hub = client.hub.clone();
        let provider = provider.into_client();
        let _ = provider.set_locale(hub.locale.get().language.code());
        let added = hub
            .registry
            .add(&client.component, client.node.id, provider, actions);
        let Some(added) = added else {
            warn!("{} offers actions that are not possible", client.component);
            return Err(ActionError::BadArguments);
        };
        info!("{} offers actions", client.component);
        hub.changed();
        let connection = cx.connection().clone();
        exec::spawn(async move {
            // Until the provider ends, or the client it registered with.
            exec::select(added.client.disconnected(), connection.closed()).await;
            hub.audit.forget_provider(added.id);
            if hub.registry.remove(added.id) {
                hub.changed();
            }
        });
        Ok(())
    }

    async fn set_locale(&self, _: &actions::Context, locale: String) {
        self.0.locale.set(Some(Locale::from_tag(&locale)));
    }

    async fn invoke_with_consent(
        &self,
        _: &actions::Context,
        action: String,
        arguments: Vec<Property>,
        consent: u64,
    ) -> Result<Outcome, ActionError> {
        let result = self.0.call(&action, arguments, Word::Token(consent)).await;
        result.map_err(|failure| self.0.fail(failure))
    }

    async fn reason(&self, _: &actions::Context) -> String {
        self.0.reason.borrow().clone()
    }
}

/// The shell's line for the user's word.
struct Desk {
    client: Client,
}

impl consent::Server for Desk {
    async fn grant(
        &self,
        _: &consent::Context,
        action: String,
        arguments: Vec<Property>,
    ) -> Result<u64, ActionError> {
        let checked = self.client.check(&action, arguments).await;
        let checked = checked.map_err(|failure| failure.error)?;
        if checked.descriptor.effect != Effect::Irreversible {
            return Err(ActionError::BadArguments);
        }
        let consents = &self.client.hub.consents;
        Ok(consents.grant(&action, checked.call.arguments, now()))
    }

    async fn items(&self, _: &consent::Context, request: u64) -> Result<Vec<String>, ActionError> {
        let requests = self.client.hub.consents.requests(now());
        let found = requests.into_iter().find(|open| open.id == request);
        let found = found.ok_or(ActionError::Expired)?;
        let mut ids = Vec::new();
        for argument in &found.arguments {
            if let Value::List(items) = &argument.value {
                ids.extend(items.iter().filter_map(|item| match item {
                    Value::Object(id) => Some(*id),
                    _ => None,
                }));
            }
        }
        let store = self.client.hub.storage.client().await;
        let store = store.map_err(|_| ActionError::Failed)?;
        let locale = self.client.locale();
        let mut lines = Vec::new();
        for id in ids.iter().take(MAX_LINES) {
            lines.extend(alike::line(&store, *id, locale).await);
        }
        if ids.len() > MAX_LINES {
            lines.push(further(ids.len() - MAX_LINES, locale));
        }
        Ok(lines)
    }

    async fn requests(&self, _: &consent::Context) -> Vec<Request> {
        self.client.hub.consents.requests(now())
    }

    async fn answer(
        &self,
        _: &consent::Context,
        request: u64,
        allow: bool,
    ) -> Result<(), ActionError> {
        match self.client.hub.consents.answer(request, allow, now()) {
            true => Ok(()),
            false => Err(ActionError::Expired),
        }
    }

    async fn set_locale(&self, _: &consent::Context, locale: String) {
        self.client.locale.set(Some(Locale::from_tag(&locale)));
    }
}

/// Answers one client of the component manager.
pub async fn serve(hub: Rc<Hub>, incoming: Incoming) -> Result<(), ServeError> {
    let policy = policy::of(&incoming.component);
    let node = Node::root(
        hub.number(),
        &incoming.component,
        policy.origin,
        policy.actions,
        policy.max_effect,
    );
    let component: Rc<str> = incoming.component.as_str().into();
    let client = Client::new(hub.clone(), component, Rc::new(node), None);
    match incoming.contract.as_str() {
        Actions::NAME => client.serve(incoming.channel.into()).await,
        Consent::NAME if policy::may_consent(&incoming.component) => {
            let connection: Connection<Consent> = incoming.channel.into();
            hub.desktop.add(connection.events());
            consent::serve(connection, Desk { client }).await
        }
        _ => {
            warn!("{} may not use {}", incoming.component, incoming.contract);
            Ok(())
        }
    }
}
