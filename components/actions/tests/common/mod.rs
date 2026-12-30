//! The action service with the real settings service, an object store in
//! memory and a component manager that only takes notes.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_contracts::actions::actions::{AuditEntry, Client};
use synordel_contracts::actions::{Actions, Consent, Effect, Mandate, Outcome, consent};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{
    self, ComponentError, Context, Info, State, System,
};
use synordel_contracts::exchange::Exchange;
use synordel_contracts::exchange::exchange::{self, Problem, SharedFile};
use synordel_contracts::exchange::exchange_writer::{self, Found, LookResult};
use synordel_contracts::exchange::{ExchangeError, ExchangeWriter};
use synordel_contracts::settings::Settings;
use synordel_contracts::{Contract, ServerEnd};
use synordel_rt::testing::{Builder, Component};
use synordel_rt::{Channel, Memory, exec};
use synordel_teststore::TestStore;

/// Answers like the component manager and remembers what was asked.
/// Path, content and whether it replaces a file.
type Staged = (String, Vec<u8>, bool);

#[derive(Clone, Default)]
pub struct Manager {
    pub calls: Rc<RefCell<Vec<String>>>,
}

fn label(german: &str, english: &str, is_english: bool) -> String {
    if is_english {
        english.into()
    } else {
        german.into()
    }
}

struct Connection {
    manager: Manager,
    english: std::cell::Cell<bool>,
}

impl components::Server for Connection {
    async fn list(&self, _: &Context) -> Vec<Info> {
        let info = |id: &str, de: &str, en: &str, application: bool, opens: &[&str]| Info {
            id: id.into(),
            label: label(de, en, self.english.get()),
            application,
            state: State::Running,
            opens: opens.iter().map(|&kind| kind.into()).collect(),
            ..Info::default()
        };
        vec![
            info(
                "init",
                "Komponentenverwaltung",
                "Component manager",
                false,
                &[],
            ),
            info("storage", "Objektspeicher", "Object store", false, &[]),
            info(
                "viewer",
                "Betrachter",
                "Viewer",
                true,
                &["text/*", "image/*"],
            ),
            info("note", "Notizeditor", "Note editor", true, &["text/note"]),
            info("console", "Konsole", "Console", true, &[]),
        ]
    }

    async fn system(&self, _: &Context) -> System {
        System {
            uptime_ns: 90_000_000_000,
            memory_total: 1 << 32,
            memory_free: 1 << 31,
            ..System::default()
        }
    }

    async fn launch(
        &self,
        _: &Context,
        id: String,
        object: Option<ObjectId>,
        arguments: Vec<Property>,
    ) -> Result<u64, ComponentError> {
        let object = object.map_or("", |_| " object");
        let arguments: String = arguments
            .iter()
            .map(|a| format!(" {}={:?}", a.name, a.value))
            .collect();
        self.manager
            .calls
            .borrow_mut()
            .push(format!("launch {id}{object}{arguments}"));
        match id.as_str() {
            "console" => Err(ComponentError::AlreadyRunning),
            _ => Ok(1),
        }
    }

    async fn restart(&self, _: &Context, id: String) -> Result<(), ComponentError> {
        self.manager
            .calls
            .borrow_mut()
            .push(format!("restart {id}"));
        Ok(())
    }

    async fn terminate(&self, _: &Context, _: String) -> Result<(), ComponentError> {
        Err(ComponentError::Denied)
    }

    async fn log(&self, _: &Context, _: u32) -> Vec<String> {
        Vec::new()
    }

    async fn shutdown(&self, _: &Context, reboot: bool) -> Result<(), ComponentError> {
        self.manager
            .calls
            .borrow_mut()
            .push(format!("shutdown {reboot}"));
        Ok(())
    }

    async fn set_locale(&self, _: &Context, locale: String) {
        self.english.set(locale.starts_with("en"));
    }

    async fn document(&self, _: &components::Context, _: String, _: u64) -> Option<ObjectId> {
        None
    }
}

impl Manager {
    pub fn provider(&self) -> impl Fn(Channel) + 'static {
        let manager = self.clone();
        move |channel| {
            let connection = Connection {
                manager: manager.clone(),
                english: Default::default(),
            };
            let end: ServerEnd<Components> = channel.into();
            exec::spawn(components::serve(end, connection));
        }
    }

    pub fn take(&self) -> Vec<String> {
        self.calls.take()
    }
}

