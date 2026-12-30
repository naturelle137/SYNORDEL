//! A whole desktop on the emulated kernel: the real compositor, store engine,
//! settings, actions and intent service around the shell, and two
//! applications. Only the display, the input devices and the component manager
//! are played, so a test sees what a user sees.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use synordel_appkit::testing::save;
use synordel_appkit::ui::gfx::Image;
use synordel_contracts::actions::{Actions, Consent};
use synordel_contracts::common::{ObjectId, Property, Rect, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{self, ComponentError, Info, State, System};
use synordel_contracts::compositor::{Compositor, ShellControl};
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{self, DisplayError, Mode};
use synordel_contracts::image::ImageDecoder;
use synordel_contracts::input::{Sink, sink};
use synordel_contracts::intent::Intent;
use synordel_contracts::settings::{Settings, settings};
use synordel_contracts::storage::ObjectStore;
use synordel_contracts::{Connection, Contract, Subscribers};
use synordel_rt::exec;
use synordel_rt::sync::Notify;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Access, Channel, Mapping, Memory, Message, Startup};
use synordel_teststore::TestStore;

const PATIENCE: Duration = Duration::from_secs(120);
const PACE: Duration = Duration::from_millis(70);

// ---- the display ------------------------------------------------------------

pub struct Screen {
    mode: Mode,
    pixels: RefCell<Vec<u32>>,
    buffer: RefCell<Option<Mapping>>,
    pub presented: Cell<u32>,
    changed: Notify,
}

struct Shown(Rc<Screen>);

impl display::Server for Shown {
    async fn mode(&self, _: &display::Context) -> Mode {
        self.0.mode
    }

    async fn modes(&self, _: &display::Context) -> Vec<Mode> {
        vec![self.0.mode]
    }

    async fn set_mode(&self, _: &display::Context, _: Mode) -> Result<(), DisplayError> {
        Err(DisplayError::BadMode)
    }

    async fn attach_buffer(
        &self,
        _: &display::Context,
        buffer: Memory,
        width: u32,
        height: u32,
        _: u32,
    ) -> Result<u32, DisplayError> {
        self.0
            .buffer
            .replace(Some(buffer.map(Access::Read).unwrap()));
        self.0
            .pixels
            .replace(vec![0xff00_0000; (width * height) as usize]);
        Ok(1)
    }

    async fn present(
        &self,
        _: &display::Context,
        _: u32,
        damage: Vec<Rect>,
    ) -> Result<(), DisplayError> {
        let screen = &self.0;
        let width = screen.mode.width as usize;
        let stride = (width * 4).next_multiple_of(64) / 4;
        let buffer = screen.buffer.borrow();
        let source = buffer.as_ref().unwrap().as_slice_of::<u32>();
        let mut pixels = screen.pixels.borrow_mut();
        for rect in &damage {
            let (from, to) = (rect.x as usize, rect.x as usize + rect.width as usize);
            for y in rect.y as usize..(rect.y as u32 + rect.height) as usize {
                let row = &source[y * stride + from..y * stride + to];
                let target = &mut pixels[y * width + from..y * width + to];
                for (target, pixel) in target.iter_mut().zip(row) {
                    *target = pixel | 0xff00_0000;
                }
            }
        }
        screen.presented.set(screen.presented.get() + 1);
        screen.changed.notify_all();
        Ok(())
    }

    async fn detach_buffer(&self, _: &display::Context, _: u32) -> Result<(), DisplayError> {
        Ok(())
    }

    async fn set_cursor(
        &self,
        _: &display::Context,
        _: Memory,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
    ) -> Result<(), DisplayError> {
        Err(DisplayError::Unsupported)
    }

    async fn move_cursor(&self, _: &display::Context, _: u32, _: u32) {}
}

impl Screen {
    pub fn at(&self, x: u32, y: u32) -> u32 {
        self.pixels.borrow()[(y * self.mode.width + x) as usize] & 0xff_ffff
    }

    /// Whether the applications are at the left edge: the desktop is there.
    fn has_rail(&self) -> bool {
        if self.pixels.borrow().is_empty() {
            return false;
        }
        let area = (44..260).flat_map(|y| (8..48).map(move |x| (x, y)));
        let colors: BTreeSet<u32> = area.map(|(x, y)| self.at(x, y)).collect();
        colors.len() > 4
    }

