//! State and messages.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::actions::actions::AuditEntry;
use synordel_appkit::contracts::actions::{Actions, Outcome};
use synordel_appkit::contracts::audio::{self, AudioControl, audio_control};
use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::components::components::{ComponentError, System};
use synordel_appkit::contracts::network::network_status::{self, State as NetworkState};
use synordel_appkit::contracts::network::time_sync::{self, State as TimeState};
use synordel_appkit::contracts::network::{NetworkStatus, TimeSync};
use synordel_appkit::contracts::settings::Settings;
use synordel_appkit::contracts::settings::settings::{self, Group, Setting, SettingsError};
use synordel_appkit::contracts::storage::object_store::{self, Access, Medium, Stats};
use synordel_appkit::contracts::storage::{ObjectStore, Query, VersionId};
use synordel_appkit::contracts::update::Update;
use synordel_appkit::contracts::update::update::{self, UpdateError};
use synordel_appkit::ui::*;
use synordel_appkit::{Connections, Explain, Kit, Link, invoke, outcome_toast, undo};
use synordel_i18n::Language;
use synordel_objects_ui::content::{self, Problem};
use synordel_objects_ui::versions::Versions;

use crate::pages;
use crate::past;
use crate::texts::Texts;

/// Kind of the object the settings service keeps everything in.
const KIND: &str = "system/configuration";
/// Pause after which a typed text counts.
const TYPING: Duration = Duration::from_millis(700);
/// How long closing waits for the service.
const LAST_CHANCE: Duration = Duration::from_millis(1500);
/// Largest configuration that is read.
const MAX_TEXT: u64 = 256 << 10;
/// Entries of the log on the page about intelligence.
const ENTRIES: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Group(Group),
    History,
    About,
}

pub const PAGES: [Page; 9] = [
    Page::Group(Group::General),
    Page::Group(Group::Appearance),
    Page::Group(Group::Input),
    Page::Group(Group::Sound),
    Page::Group(Group::Intelligence),
    Page::Group(Group::System),
    Page::Group(Group::Network),
    Page::History,
    Page::About,
];

/// Text of a version.
type Content = Result<Rc<str>, Problem>;

/// What the page about sound shows besides settings.
#[derive(Clone, Debug)]
pub struct Sound {
    pub state: audio_control::State,
    /// Names of the components, by their id.
    pub labels: BTreeMap<String, String>,
}

/// The configuration as an object.
#[derive(Clone, Debug)]
pub struct Past {
    pub object: ObjectId,
    pub versions: Versions,
}

/// What the page about the system shows besides constants.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    pub system: Option<System>,
    pub storage: Option<(Stats, Medium)>,
}

#[derive(Clone)]
pub enum Message {
    Connections,
    Show(Page),
    Settings(Rc<Vec<Setting>>),
    Set(String, Value),
    /// Setting, value before and answer.
    Done(Rc<Setting>, Value, Result<(), String>),
    Type(String, String),
    Typed,
    Try(String),

    Past(Option<Rc<Past>>),
    Look(u64),
    Compared(u64, Content),
    Restore(VersionId),
    Restored(Rc<Result<Outcome, String>>),
    Undo(u64),
    Undone(Result<String, String>),

    Machine(Rc<Machine>),
    Audit(Rc<Vec<AuditEntry>>),
    /// State of the connection and of the clock.
    Network(Rc<NetworkState>),
    Time(Rc<TimeState>),
    /// Text of a licence: title and text.
    Read(&'static str, &'static str),
    CloseReading,
    Closed,

    /// State of updates.
    Update(Rc<update::State>),
    Search,
    Install(String),
    InstallFailed(String),
    Restart,
    Restarted(bool),

    Sound(Option<Rc<Sound>>),
    Volume(u32),
    Muted(bool),
    ComponentVolume(String, u32),
    Preview(audio::Sound),
}