/// A file of the exchange folder.
#[derive(Clone, Default)]
pub struct Shared {
    pub content: Vec<u8>,
    pub modified: i64,
    pub problem: Problem,
    /// What reading it answers.
    pub fails: Option<ExchangeError>,
}

/// The exchange folder, as the driver would show it.
#[derive(Clone, Default)]
pub struct Folder {
    pub files: Rc<RefCell<BTreeMap<String, Shared>>>,
    /// Staged and not yet published: path, content, replace.
    staged: Rc<RefCell<Vec<Staged>>>,
    /// Bytes that still fit.
    pub room: Rc<std::cell::Cell<Option<u64>>>,
    pub read_only: Rc<std::cell::Cell<bool>>,
}

impl Folder {
    pub fn put(&self, path: &str, content: &[u8]) {
        let file = Shared {
            content: content.to_vec(),
            modified: 1_600_000_000_000_000_000,
            ..Shared::default()
        };
        self.files.borrow_mut().insert(path.into(), file);
    }

    pub fn content(&self, path: &str) -> Vec<u8> {
        self.files.borrow()[path].content.clone()
    }

    pub fn text(&self, path: &str) -> String {
        String::from_utf8(self.content(path)).unwrap()
    }

    pub fn paths(&self) -> Vec<String> {
        self.files.borrow().keys().cloned().collect()
    }

    fn writer(&self) -> impl Fn(Channel) + 'static {
        let folder = self.clone();
        move |channel| {
            let end: ServerEnd<ExchangeWriter> = channel.into();
            exec::spawn(exchange_writer::serve(end, folder.clone()));
        }
    }

    pub fn change(&self, path: &str, change: impl FnOnce(&mut Shared)) {
        change(self.files.borrow_mut().get_mut(path).unwrap());
    }

    fn provider(&self) -> impl Fn(Channel) + 'static {
        let folder = self.clone();
        move |channel| {
            let end: ServerEnd<Exchange> = channel.into();
            exec::spawn(exchange::serve(end, folder.clone()));
        }
    }
}

impl exchange_writer::Server for Folder {
    async fn look(
        &self,
        _: &exchange_writer::Context,
        path: String,
    ) -> Result<LookResult, ExchangeError> {
        let files = self.files.borrow();
        let folder = alloc_prefix(&path);
        let (found, size) = match files.get(&path) {
            Some(file) => (Found::File, file.content.len() as u64),
            None if files.keys().any(|known| known.starts_with(&folder)) => (Found::Folder, 0),
            None => (Found::Nothing, 0),
        };
        Ok(LookResult { found, size })
    }

    async fn stage(
        &self,
        _: &exchange_writer::Context,
        path: String,
        data: Memory,
        size: u64,
        replace: bool,
    ) -> Result<(), ExchangeError> {
        if self.read_only.get() {
            return Err(ExchangeError::ReadOnly);
        }
        if let Some(room) = self.room.get() {
            if size > room {
                return Err(ExchangeError::NoSpace);
            }
            self.room.set(Some(room - size));
        }
        let mut content = vec![0; size as usize];
        data.read(0, &mut content).unwrap();
        self.staged.borrow_mut().push((path, content, replace));
        Ok(())
    }

    async fn publish(&self, _: &exchange_writer::Context) -> Result<(), ExchangeError> {
        let staged = self.staged.take();
        let mut files = self.files.borrow_mut();
        if staged
            .iter()
            .any(|(path, _, replace)| !replace && files.contains_key(path))
        {
            return Err(ExchangeError::Exists);
        }
        for (path, content, _) in staged {
            let file = Shared {
                content,
                modified: 1_700_000_000_000_000_000,
                ..Shared::default()
            };
            files.insert(path, file);
        }
        Ok(())
    }

    async fn discard(&self, _: &exchange_writer::Context) {
        self.staged.borrow_mut().clear();
    }
}

fn alloc_prefix(path: &str) -> String {
    format!("{path}/")
}