    pub fn image(&self) -> Image {
        let pixels = self.pixels.borrow().clone();
        Image::from_pixels(self.mode.width, self.mode.height, pixels).unwrap()
    }
}

// ---- between shell and compositor --------------------------------------------

/// `ShellControl.windows`.
const WINDOWS: u32 = 3;
const NO_RESULT: u32 = 3;

/// Where a test gets between the shell and its lists of windows.
#[derive(Default)]
pub struct Way {
    /// They wait, and everything behind them.
    hold: Cell<bool>,
    /// The compositor cannot answer.
    pub refuse: Cell<bool>,
    pub lists: Cell<usize>,
    changed: Notify,
}

impl Way {
    pub fn hold(&self, hold: bool) {
        self.hold.set(hold);
        self.changed.notify_one();
    }

    async fn look_at(&self, message: &mut Message) {
        let word = |at: usize| u32::from_le_bytes(message.bytes[at..at + 4].try_into().unwrap());
        if word(0) == 0 || word(4) != WINDOWS {
            return;
        }
        if self.refuse.get() {
            message.bytes.truncate(16);
            message.bytes[12..].copy_from_slice(&NO_RESULT.to_le_bytes());
        }
        self.lists.set(self.lists.get() + 1);
        while self.hold.get() {
            self.changed.notified().await;
        }
    }

    /// Joins the ends of two channels.
    async fn join(self: Rc<Self>, shell: Channel, compositor: Channel) {
        let requests = async {
            while let Ok(mut message) = shell.receive().await {
                if compositor.send(&mut message).await.is_err() {
                    return;
                }
            }
        };
        let answers = async {
            while let Ok(mut message) = compositor.receive().await {
                self.look_at(&mut message).await;
                if shell.send(&mut message).await.is_err() {
                    return;
                }
            }
        };
        exec::select(requests, answers).await;
    }
}

// ---- the component manager --------------------------------------------------

type Launch = Box<dyn Fn(&str, Option<ObjectId>) -> Component>;

/// Answers like the component manager, and starts the applications.
pub struct Manager {
    list: RefCell<Vec<Info>>,
    clients: RefCell<Subscribers<components::EventSender>>,
    launch: RefCell<Option<Launch>>,
    running: RefCell<Vec<(u64, Component)>>,
    /// Numbers given to clients of the compositor.
    numbers: Rc<Cell<u64>>,
    /// What was asked for, for the tests.
    pub calls: RefCell<Vec<String>>,
}

struct Line {
    manager: Rc<Manager>,
    english: Cell<bool>,
}

/// id, German, English, icon, kinds of objects; no kinds: a service
type Part = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static [&'static str]>,
);

const PARTS: [Part; 12] = [
    (
        "init",
        "Komponentenverwaltung",
        "Component manager",
        "component",
        None,
    ),
    ("display", "Bildschirm", "Display", "component", None),
    ("nvme", "Datenträger", "Disk", "storage", None),
    ("xhci", "Eingabegeräte", "Input devices", "keyboard", None),
    (
        "storage",
        "Objektspeicher",
        "Object store",
        "object-space",
        None,
    ),
    (
        "compositor",
        "Fensterverwaltung",
        "Compositor",
        "view",
        None,
    ),
    (
        "object-space",
        "Objektraum",
        "Object space",
        "object-space",
        Some(&["system/collection"]),
    ),
    ("note", "Notiz", "Note", "note", Some(&["text/*"])),
    ("image", "Bild", "Image", "image", Some(&["image/*"])),
    ("monitor", "System", "System", "cpu", Some(&[])),
    ("console", "Konsole", "Console", "console", Some(&[])),
    (
        "configuration",
        "Konfiguration",
        "Configuration",
        "configuration",
        Some(&[]),
    ),
];