pub struct Configuration {
    pub(crate) connections: Connections,
    settings_link: Link<Settings>,
    actions: Link<Actions>,
    store: Link<ObjectStore>,
    components: Link<Components>,
    loudness: Link<AudioControl>,
    network: Link<NetworkStatus>,
    time: Link<TimeSync>,
    updates: Link<Update>,
    /// `None` before the service has answered.
    pub(crate) update: Option<Rc<update::State>>,
    /// Why the last installation has failed.
    pub(crate) update_problem: Option<String>,
    /// `None` before the service has answered.
    pub(crate) link: Option<Rc<NetworkState>>,
    pub(crate) clock: Option<Rc<TimeState>>,
    language: Language,
    pub(crate) page: Page,
    pub(crate) settings: Option<Rc<Vec<Setting>>>,
    /// Text being typed for a setting.
    pub(crate) typing: Option<(String, String)>,
    /// Values on their way to the service.
    saving: usize,
    closing: bool,
    /// Field to try the keyboard.
    pub(crate) attempt: String,
    pub(crate) past: Option<Rc<Past>>,
    /// The store has answered whether there is a history.
    pub(crate) past_known: bool,
    /// Version looked at, and what it would change.
    pub(crate) look: Option<(u64, Option<Content>)>,
    pub(crate) machine: Rc<Machine>,
    pub(crate) audit: Rc<Vec<AuditEntry>>,
    pub(crate) reading: Option<(&'static str, TextBuffer)>,
    pub(crate) sound: Option<Rc<Sound>>,
}

impl Configuration {
    pub fn new(kit: &Kit) -> Configuration {
        Configuration {
            connections: kit.connections().clone(),
            settings_link: kit.link("settings"),
            actions: kit.link("actions"),
            store: kit.link("storage"),
            components: kit.link("components"),
            loudness: kit.link("loudness"),
            network: kit.link("network"),
            time: kit.link("time"),
            updates: kit.link("update"),
            update: None,
            update_problem: None,
            link: None,
            clock: None,
            language: Language::default(),
            // Opened on one page from elsewhere, such as the bar.
            page: match kit.startup().argument("page") {
                Some(Value::Text(page)) if page == "network" => Page::Group(Group::Network),
                _ => PAGES[0],
            },
            settings: None,
            typing: None,
            saving: 0,
            closing: false,
            attempt: String::new(),
            past: None,
            past_known: false,
            look: None,
            machine: Rc::default(),
            audit: Rc::default(),
            reading: None,
            sound: None,
        }
    }

    fn follow_settings(&self) -> Task<Message> {
        let language = self.language;
        let follow =
            self.settings_link
                .follow(move |service: settings::Client, sender| async move {
                    let _ = service.set_locale(language.code());
                    let mut events = service.events();
                    while let Ok(all) = service.all().await {
                        sender.send(Message::Settings(Rc::new(all)));
                        if events.next().await.is_none() {
                            return;
                        }
                    }
                });
        follow.keyed("settings")
    }

    fn follow_sound(&self) -> Task<Message> {
        let components = self.components.clone();
        self.loudness
            .follow(move |loudness: audio_control::Client, sender| {
                let components = components.clone();
                async move {
                    let mut events = loudness.events();
                    let Ok(mut state) = loudness.state().await else {
                        return;
                    };
                    loop {
                        let list = components.call::<_, core::convert::Infallible, _, _>(
                            |components| async move { components.list().await },
                        );
                        let list = list.await.unwrap_or_default().into_iter();
                        let labels = list.map(|info| (info.id, info.label)).collect();
                        sender.send(Message::Sound(Some(Rc::new(Sound { state, labels }))));
                        let Some(audio_control::Event::Changed { state: next }) =
                            events.next().await
                        else {
                            return;
                        };
                        state = next;
                    }
                }
            })
            .keyed("sound")
    }