impl exchange::Server for Folder {
    async fn list(
        &self,
        _: &exchange::Context,
        skip: u32,
    ) -> Result<exchange::ListResult, ExchangeError> {
        let files = self.files.borrow();
        let rest = files.iter().skip(skip as usize);
        let page: Vec<SharedFile> = rest
            .take(100)
            .map(|(path, file)| SharedFile {
                path: path.clone(),
                size: file.content.len() as u64,
                modified: file.modified,
                problem: file.problem,
            })
            .collect();
        let more = skip as usize + page.len() < files.len();
        Ok(exchange::ListResult {
            files: page,
            more,
            truncated: false,
        })
    }

    async fn read_into(
        &self,
        _: &exchange::Context,
        path: String,
        data: Memory,
    ) -> Result<u64, ExchangeError> {
        let files = self.files.borrow();
        let file = files.get(&path).ok_or(ExchangeError::Gone)?;
        if let Some(error) = file.fails {
            return Err(error);
        }
        if file.content.len() > data.size().unwrap() {
            return Err(ExchangeError::TooLarge);
        }
        data.write(0, &file.content).unwrap();
        Ok(file.content.len() as u64)
    }
}

pub struct Desk {
    pub folder: Folder,
    pub store: TestStore,
    pub manager: Manager,
    pub settings: Component,
    pub actions: Component,
}

impl Desk {
    pub async fn start() -> Desk {
        Desk::with(TestStore::new().await).await
    }

    pub async fn with(store: TestStore) -> Desk {
        Desk::build(store, true).await
    }

    /// A machine that shares no folder with its host.
    pub async fn without_folder() -> Desk {
        Desk::build(TestStore::new().await, false).await
    }

    async fn build(store: TestStore, shared: bool) -> Desk {
        let folder = Folder::default();
        let manager = Manager::default();
        let settings = Builder::new()
            .connection("storage", store.provider())
            .spawn("settings", synordel_settings::run);
        settings.ready().await;
        let mut actions = Builder::new();
        if shared {
            actions = actions
                .connection("exchange", folder.provider())
                .connection("exchange-write", folder.writer());
        }
        let actions = actions
            .connection("storage", store.provider())
            .connection("components", manager.provider())
            .service::<Settings>("settings", &settings)
            .spawn("actions", synordel_actions::run);
        actions.ready().await;
        Desk {
            folder,
            store,
            manager,
            settings,
            actions,
        }
    }

    /// A connection as this component gets it.
    pub fn connect<C: Contract>(&self, component: &str) -> C::Client {
        let (client, server) = Channel::create().unwrap();
        self.actions.deliver(C::NAME, component, server);
        client.into()
    }

    pub fn user(&self) -> Client {
        self.connect::<Actions>("shell")
    }

    pub fn consent(&self) -> consent::Client {
        self.connect::<Consent>("shell")
    }
}

pub fn text(text: &str) -> Value {
    Value::Text(text.into())
}

pub fn list(all: &[ObjectId]) -> Value {
    Value::List(all.iter().map(|id| Value::Object(*id)).collect())
}

pub fn arguments(all: &[(&str, Value)]) -> Vec<Property> {
    all.iter()
        .map(|(name, value)| Property {
            name: (*name).into(),
            value: value.clone(),
        })
        .collect()
}

/// Calls an action that has to work.
pub async fn run(client: &Client, action: &str, all: &[(&str, Value)]) -> Outcome {
    match client.invoke(action, &arguments(all)).await {
        Ok(outcome) => outcome,
        Err(error) => panic!("{action}: {error}: {}", client.reason().await.unwrap()),
    }
}

/// Calls an action that has to be refused; returns the error and the reason.
pub async fn refused(
    client: &Client,
    action: &str,
    all: &[(&str, Value)],
) -> (synordel_contracts::actions::ActionError, String) {
    let error = client.invoke(action, &arguments(all)).await.unwrap_err();
    (error.service().unwrap(), client.reason().await.unwrap())
}

pub fn made(outcome: &Outcome) -> ObjectId {
    let Value::Object(id) = outcome.value else {
        panic!("{outcome:?}");
    };
    id
}

pub fn mandate(actions: &[&str], max_effect: Effect) -> Mandate {
    Mandate {
        holder: "Agent".into(),
        actions: actions.iter().map(|&a| a.into()).collect(),
        scope: None,
        max_effect,
        expires: 0,
        budget: 0,
    }
}

pub async fn log(client: &Client) -> Vec<AuditEntry> {
    client.audit(100).await.unwrap()
}