impl Manager {
    fn new(numbers: Rc<Cell<u64>>) -> Rc<Manager> {
        let info = |(id, german, _, icon, opens): Part| Info {
            id: id.into(),
            label: german.into(),
            icon: icon.into(),
            application: opens.is_some(),
            state: match opens {
                Some(_) => State::Stopped,
                None => State::Running,
            },
            instances: opens.is_none().into(),
            opens: opens.unwrap_or(&[]).iter().map(|&k| k.into()).collect(),
            ..Info::default()
        };
        Rc::new(Manager {
            list: RefCell::new(PARTS.map(info).into()),
            clients: RefCell::default(),
            launch: RefCell::new(None),
            running: RefCell::default(),
            numbers,
            calls: RefCell::default(),
        })
    }

    pub fn provider(self: &Rc<Self>) -> impl Fn(Channel) + 'static {
        let manager = self.clone();
        move |channel| {
            let connection: Connection<Components> = channel.into();
            manager.clients.borrow().add(connection.events());
            let line = Line {
                manager: manager.clone(),
                english: Cell::new(false),
            };
            drop(exec::spawn(async move {
                let _ = components::serve(connection, line).await;
            }));
        }
    }

    /// Something has happened to a component.
    pub fn change(&self, id: &str, change: impl FnOnce(&mut Info)) {
        {
            let mut list = self.list.borrow_mut();
            change(list.iter_mut().find(|info| info.id == id).unwrap());
        }
        self.clients.borrow().emit(|client| client.changed(id));
    }

    /// Ends the applications without asking them.
    pub fn crash(&self, id: &str) {
        let mut running = self.running.borrow_mut();
        running.retain(|(_, component)| {
            if component.name() == id {
                component.kill();
            }
            component.name() != id
        });
        drop(running);
        self.change(id, |info| (info.state, info.instances) = (State::Failed, 0));
    }

    fn start(self: &Rc<Self>, id: &str, object: Option<ObjectId>) -> Component {
        let launch = self.launch.borrow();
        let component = launch.as_ref().unwrap()(id, object);
        let (manager, own) = (self.clone(), component.clone());
        drop(exec::spawn(async move {
            own.exit_code().await;
            let id = own.name().to_string();
            if manager.count(&id) > 0 {
                manager.change(&id, |info| {
                    info.instances = info.instances.saturating_sub(1);
                    if info.instances == 0 && info.state == State::Running {
                        info.state = State::Stopped;
                    }
                });
            }
        }));
        component
    }

    pub fn count(&self, id: &str) -> u32 {
        let list = self.list.borrow();
        list.iter().find(|info| info.id == id).unwrap().instances
    }
}

impl components::Server for Line {
    async fn list(&self, _: &components::Context) -> Vec<Info> {
        let mut list = self.manager.list.borrow().clone();
        if self.english.get() {
            for (info, part) in list.iter_mut().zip(PARTS) {
                info.label = part.2.into();
            }
        }
        list
    }

    async fn system(&self, _: &components::Context) -> System {
        System {
            uptime_ns: 90_000_000_000,
            memory_total: 1 << 32,
            memory_free: 1 << 31,
            ..System::default()
        }
    }

    async fn launch(
        &self,
        _: &components::Context,
        id: String,
        object: Option<ObjectId>,
        _: Vec<Property>,
    ) -> Result<u64, ComponentError> {
        let manager = &self.manager;
        let with = if object.is_some() { " object" } else { "" };
        manager
            .calls
            .borrow_mut()
            .push(format!("launch {id}{with}"));
        if id == "monitor" && manager.count(&id) > 0 {
            return Err(ComponentError::AlreadyRunning);
        }
        if object.is_some() && id == "console" {
            return Err(ComponentError::Denied);
        }
        let before = manager.numbers.get();
        let component = manager.start(&id, object);
        while manager.numbers.get() == before {
            sleep(Duration::from_millis(1)).await;
        }
        let number = manager.numbers.get();
        manager.running.borrow_mut().push((number, component));
        manager.change(&id, |info| {
            info.state = State::Running;
            info.instances += 1;
        });
        Ok(number)
    }

    async fn restart(&self, _: &components::Context, id: String) -> Result<(), ComponentError> {
        self.manager
            .calls
            .borrow_mut()
            .push(format!("restart {id}"));
        Ok(())
    }

    async fn terminate(&self, _: &components::Context, id: String) -> Result<(), ComponentError> {
        self.manager
            .calls
            .borrow_mut()
            .push(format!("terminate {id}"));
        Ok(())
    }