    /// Asks the mixer for something; it says what has changed.
    fn loudness<F, R>(&self, request: F) -> Task<Message>
    where
        F: Fn(audio_control::Client) -> R + 'static,
        R: Future<Output = Result<(), synordel_idl::CallError>> + 'static,
    {
        let link = self.loudness.clone();
        let ask = async move {
            let _ = link.call(request).await;
        };
        Task::run(move |_| ask)
    }

    /// Shown at once; the mixer says the same a moment later.
    fn change_sound(&mut self, change: impl FnOnce(&mut audio_control::State)) {
        if let Some(sound) = &mut self.sound {
            change(&mut Rc::make_mut(sound).state);
        }
    }

    /// The versions of the configuration, again whenever it has changed.
    fn follow_past(&self) -> Task<Message> {
        self.store
            .follow(|store: object_store::Client, sender| async move {
                let mut events = store.events();
                let mut known = None;
                loop {
                    let past = read_past(&store).await;
                    match past {
                        Ok(past) => {
                            known = past.as_ref().map(|past| past.object);
                            sender.send(Message::Past(past.map(Rc::new)));
                        }
                        Err(Problem::Store(error)) if error.is_disconnected() => return,
                        // A later change tells more.
                        Err(_) => sender.send(Message::Past(None)),
                    }
                    loop {
                        let Some(object_store::Event::Changed { id, .. }) = events.next().await
                        else {
                            return;
                        };
                        // Without a configuration any object can become it.
                        if known.is_none_or(|known| known == id) || id == ObjectId::default() {
                            break;
                        }
                    }
                }
            })
    }

    fn follow_network(&self) -> Task<Message> {
        let network = self
            .network
            .follow(|service: network_status::Client, sender| async move {
                let mut events = service.events();
                let mut state = service.state().await.ok();
                while let Some(known) = state {
                    sender.send(Message::Network(Rc::new(known)));
                    state = events.next().await.map(|event| match event {
                        network_status::Event::Changed { state } => state,
                    });
                }
            });
        let time = self
            .time
            .follow(|service: time_sync::Client, sender| async move {
                let mut events = service.events();
                let mut state = service.state().await.ok();
                while let Some(known) = state {
                    sender.send(Message::Time(Rc::new(known)));
                    state = events.next().await.map(|event| match event {
                        time_sync::Event::Changed { state } => state,
                    });
                }
            });
        network.and(time)
    }

    /// State of updates, again whenever it changes.
    fn follow_update(&self) -> Task<Message> {
        let language = self.language;
        let follow = self
            .updates
            .follow(move |service: update::Client, sender| async move {
                let _ = service.set_locale(language.code());
                let mut events = service.events();
                let mut state = service.state().await.ok();
                while let Some(known) = state {
                    sender.send(Message::Update(Rc::new(known)));
                    state = events.next().await.map(|event| match event {
                        update::Event::Changed { state } => state,
                    });
                }
            });
        follow.keyed("update")
    }

    /// Reads the exchange folder for packages. What is found arrives as events.
    fn search(&self) -> Task<Message> {
        let link = self.updates.clone();
        let language = self.language;
        Task::run(move |sender: Sender<Message>| async move {
            let Some(service) = link.client().await else {
                return;
            };
            let _ = service.set_locale(language.code());
            if let Ok(state) = service.search().await {
                sender.send(Message::Update(Rc::new(state)));
            }
        })
        .keyed("search")
    }

    fn install(&mut self, file: String, cx: &Cx) -> Task<Message> {
        self.update_problem = None;
        let (link, locale) = (self.updates.clone(), cx.locale);
        let install = async move {
            let t = Texts::new(locale);
            let service = link.client().await.ok_or_else(|| t.update_gone())?;
            let result = service.install(&file).await;
            result.map_err(|error| match error.service() {
                Some(UpdateError::NoRoom) => t.update_no_room(),
                Some(UpdateError::Disk) => t.update_disk(),
                Some(UpdateError::Unconfirmed) => t.update_unconfirmed(),
                Some(UpdateError::Refused) => t.update_refused(),
                Some(UpdateError::Gone) => t.update_file_gone(),
                Some(UpdateError::Busy | UpdateError::Unsupported) | None => t.update_gone(),
            })
        };
        Task::perform(
            async move { install.await.err().map(String::from) },
            |problem| match problem {
                Some(problem) => Message::InstallFailed(problem),
                None => Message::Closed,
            },
        )
    }

