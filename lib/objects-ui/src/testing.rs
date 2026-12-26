//! A small system for host tests of applications: the real action service,
//! settings service and object store in memory, a component manager that takes
//! notes, and an application on the stage of the toolkit.
//!
//! ```ignore
//! let system = System::new().await;
//! let note = system.store.add("text/note", "Einkauf", "Milch").await;
//! let grants = system.document(system.grants(), note);
//! system.run(grants, Setup::default(), |kit| Note::new(kit), async |mut app| {
//!     app.expect("Milch").await;
//! }).await;
//! ```

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::Duration;

use synordel_appkit::Kit;
use synordel_appkit::contracts::ServerEnd;
use synordel_appkit::contracts::actions::{Actions, Consent};
use synordel_appkit::contracts::common::{ObjectId, Property};
use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::components::components::{
    self, ComponentError, Context, Info, State, System as SystemInfo,
};
use synordel_appkit::contracts::settings::Settings;
use synordel_appkit::testing::{Desktop, save};
use synordel_appkit::ui::testing::{Setup, Stage};
use synordel_appkit::ui::{App, Role};
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Instant, sleep};
use synordel_rt::{Channel, exec};
use synordel_teststore::TestStore;

/// Everything besides the application.
pub struct System {
    pub store: TestStore,
    pub settings: Component,
    pub actions: Component,
    pub manager: Manager,
    /// Provides the fonts.
    desktop: Desktop,
    exchange: Option<Rc<dyn Fn(Channel)>>,
}

impl System {
    pub async fn new() -> System {
        System::build(None, None).await
    }

    /// A system whose host shares a folder, served by `provider`.
    pub async fn sharing(provider: impl Fn(Channel) + 'static) -> System {
        System::build(Some(Rc::new(provider)), None).await
    }

    /// The same with the write side of the folder.
    pub async fn sharing_both(
        provider: impl Fn(Channel) + 'static,
        writer: impl Fn(Channel) + 'static,
    ) -> System {
        System::build(Some(Rc::new(provider)), Some(Rc::new(writer))).await
    }

    async fn build(
        exchange: Option<Rc<dyn Fn(Channel)>>,
        writer: Option<Rc<dyn Fn(Channel)>>,
    ) -> System {
        let store = TestStore::new().await;
        let manager = Manager::default();
        let settings = Builder::new()
            .connection("storage", store.provider())
            .spawn("settings", synordel_settings::run);
        settings.ready().await;
        let mut actions = Builder::new().connection("storage", store.provider());
        if let Some(provider) = exchange.clone() {
            actions = actions.connection("exchange", move |channel| provider(channel));
        }
        if let Some(provider) = writer {
            actions = actions.connection("exchange-write", move |channel| provider(channel));
        }
        let actions = actions
            .connection("components", manager.provider())
            .service::<Settings>("settings", &settings)
            .spawn("actions", synordel_actions::run);
        actions.ready().await;
        System {
            store,
            settings,
            actions,
            manager,
            desktop: Desktop::new(64, 64),
            exchange,
        }
    }

    /// The grants of a part of the desktop; add what is special about it.
    pub fn grants(&self) -> Builder {
        let grants = self
            .desktop
            .grants(Builder::new())
            .connection("storage", self.store.provider())
            .connection("components", self.manager.provider())
            .service::<Settings>("settings", &self.settings)
            .service::<Actions>("actions", &self.actions);
        match self.exchange.clone() {
            Some(provider) => grants.connection("exchange", move |channel| provider(channel)),
            None => grants,
        }
    }

    /// The grants of an application that shows one object.
    pub fn application(&self, object: ObjectId, name: &str) -> Builder {
        let (client, server) = Channel::create().expect("emulated kernel");
        self.store.serve_object(object, name, server);
        let (store, author) = (self.store.clone(), String::from(name));
        let open = move |channel| store.serve_object(object, &author, channel);
        self.desktop
            .grants(Builder::new())
            .capability("document", client)
            .connection("document", open)
    }

    /// The emulated compositor, for the popups of services.
    pub fn desktop(&self) -> &Desktop {
        &self.desktop
    }

    /// The user's word on irreversible actions, as the shell gives it.
    pub fn consent(&self) -> synordel_appkit::contracts::actions::consent::Client {
        let (client, server) = Channel::create().expect("emulated kernel");
        self.actions
            .deliver(<Consent as synordel_idl::Contract>::NAME, "shell", server);
        client.into()
    }

    /// Runs an application as component `name` and `play` with it.
    pub async fn run<A: App>(
        &self,
        name: &str,
        grants: Builder,
        setup: Setup,
        make: impl FnOnce(&mut Kit) -> A + 'static,
        play: impl AsyncFnOnce(Live<A>) + 'static,
    ) {
        // The store writes the real time, so the interface has the same day.
        let setup = Setup {
            wall: synordel_rt::time::unix_time(),
            ..setup
        };
        let component = grants.spawn(name, move |startup| async move {
            let mut kit = Kit::new(startup).expect("fonts");
            let app = make(&mut kit);
            let mut live = Live {
                stage: Stage::new(app, setup),
                kit,
            };
            live.settle().await;
            play(live).await;
        });
        assert_eq!(component.exit_code().await, 0);
    }
}

/// An application on the stage whose services are tasks of the same test.
pub struct Live<A: App> {
    stage: Stage<A>,
    pub kit: Kit,
}

impl<A: App> Deref for Live<A> {
    type Target = Stage<A>;