    async fn log(&self, _: &components::Context, _: u32) -> Vec<String> {
        Vec::new()
    }

    async fn shutdown(&self, _: &components::Context, reboot: bool) -> Result<(), ComponentError> {
        self.manager
            .calls
            .borrow_mut()
            .push(format!("shutdown {reboot}"));
        Ok(())
    }

    async fn set_locale(&self, _: &components::Context, locale: String) {
        self.english.set(locale.starts_with("en"));
    }

    async fn document(&self, _: &components::Context, _: String, _: u64) -> Option<ObjectId> {
        None
    }
}

// ---- a small application ------------------------------------------------------

mod application {
    use super::*;
    use synordel_appkit::ui::*;
    use synordel_appkit::{Link, glyph};
    use synordel_contracts::storage::ObjectInfo;

    pub struct Viewer {
        pub name: String,
        pub storage: Link<ObjectStore>,
        pub object: Option<ObjectId>,
        pub window: synordel_appkit::WindowHandle,
        pub icon: String,
        pub text: String,
    }

    impl App for Viewer {
        type Message = Option<(ObjectInfo, String)>;

        fn start(&mut self, _: &Cx) -> Task<Self::Message> {
            let Some(object) = self.object else {
                return Task::none();
            };
            let storage = self.storage.clone();
            let read = async move {
                let store = storage.client().await?;
                let info = store.info(object).await.ok()?;
                let access = synordel_contracts::storage::object_store::Access {
                    read: true,
                    ..Default::default()
                };
                let data = store.open(object, access, "test").await.ok()?;
                let bytes = data.into_client().read(0, 4000).await.ok()?;
                Some((info, String::from_utf8_lossy(&bytes).into_owned()))
            };
            Task::perform(read, |found| found)
        }

        fn view(&self, _: &Cx) -> Element<Self::Message> {
            let body = text(self.text.as_str()).role(TextRole::Reading).wrap();
            scroll(body.padding(24)).into()
        }

        fn update(&mut self, message: Self::Message, _: &Cx) -> Task<Self::Message> {
            if let Some((info, text)) = message {
                self.window.set_object(Some(info.id), glyph(&info.kind));
                self.name = info.name;
                if info.kind.starts_with("text/") {
                    self.text = text;
                }
            }
            Task::none()
        }

        fn title(&self, _: &Cx) -> Option<String> {
            Some(self.name.clone())
        }
    }
}

// ---- everything together ------------------------------------------------------

/// How the desktop starts.
#[derive(Clone)]
pub struct Setup {
    pub width: u32,
    pub height: u32,
    pub settings: Vec<(&'static str, Value)>,
    /// Closes the greeting of a new system.
    pub greeted: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            width: 1280,
            height: 800,
            settings: Vec::new(),
            greeted: true,
        }
    }
}

pub struct World {
    pub setup: Setup,
    pub store: TestStore,
    pub screen: Rc<Screen>,
    pub manager: Rc<Manager>,
    pub compositor: Component,
    pub actions: Component,
    pub settings: Component,
    pub shell: Component,
    pub way: Rc<Way>,
    services: Vec<Component>,
    input: sink::Client,
    numbers: Rc<Cell<u64>>,
    pointer: Cell<(i32, i32)>,
    /// How long nothing may change before the picture counts as calm, a third
    /// of it: more on a computer that is busy with other things.
    pace: Cell<Duration>,
}

fn fonts(mut builder: Builder) -> Builder {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../brand/generated/fonts");
    for name in [
        "inter-regular",
        "inter-medium",
        "inter-semibold",
        "manrope-semibold",
        "jetbrainsmono-regular",
    ] {
        let data = std::fs::read(format!("{folder}/{name}.ttf")).unwrap();
        let memory = Memory::create(data.len()).unwrap();
        memory.write(0, &data).unwrap();
        builder = builder
            .capability(&format!("font/{name}"), memory)
            .argument(&format!("font/{name}.size"), Value::Int(data.len() as i64));
    }
    builder
}

fn start_compositor(screen: &Rc<Screen>) -> Component {
    let screen = screen.clone();
    fonts(Builder::new())
        .connection("display", move |channel| {
            let connection: Connection<Display> = channel.into();
            let server = Shown(screen.clone());
            drop(exec::spawn(async move {
                let _ = display::serve(connection, server).await;
            }));
        })
        .spawn("compositor", synordel_compositor::run)
}