    fn setting(&self, key: &str) -> Option<&Setting> {
        self.settings.as_ref()?.iter().find(|s| s.key == key)
    }

    fn set(&mut self, key: &str, value: Value) -> Task<Message> {
        let Some(setting) = self.setting(key).cloned() else {
            return Task::none();
        };
        if setting.value == value {
            return Task::none();
        }
        // Shown at once; the service confirms or takes it back.
        let mut all = (*self.settings.clone().unwrap_or_default()).clone();
        for known in all.iter_mut().filter(|known| known.key == key) {
            known.value = value.clone();
        }
        self.settings = Some(Rc::new(all));
        let (link, key, new) = (
            self.settings_link.clone(),
            setting.key.clone(),
            value.clone(),
        );
        let locale = synordel_i18n::Locale::new(self.language);
        let set =
            async move {
                let result = link
                    .call(|service| {
                        let (key, new) = (key.clone(), new.clone());
                        async move { service.set(&key, &new).await }
                    })
                    .await;
                result.map_err(|error| match error.service() {
                    Some(SettingsError::Storage) => Texts::new(locale).set_no_store().into(),
                    Some(_) => Texts::new(locale).set_refused().into(),
                    None => synordel_idl::CallError::<
                        synordel_appkit::contracts::storage::StoreError,
                    >::Disconnected
                        .explain(locale),
                })
            };
        self.saving += 1;
        Task::perform(set, move |result| {
            Message::Done(Rc::new(setting), value, result)
        })
    }

    fn compare(&mut self, key: u64) -> Task<Message> {
        let Some(past) = &self.past else {
            return Task::none();
        };
        let Some(version) = past.versions.by_key(key) else {
            return Task::none();
        };
        self.look = Some((key, None));
        let (link, object, version) = (self.store.clone(), past.object, version.info.id);
        let read = async move {
            let gone = Problem::Store(synordel_idl::CallError::Disconnected);
            let store = link.client().await.ok_or(gone)?;
            let object = open(&store, object).await?;
            Ok(content::text(&object, Some(version), MAX_TEXT)
                .await?
                .into())
        };
        Task::perform(read, move |result| Message::Compared(key, result)).keyed("compare")
    }

    /// What the chosen version would change.
    pub(crate) fn changes(&self) -> Option<Vec<(Setting, Value)>> {
        let (_, content) = self.look.as_ref()?;
        let content = content.as_ref()?.as_ref().ok()?;
        Some(past::differences(content, self.settings.as_deref()?))
    }