    fn deref(&self) -> &Stage<A> {
        &self.stage
    }
}

impl<A: App> DerefMut for Live<A> {
    fn deref_mut(&mut self) -> &mut Stage<A> {
        &mut self.stage
    }
}

/// A busy host can be slow.
const PATIENCE: Duration = Duration::from_secs(120);

impl<A: App> Live<A> {
    /// Lets the services answer until `happened`.
    pub async fn until(&mut self, what: &str, happened: impl Fn(&Stage<A>) -> bool) {
        let start = Instant::now();
        loop {
            self.stage.advance(10);
            if happened(&self.stage) {
                return;
            }
            assert!(
                start.elapsed() < PATIENCE,
                "{what} did not happen:\n{}",
                self.stage.outline()
            );
            sleep(Duration::from_millis(1)).await;
        }
    }

    /// Waits until something with this text is on the surface.
    pub async fn expect(&mut self, text: &str) {
        self.until(text, |stage| stage.outline().contains(text))
            .await;
    }

    /// Waits until this text is gone.
    pub async fn expect_gone(&mut self, text: &str) {
        let what = std::format!("end of {text}");
        self.until(&what, |stage| !stage.outline().contains(text))
            .await;
    }

    /// Lets everything come to rest that takes a moment.
    pub async fn settle(&mut self) {
        for _ in 0..40 {
            self.stage.advance(15);
            sleep(Duration::from_millis(1)).await;
        }
    }

    pub async fn press(&mut self, label: &str) {
        self.stage.click(label);
        self.settle().await;
    }

    /// Goes to a tab, counted from 0, by keyboard.
    pub async fn press_tab(&mut self, index: usize) {
        let all = self.stage.ui.describe();
        let mut tabs = all.iter().filter(|d| d.semantics.role == Role::Tabs);
        let label = tabs.next().expect("tabs").semantics.label.clone();
        self.stage.click(&label);
        self.stage.keys("Home");
        for _ in 0..index {
            self.stage.keys("Right");
        }
        self.settle().await;
    }

    pub async fn keys(&mut self, combination: &str) {
        self.stage.keys(combination);
        self.settle().await;
    }

    /// Without waiting, to measure what a key costs.
    pub fn keys_now(&mut self, combination: &str) {
        self.stage.keys(combination);
    }

    /// Types without waiting for what comes of it.
    pub fn type_now(&mut self, text: &str) {
        self.stage.type_text(text);
    }

    pub async fn enter(&mut self, text: &str) {
        self.stage.type_text(text);
        self.settle().await;
    }

    pub fn save(&self, folder: &str, name: &str) {
        save(self.stage.image(), folder, name);
    }
}

/// Component and object of a start.
pub type Launch = (String, Option<ObjectId>);

/// Answers like the component manager and remembers what was asked.
#[derive(Clone, Default)]
pub struct Manager {
    pub launched: Rc<RefCell<Vec<Launch>>>,
    pub busy: Rc<Cell<bool>>,
    /// The object each component shows, as the manager knows it.
    pub documents: Rc<RefCell<BTreeMap<String, ObjectId>>>,
}

impl Manager {
    pub fn provider(&self) -> impl Fn(Channel) + 'static {
        let manager = self.clone();
        move |channel| {
            let end: ServerEnd<Components> = channel.into();
            exec::spawn(components::serve(end, manager.clone()));
        }
    }
}

impl components::Server for Manager {
    async fn list(&self, _: &Context) -> Vec<Info> {
        let info = |id: &str, label: &str, opens: &[&str]| Info {
            id: id.into(),
            label: label.into(),
            application: !opens.is_empty(),
            state: State::Running,
            opens: opens.iter().map(|&kind| kind.into()).collect(),
            ..Info::default()
        };
        std::vec![
            info("storage", "Objektspeicher", &[]),
            info("note", "Notizeditor", &["text/*"]),
            info("image", "Bildbetrachter", &["image/*"]),
            info("object-space", "Objektraum", &["system/collection"]),
        ]
    }

    async fn system(&self, _: &Context) -> SystemInfo {
        SystemInfo {
            generation: 12,
            uptime_ns: 5_400_000_000_000,
            processors: 4,
            memory_total: 4 << 30,
            memory_free: 3 << 30,
            version: "0.1.0".into(),
            commit: "a3f3035c1b2d".into(),
            ..SystemInfo::default()
        }
    }

    async fn launch(
        &self,
        _: &Context,
        id: String,
        object: Option<ObjectId>,
        _: Vec<Property>,
    ) -> Result<u64, ComponentError> {
        if self.busy.get() {
            return Err(ComponentError::AlreadyRunning);
        }
        self.launched.borrow_mut().push((id, object));
        Ok(1)
    }

    async fn restart(&self, _: &Context, _: String) -> Result<(), ComponentError> {
        Err(ComponentError::Denied)
    }

    async fn terminate(&self, _: &Context, _: String) -> Result<(), ComponentError> {
        Err(ComponentError::Denied)
    }

    async fn log(&self, _: &Context, _: u32) -> Vec<String> {
        Vec::new()
    }

    async fn shutdown(&self, _: &Context, _: bool) -> Result<(), ComponentError> {
        Err(ComponentError::Denied)
    }

    async fn set_locale(&self, _: &Context, _: String) {}

    async fn document(&self, _: &Context, id: String, _: u64) -> Option<ObjectId> {
        self.documents.borrow().get(&id).copied()
    }
}