impl World {
    pub async fn new() -> World {
        World::with(Setup::default()).await
    }

    pub async fn with(setup: Setup) -> World {
        let store = TestStore::new().await;
        fill(&store).await;
        World::on(store, setup).await
    }

    /// The system starts with this store, as after switching it on.
    pub async fn on(store: TestStore, setup: Setup) -> World {
        let screen = Rc::new(Screen {
            mode: Mode {
                width: setup.width,
                height: setup.height,
                refresh_millihertz: 0,
            },
            pixels: RefCell::default(),
            buffer: RefCell::default(),
            presented: Cell::new(0),
            changed: Notify::new(),
        });
        let start = Instant::now();
        let compositor = start_compositor(&screen);
        compositor.ready().await;
        let numbers = Rc::new(Cell::new(0));
        let manager = Manager::new(numbers.clone());

        let settings = Builder::new()
            .connection("storage", store.provider())
            .spawn("settings", synordel_settings::run);
        settings.ready().await;
        let client = settings.connect::<Settings>().unwrap();
        for (key, value) in &setup.settings {
            client.set(key, value).await.unwrap();
        }
        let actions = Builder::new()
            .connection("storage", store.provider())
            .connection("components", manager.provider())
            .service::<Settings>("settings", &settings)
            .spawn("actions", synordel_actions::run);
        actions.ready().await;
        let intent = Builder::new()
            .connection("storage", store.provider())
            .service::<Settings>("settings", &settings)
            .service::<Actions>("actions", &actions)
            .spawn("intent", synordel_intent::run);
        intent.ready().await;
        let decoder = Builder::new().spawn("decoder-png", synordel_decoder_png::run);
        decoder.ready().await;
        let jpeg = Builder::new().spawn("decoder-jpeg", synordel_decoder_jpeg::run);
        jpeg.ready().await;

        // Every way to the compositor counts, so that the numbers are known.
        let to_compositor = {
            let (compositor, numbers) = (compositor.clone(), numbers.clone());
            move |contract: &'static str, component: &str| {
                let (compositor, numbers) = (compositor.clone(), numbers.clone());
                let component = component.to_string();
                move |channel: Channel| {
                    numbers.set(numbers.get() + 1);
                    compositor.deliver(contract, &component, channel);
                }
            }
        };
        let launch = {
            let (store, manager) = (store.clone(), manager.clone());
            let (actions, to_compositor) = (actions.clone(), to_compositor.clone());
            move |id: &str, object: Option<ObjectId>| {
                let builder = fonts(Builder::new())
                    .connection("compositor", to_compositor(Compositor::NAME, id))
                    .connection("storage", store.provider())
                    .connection("components", manager.provider())
                    .service::<Actions>("actions", &actions);
                if id == "console" {
                    return builder.spawn(id, synordel_console::run);
                }
                let part = PARTS.iter().find(|part| part.0 == id).unwrap();
                let (name, icon) = (part.1.to_string(), part.3.to_string());
                builder.spawn(id, move |startup: Startup| {
                    synordel_appkit::run(startup, move |kit| {
                        kit.options.icon.clone_from(&icon);
                        kit.options.size = (620, 420);
                        application::Viewer {
                            name,
                            icon,
                            storage: kit.link("storage"),
                            object,
                            window: kit.window().clone(),
                            text: String::new(),
                        }
                    })
                })
            }
        };
        manager.launch.replace(Some(Box::new(launch)));