    fn load_page(&self) -> Task<Message> {
        match self.page {
            Page::About => {
                let (components, store) = (self.components.clone(), self.store.clone());
                let load = async move {
                    let system = components.call::<_, core::convert::Infallible, _, _>(
                        |components| async move { components.system().await },
                    );
                    let system = system.await.ok();
                    let storage = store.call(|store| async move {
                        Ok::<_, synordel_idl::CallError<_>>((
                            store.stats().await?,
                            store.medium().await.map_err(widen)?,
                        ))
                    });
                    Machine {
                        system,
                        storage: storage.await.ok(),
                    }
                };
                let load = Task::perform(load, |machine| Message::Machine(Rc::new(machine)));
                load.and(self.search())
            }
            Page::Group(Group::Intelligence) => {
                let link = self.actions.clone();
                let load = async move {
                    let entries = link.call(|actions| async move { actions.audit(ENTRIES).await });
                    entries.await.unwrap_or_default()
                };
                Task::perform(load, |entries| Message::Audit(Rc::new(entries)))
            }
            _ => Task::none(),
        }
    }
}

/// An error that says nothing but that the service is gone.
fn widen<E>(_: synordel_idl::CallError<core::convert::Infallible>) -> synordel_idl::CallError<E> {
    synordel_idl::CallError::Disconnected
}

async fn open(
    store: &object_store::Client,
    object: ObjectId,
) -> Result<synordel_appkit::contracts::storage::data_object::Client, Problem> {
    let access = Access {
        read: true,
        write: false,
        delegate: false,
    };
    Ok(store
        .open(object, access, "configuration")
        .await?
        .into_client())
}

async fn read_past(store: &object_store::Client) -> Result<Option<Past>, Problem> {
    let query = Query {
        kinds: Vec::from([KIND.to_string()]),
        limit: 1,
        ..Query::default()
    };
    let Some(info) = store.query(&query).await?.into_iter().next() else {
        return Ok(None);
    };
    let object = open(store, info.id).await?;
    Ok(Some(Past {
        object: info.id,
        versions: Versions::load(&object, &info).await?,
    }))
}

/// The value as the user reads it.
pub(crate) fn value_text(setting: &Setting, value: &Value, t: &Texts) -> String {
    if let Some(choice) = setting.choices.iter().find(|choice| choice.value == *value) {
        return choice.label.clone();
    }
    match value {
        Value::Bool(true) => t.value_on().into(),
        Value::Bool(false) => t.value_off().into(),
        Value::Text(text) if !text.is_empty() => text.clone(),
        _ => t.value_empty().into(),
    }
}

impl App for Configuration {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        self.language = cx.locale.language;
        self.connections
            .watch(Message::Connections)
            .and(self.follow_settings())
            .and(self.follow_past())
            .and(self.follow_sound())
            .and(self.follow_network())
            .and(self.follow_update())
            .and(Task::focus("pages"))
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        pages::view(self, cx)
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        if cx.locale.language != self.language {
            // The texts of the settings come from the service.
            self.language = cx.locale.language;
            let follow = self.follow_settings().and(self.follow_update());
            return self.update(message, cx).and(follow);
        }
        let t = Texts::new(cx.locale);
        match message {
            Message::Connections => {}
            Message::Show(page) => {
                let typed = self.update(Message::Typed, cx);
                self.page = page;
                return typed.and(self.load_page());
            }
            Message::Settings(settings) => self.settings = Some(settings),
            Message::Set(key, value) => {
                self.typing = None;
                return self.set(&key, value);
            }
            Message::Done(setting, value, result) => {
                self.saving = self.saving.saturating_sub(1);
                // A value that was not taken is worth a look before the end.
                self.closing &= result.is_ok();
                if self.closing && self.saving == 0 {
                    return Task::close();
                }
                return match result {
                    Ok(()) => {
                        let label = value_text(&setting, &value, &t);
                        let before = Message::Set(setting.key.clone(), setting.value.clone());
                        let toast = Toast::new(t.set_done(&setting.label, label));
                        Task::toast(toast.action(t.undo(), before))
                    }
                    Err(problem) => {
                        let toast = Task::toast(Toast::problem(problem));
                        toast.and(self.follow_settings())
                    }
                };
            }
            Message::Type(key, text) => {
                self.typing = Some((key, text));
                return Task::after(TYPING, Message::Typed).keyed("typing");
            }
            Message::Typed => {
                if let Some((key, text)) = self.typing.take() {
                    return self.set(&key, Value::Text(text.trim().into()));
                }
            }
            Message::Try(text) => self.attempt = text,

            Message::Past(past) => {
                self.past_known = true;
                let same = self.look.as_ref().map(|look| look.0);
                self.past = past;
                let still = same.filter(|key| {
                    let past = self.past.as_ref();
                    past.is_some_and(|past| past.versions.by_key(*key).is_some())
                });
                if still.is_none() {
                    self.look = None;
                }
            }
            Message::Look(key) => return self.compare(key),
            Message::Compared(key, result) => {
                if let Some((known, content)) = &mut self.look
                    && *known == key
                {
                    *content = Some(result);
                }
            }
            Message::Restore(version) => {
                let Some(past) = &self.past else {
                    return Task::none();
                };
                let arguments = [
                    Property {
                        name: "object".into(),
                        value: Value::Object(past.object),
                    },
                    Property {
                        name: "version".into(),
                        value: Value::Bytes(version.hash.bytes.to_vec()),
                    },
                ];
                let (link, locale) = (self.actions.clone(), cx.locale);
                let restore = async move {
                    invoke(&link, "object.restore_version", &arguments, locale).await
                };
                return Task::perform(restore, |result| Message::Restored(Rc::new(result)));
            }
            Message::Restored(result) => {
                if result.is_ok() {
                    self.look = None;
                }
                return outcome_toast(&result, cx.locale, Message::Undo);
            }
            Message::Undo(token) => {
                let (link, locale) = (self.actions.clone(), cx.locale);
                let undo = async move { undo(&link, token, locale).await };
                return Task::perform(undo, Message::Undone);
            }
            Message::Undone(result) => {
                return Task::toast(match result {
                    Ok(sentence) => Toast::new(sentence).icon("undo"),
                    Err(problem) => Toast::problem(problem),
                });
            }

            Message::Machine(machine) => self.machine = machine,
            Message::Audit(entries) => self.audit = entries,
            Message::Network(state) => self.link = Some(state),
            Message::Time(state) => self.clock = Some(state),
            Message::Read(title, text) => {
                self.reading = Some((title, TextBuffer::new(text)));
                return Task::focus("licence");
            }
            Message::CloseReading => self.reading = None,
            Message::Closed if self.closing => return Task::close(),
            Message::Closed => {}

            Message::Update(state) => self.update = Some(state),
            Message::Search => return self.search(),
            Message::Install(file) => return self.install(file, cx),
            Message::InstallFailed(problem) => self.update_problem = Some(problem),
            // The user's own press is the word for it, as for the power
            // button; an agent asks for `system.restart` and needs consent.
            Message::Restart => {
                let components = self.components.clone();
                let restart = async move {
                    let asked =
                        components.call::<_, ComponentError, _, _>(|components| async move {
                            components.shutdown(true).await
                        });
                    asked.await.is_ok()
                };
                return Task::perform(restart, Message::Restarted);
            }
            Message::Restarted(asked) => {
                if !asked {
                    return Task::toast(Toast::problem(t.update_restart_failed()));
                }
            }

            Message::Sound(sound) => self.sound = sound,
            Message::Volume(volume) => {
                self.change_sound(|state| state.volume = volume);
                return self
                    .loudness(move |loudness| async move { loudness.set_volume(volume).await });
            }
            Message::Muted(muted) => {
                self.change_sound(|state| state.muted = muted);
                return self
                    .loudness(move |loudness| async move { loudness.set_muted(muted).await });
            }
            Message::ComponentVolume(component, volume) => {
                self.change_sound(|state| {
                    for source in &mut state.sources {
                        if source.component == component {
                            source.volume = volume;
                        }
                    }
                });
                return self.loudness(move |loudness| {
                    let component = component.clone();
                    async move { loudness.set_component_volume(&component, volume).await }
                });
            }
            Message::Preview(sound) => {
                return self.loudness(move |loudness| async move {
                    loudness.preview(sound).await.map(drop)
                });
            }
        }
        Task::none()
    }

    fn title(&self, cx: &Cx) -> Option<String> {
        Some(Texts::new(cx.locale).title().into())
    }

    fn close_requested(&mut self, cx: &Cx) -> Task<Message> {
        // A name typed just now is not stored yet, and what is on its way ends
        // with the component.
        let typed = self.update(Message::Typed, cx);
        if self.saving == 0 {
            return typed.and(Task::close());
        }
        self.closing = true;
        typed.and(Task::after(LAST_CHANCE, Message::Closed).keyed("closing"))
    }
}