        let way = Rc::new(Way::default());
        let to_way = {
            let (way, deliver) = (way.clone(), to_compositor(ShellControl::NAME, "shell"));
            move |channel| {
                let (near, far) = Channel::create().unwrap();
                deliver(far);
                drop(exec::spawn(way.clone().join(channel, near)));
            }
        };
        let shell = fonts(Builder::new())
            .connection("shell", to_way)
            .connection("storage", store.provider())
            .connection("components", manager.provider())
            .service::<Settings>("settings", &settings)
            .service::<Actions>("actions", &actions)
            .service::<Consent>("consent", &actions)
            .service::<Intent>("intent", &intent)
            .service::<ImageDecoder>("decoder", &decoder)
            .service::<ImageDecoder>("decoder-jpeg", &jpeg)
            .spawn("shell", synordel_shell::run);
        let input = {
            let (client, server) = Channel::create().unwrap();
            to_compositor(Sink::NAME, "xhci")(server);
            client.into()
        };
        let world = World {
            setup,
            store,
            screen,
            manager,
            compositor,
            actions,
            settings,
            shell,
            way,
            services: vec![intent, decoder, jpeg],
            input,
            numbers,
            pointer: Cell::new((0, 0)),
            pace: Cell::new(PACE),
        };
        world
            .until("the desktop", async || world.screen.has_rail())
            .await;
        let pace = start.elapsed() / 3;
        world.pace.set(pace.clamp(PACE, PACE * 20));
        world.settle().await;
        if world.setup.greeted {
            world.key("esc").await;
            world.settle().await;
        }
        world
    }

    /// The system goes down and comes up again with the same objects.
    pub async fn reboot(self) -> World {
        let World {
            store,
            shell,
            compositor,
            actions,
            settings,
            services,
            manager,
            setup,
            ..
        } = self;
        shell.terminate().await;
        for (_, component) in manager.running.take() {
            component.terminate().await;
        }
        for service in services.iter().chain([&actions, &settings]) {
            service.terminate().await;
        }
        compositor.terminate().await;
        store.restart();
        let setup = Setup {
            greeted: false,
            ..setup
        };
        World::on(store, setup).await
    }

    // ---- waiting ------------------------------------------------------------

    /// Until the picture stays the same.
    pub async fn settle(&self) {
        let start = Instant::now();
        let mut before = None;
        let mut calm = 0;
        while calm < 3 {
            assert!(start.elapsed() < PATIENCE, "the picture never rests");
            sleep(self.pace.get()).await;
            let now = Some(self.screen.pixels.borrow().clone());
            calm = if now == before { calm + 1 } else { 0 };
            before = now;
        }
    }

    pub async fn until(&self, what: &str, mut done: impl AsyncFnMut() -> bool) {
        let waiting = async {
            while !done().await {
                sleep(Duration::from_millis(10)).await;
            }
        };
        if timeout(PATIENCE, waiting).await.is_err() {
            self.save("failure");
            panic!("it never came to this: {what}");
        }
    }

    pub fn save(&self, name: &str) {
        save(&self.screen.image(), "shell", name);
    }

    pub async fn shot(&self, name: &str) {
        self.settle().await;
        self.save(name);
    }

    // ---- input --------------------------------------------------------------

    fn press(&self, usage: u16, down: bool) {
        self.input.key(usage, down).unwrap();
    }

    /// Keys held together, such as `ctrl+space`.
    pub async fn key(&self, chord: &str) {
        let usages: Vec<u16> = chord.split('+').map(usage).collect();
        for usage in &usages {
            self.press(*usage, true);
        }
        for usage in usages.iter().rev() {
            self.press(*usage, false);
        }
        exec::yield_now().await;
    }

    /// Types with the German layout.
    pub async fn write(&self, text: &str) {
        for c in text.chars() {
            let (usage, shift) = character(c);
            if shift {
                self.press(0xE1, true);
            }
            self.press(usage, true);
            self.press(usage, false);
            if shift {
                self.press(0xE1, false);
            }
            exec::yield_now().await;
        }
    }

    pub async fn hold(&self, chord: &str, time: Duration) {
        let usages: Vec<u16> = chord.split('+').map(usage).collect();
        for usage in &usages {
            self.press(*usage, true);
        }
        sleep(time).await;
        for usage in usages.iter().rev() {
            self.press(*usage, false);
        }
    }

    pub async fn move_to(&self, x: i32, y: i32) {
        self.pointer.set((x, y));
        let part = |v: i32, all: u32| ((2 * v as u32 + 1) * 32768) / all;
        let (x, y) = (part(x, self.setup.width), part(y, self.setup.height));
        self.input.pointer_absolute(x, y).unwrap();
        // The next event may depend on what is below the pointer now.
        sleep(Duration::from_millis(25)).await;
    }

    pub async fn button(&self, button: sink::Button, down: bool) {
        self.input.button(button, down).unwrap();
        sleep(Duration::from_millis(25)).await;
    }

    pub async fn click(&self, x: i32, y: i32) {
        self.move_to(x, y).await;
        self.button(sink::Button::Left, true).await;
        self.button(sink::Button::Left, false).await;
    }

    pub async fn right_click(&self, x: i32, y: i32) {
        self.move_to(x, y).await;
        self.button(sink::Button::Right, true).await;
        self.button(sink::Button::Right, false).await;
    }

    /// At once, as a busy computer must not get between the two clicks.
    pub async fn double_click(&self, x: i32, y: i32) {
        self.move_to(x, y).await;
        for down in [true, false, true, false] {
            self.input.button(sink::Button::Left, down).unwrap();
        }
        sleep(Duration::from_millis(25)).await;
    }

    /// Opens what lies there; again if a very busy computer has torn the clicks
    /// apart.
    pub async fn open(&self, x: i32, y: i32) {
        let before = self.windows().await.len();
        for _ in 0..8 {
            self.double_click(x, y).await;
            let opened = async {
                while self.windows().await.len() == before {
                    sleep(Duration::from_millis(10)).await;
                }
            };
            if timeout(Duration::from_secs(3), opened).await.is_ok() {
                return;
            }
        }
        panic!("nothing opens at {x} {y}");
    }

    pub async fn drag(&self, from: (i32, i32), to: (i32, i32)) {
        self.move_to(from.0, from.1).await;
        self.button(sink::Button::Left, true).await;
        for step in 1..=4 {
            let part = |a: i32, b: i32| a + (b - a) * step / 4;
            self.move_to(part(from.0, to.0), part(from.1, to.1)).await;
        }
        self.button(sink::Button::Left, false).await;
    }

    // ---- looking ------------------------------------------------------------

    /// Names of the contexts in the store, in the order of the tabs.
    pub async fn contexts(&self) -> Vec<String> {
        let mut all = self.store.all("system/context").await;
        all.retain(|context| !context.recovery);
        let order = |info: &synordel_contracts::storage::ObjectInfo| {
            let order = info.properties.iter().find(|p| p.name == "order");
            match order.map(|p| &p.value) {
                Some(Value::Int(order)) => *order,
                _ => 0,
            }
        };
        all.sort_by_key(|info| (order(info), info.created));
        all.into_iter().map(|info| info.name).collect()
    }

    pub async fn object(&self, kind: &str, name: &str) -> Option<ObjectId> {
        let all = self.store.all(kind).await;
        let found = all.iter().find(|o| o.name == name && !o.recovery);
        found.map(|o| o.id)
    }

    /// Windows as the shell sees them, the topmost first.
    pub async fn windows(&self) -> Vec<synordel_contracts::compositor::shell_control::Window> {
        self.numbers.set(self.numbers.get() + 1);
        let shell = self.compositor.connect::<ShellControl>().unwrap();
        shell.windows().await.unwrap()
    }

    /// Name of the context the user was in last, as the store has it.
    pub async fn last_context(&self) -> String {
        let active = |info: &synordel_contracts::storage::ObjectInfo| {
            let active = info.properties.iter().find(|p| p.name == "active");
            match active.map(|p| &p.value) {
                Some(Value::Time(time)) => *time,
                _ => 0,
            }
        };
        let all = self.store.all("system/context").await;
        all.into_iter().max_by_key(active).unwrap().name
    }

    pub fn settings_client(&self) -> settings::Client {
        self.settings.connect::<Settings>().unwrap()
    }

    /// What waits for the user's word.
    pub async fn requests(&self) -> usize {
        let (client, server) = Channel::create().unwrap();
        // Only the shell may ask.
        self.actions.deliver(Consent::NAME, "shell", server);
        let consent = synordel_contracts::actions::consent::Client::from(client);
        consent.requests().await.unwrap().len()
    }

    /// Everybody else than the shell.
    pub fn actions_of(&self, component: &str) -> synordel_contracts::actions::actions::Client {
        let (client, server) = Channel::create().unwrap();
        self.actions.deliver(Actions::NAME, component, server);
        client.into()
    }
}

/// What a new system contains, like `components/storage/src/welcome.rs`.
pub async fn fill(store: &TestStore) {
    let note = async |name: &str, text: &str| store.add("text/note", name, text).await;
    let project = store
        .add("system/collection", "Beispiel: Balkon bepflanzen", "")
        .await;
    let idea = note("Idee für den Balkon", "Mehr Grün, wenig Arbeit.").await;
    let sketch = picture(store, "Skizze vom Balkon", [0x22, 0x70, 0x4B]).await;
    let shopping = note("Einkaufsliste Balkon", "Erde, Kästen, Samen").await;
    let plan = note("Pflanzplan", "Links Kapuzinerkresse, rechts Kräuter.").await;
    for member in [idea, sketch, shopping, plan] {
        store.contain(project, member).await;
    }
    let client = store.client();
    for (source, kind, target) in [
        (plan, "derived-from", idea),
        (shopping, "derived-from", plan),
        (sketch, "about", plan),
    ] {
        let relation = synordel_contracts::storage::Relation {
            source,
            target,
            kind: kind.into(),
            confidence: 100,
            ..Default::default()
        };
        client.relate(&relation).await.unwrap();
    }
    let symbol = picture(store, "Das Zeichen von Synordel", [0x2E, 0x6D, 0xB5]).await;
    let keyboard = note(
        "Tastatur im Überblick",
        "Strg+Leertaste: sagen, was du tun willst",
    )
    .await;
    let welcome = note(
        "Willkommen bei Synordel",
        "Synordel kennt keine Dateien, Ordner und Pfade. Alles, womit du arbeitest, ist ein Objekt.",
    )
    .await;
    let relation = synordel_contracts::storage::Relation {
        source: welcome,
        target: project,
        kind: "about".into(),
        confidence: 100,
        ..Default::default()
    };
    client.relate(&relation).await.unwrap();
    let first = store.add("system/collection", "Erste Schritte", "").await;
    for member in [welcome, keyboard, symbol] {
        store.contain(first, member).await;
    }
}

/// A picture with a frame of one colour, 320 x 200.
pub async fn picture(store: &TestStore, name: &str, color: [u8; 3]) -> ObjectId {
    let (width, height) = (320, 200);
    let inside = |x: u32, y: u32| (40..280).contains(&x) && (30..170).contains(&y);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            pixels.extend(if inside(x, y) {
                [0x10, 0x18, 0x20]
            } else {
                color
            });
        }
    }
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    let origin = synordel_contracts::common::Origin::User;
    let client = store.client();
    let created = client.create("image/png", name, &file, &[], origin, "test");
    created.await.unwrap().id
}

fn usage(key: &str) -> u16 {
    match key {
        "ctrl" => 0xE0,
        "shift" => 0xE1,
        "alt" => 0xE2,
        "super" => 0xE3,
        "enter" => 0x28,
        "esc" => 0x29,
        "backspace" => 0x2A,
        "tab" => 0x2B,
        "space" => 0x2C,
        "f2" => 0x3B,
        "f4" => 0x3D,
        "delete" => 0x4C,
        "pageup" => 0x4B,
        "pagedown" => 0x4E,
        "right" => 0x4F,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        "menu" => 0x65,
        digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
            match digit.as_bytes()[0] {
                b'0' => 0x27,
                digit => u16::from(digit - b'1') + 0x1E,
            }
        }
        letter => character(letter.chars().next().unwrap()).0,
    }
}

/// Key of a character on a German keyboard, and whether Shift is held.
fn character(c: char) -> (u16, bool) {
    let lower = c.to_lowercase().next().unwrap();
    let usage = match lower {
        'y' => 0x1D,
        'z' => 0x1C,
        'a'..='z' => lower as u16 - 'a' as u16 + 4,
        '1'..='9' => lower as u16 - '1' as u16 + 0x1E,
        '0' => 0x27,
        ' ' => 0x2C,
        'ß' => 0x2D,
        'ü' => 0x2F,
        'ö' => 0x33,
        'ä' => 0x34,
        ',' => 0x36,
        '.' => 0x37,
        '-' => 0x38,
        '+' => 0x30,
        '*' => return (0x30, true),
        '"' => return (0x1F, true),
        '/' => return (0x24, true),
        other => panic!("{other} is not on this keyboard"),
    };
    (usage, c != lower)
}
