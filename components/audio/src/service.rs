//! The contracts, the line to the driver, and the volumes in the settings.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_contracts::audio::audio_control::{self, Source, State};
use synordel_contracts::audio::audio_output::{self, Ring};
use synordel_contracts::audio::{Audio, AudioControl, AudioOutput, Sound, audio};
use synordel_contracts::common::Value;
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings;
use synordel_contracts::{Connection, Contract, ServeError, Subscribers};
use synordel_rt::sync::Notify;
use synordel_rt::{
    Access, Incoming, Mapping, Memory, Rights, Service, Startup, exec, info, time, warn,
};

use crate::engine::{Engine, FRAME, Sink, Stream};
use crate::sounds;

const VOLUME: &str = "sound.volume";
const MUTED: &str = "sound.muted";
/// The component that plays system sounds, and whose volume previews have.
const DESKTOP: &str = "shell";
/// Attempts to store a change, `RETRY` apart.
const ATTEMPTS: u32 = 30;
/// Frames per second of everything.
const RATE: u32 = 48_000;
/// Ring of a client.
const STREAM_FRAMES: u32 = 65_536;
const STREAMS: usize = 8;
/// Volumes are written after a change, not with every step of a held key.
const SETTLE: Duration = Duration::from_millis(700);
/// How long the start waits for the stored volumes.
const PATIENCE: Duration = Duration::from_secs(1);
/// Longest time to write the last change before the end.
const LAST_CHANCE: Duration = Duration::from_millis(1000);
const RETRY: Duration = Duration::from_secs(2);

const CLIENT: Rights = Rights(
    Rights::READ.0 | Rights::WRITE.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0,
);

struct Device(Mapping);

impl Sink for Device {
    fn write(&self, at: usize, samples: &[u8]) {
        // Only fails outside of the ring, whose size was checked.
        let _ = self.0.write_bytes(at * FRAME, samples);
    }
}

struct Mixer {
    engine: RefCell<Engine>,
    /// Something has to be played or made again.
    wake: Notify,
    /// The three system sounds, made once.
    sounds: [Rc<Vec<i16>>; 3],
    /// Components that have made sound or have a volume of their own.
    sources: RefCell<BTreeSet<String>>,
    watchers: Subscribers<audio_control::EventSender>,
    /// Clients of streams, to be told what is consumed.
    listeners: RefCell<alloc::collections::BTreeMap<u64, audio::EventSender>>,
    next: Cell<u64>,
    /// Keys of settings that are still to be written.
    unsaved: RefCell<BTreeSet<String>>,
    save: Notify,
    settings: Service<Settings>,
    loaded: Notify,
}

impl Mixer {
    fn state(&self) -> State {
        let engine = self.engine.borrow();
        let levels = &engine.levels;
        State {
            device: engine.has_device(),
            volume: levels.master,
            muted: levels.muted,
            sources: self
                .sources
                .borrow()
                .iter()
                .map(|component| Source {
                    component: component.clone(),
                    volume: levels.component(component),
                })
                .collect(),
        }
    }

    fn announce(&self) {
        let state = self.state();
        self.watchers.emit(|watcher| watcher.changed(&state));
    }

    /// The user has changed something: it is heard, told and written.
    fn set(&self, key: String, value: Value) {
        if self.take(&key, &value) {
            self.unsaved.borrow_mut().insert(key);
            self.save.notify_one();
        }
    }

    /// Takes over a setting; true if something is different now.
    fn take(&self, key: &str, value: &Value) -> bool {
        {
            let mut engine = self.engine.borrow_mut();
            let levels = &mut engine.levels;
            let percent = |value: &i64| u32::try_from(*value).unwrap_or(0).min(100);
            match (key, value) {
                (VOLUME, Value::Int(volume)) => {
                    if levels.master == percent(volume) {
                        return false;
                    }
                    levels.master = percent(volume);
                }
                (MUTED, Value::Bool(muted)) => {
                    if levels.muted == *muted {
                        return false;
                    }
                    levels.muted = *muted;
                }
                (key, Value::Int(volume)) => {
                    let Some(component) = component_of(key) else {
                        return false;
                    };
                    self.sources.borrow_mut().insert(component.into());
                    if levels.component(component) == percent(volume) {
                        return false;
                    }
                    levels.components.insert(component.into(), percent(volume));
                }
                _ => return false,
            }
            engine.changed();
        }
        self.wake.notify_one();
        self.announce();
        true
    }

    fn value(&self, key: &str) -> Option<Value> {
        let engine = self.engine.borrow();
        let levels = &engine.levels;
        match key {
            VOLUME => Some(Value::Int(levels.master.into())),
            MUTED => Some(Value::Bool(levels.muted)),
            _ => component_of(key).map(|c| Value::Int(levels.component(c).into())),
        }
    }

    /// A component that makes sound is listed from now on.
    fn add_source(&self, component: &str) {
        if self.sources.borrow_mut().insert(component.to_string()) {
            self.announce();
        }
    }

    fn chime(&self, component: &str, sound: Sound) -> bool {
        let samples = self.sounds[sound as usize].clone();
        let played = {
            let mut engine = self.engine.borrow_mut();
            engine.has_device() && engine.chime(component, samples)
        };
        self.wake.notify_one();
        played
    }

    /// Writes what is not written yet. A key stays the user's until the value
    /// is stored, so that what is loaded late does not replace it.
    async fn write_settings(&self) {
        let keys: Vec<String> = self.unsaved.borrow().iter().cloned().collect();
        for key in keys {
            let Some(value) = self.value(&key) else {
                self.unsaved.borrow_mut().remove(&key);
                continue;
            };
            let set = |service: settings::Client| {
                let (key, value) = (key.clone(), value.clone());
                async move { service.set(&key, &value).await }
            };
            match self.settings.call(set).await {
                // Unless it has been changed again in between.
                Ok(()) if self.value(&key) == Some(value) => {
                    self.unsaved.borrow_mut().remove(&key);
                }
                Ok(()) => {}
                Err(error) => warn!("{key} is not remembered yet: {error}"),
            }
        }
    }

    async fn save_settings(&self) {
        loop {
            self.save.notified().await;
            time::sleep(SETTLE).await;
            // The store may only be starting.
            for _ in 0..ATTEMPTS {
                self.write_settings().await;
                if self.unsaved.borrow().is_empty() {
                    break;
                }
                time::sleep(RETRY).await;
            }
        }
    }

    /// Takes over the stored volumes, and changes made elsewhere.
    async fn follow_settings(&self) {
        loop {
            let Ok(service) = self.settings.available().await else {
                self.loaded.notify_one();
                return;
            };
            let mut events = service.events();
            if let Ok(all) = service.all().await {
                for setting in all {
                    // A change of the user that is on its way counts.
                    if !self.unsaved.borrow().contains(&setting.key) {
                        self.take(&setting.key, &setting.value);
                    }
                }
            }
            self.loaded.notify_one();
            while let Some(event) = events.next().await {
                let settings::Event::Changed { key, value } = event;
                if !self.unsaved.borrow().contains(&key) {
                    self.take(&key, &value);
                }
            }
            time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Plays through one device until its driver ends.
    async fn play(&self, output: &audio_output::Client) {
        let mut events = output.events();
        let ring = match output.open().await {
            Ok(ring) => ring,
            Err(error) => {
                warn!("the sound device cannot be used: {error}");
                return;
            }
        };
        let Some(device) = map(&ring) else {
            warn!("the sound device has a ring this mixer cannot use");
            return;
        };
        self.engine
            .borrow_mut()
            .attach(ring.period, ring.frames / ring.period);
        self.announce();
        let mut run = 0;
        loop {
            if self.engine.borrow().is_over() {
                if output.stop().await.is_err() {
                    return;
                }
                self.engine.borrow_mut().end_run();
            }
            let starts = self.engine.borrow().wants_to_run();
            if starts {
                self.engine.borrow_mut().begin_run();
            }
            self.engine.borrow_mut().fill(&device);
            if starts {
                run = match output.start().await {
                    Ok(run) => run,
                    Err(error) => {
                        warn!("the sound device does not start: {error}");
                        return;
                    }
                };
            }
            match exec::select(events.next(), self.wake.notified()).await {
                exec::Either::First(None) => return,
                exec::Either::First(Some(audio_output::Event::Played { run: of, frames })) => {
                    if of == run && self.engine.borrow().is_running() {
                        let consumed = self.engine.borrow_mut().advance(frames);
                        let listeners = self.listeners.borrow();
                        for (id, frames) in consumed {
                            if let Some(listener) = listeners.get(&id) {
                                // Without room the next one tells more.
                                let _ = listener.consumed(frames);
                            }
                        }
                    }
                }
                exec::Either::Second(()) => {}
            }
        }
    }

    /// Keeps a line to the sound driver, also over its restarts.
    async fn follow_device(&self, startup: Startup) {
        match startup.instances("output").await {
            Ok(instances) if !instances.is_empty() => {}
            _ => {
                info!("there is no sound device");
                return;
            }
        }
        loop {
            if let Ok(output) = startup.connect::<AudioOutput>("output").await {
                self.play(&output).await;
            }
            let had = self.engine.borrow().has_device();
            self.engine.borrow_mut().detach();
            if had {
                self.announce();
            }
            time::sleep(RETRY).await;
        }
    }
}

/// The component of a key `sound.volume.<component>`.
fn component_of(key: &str) -> Option<&str> {
    key.strip_prefix(VOLUME)?.strip_prefix('.')
}

fn map(ring: &Ring) -> Option<Device> {
    let bytes = (ring.frames as usize).checked_mul(FRAME)?;
    let whole = ring.period > 0 && ring.frames.is_multiple_of(ring.period);
    if ring.rate != RATE || !whole || ring.frames / ring.period < 4 {
        return None;
    }
    let mapping = ring.samples.map(Access::ReadWrite).ok()?;
    (mapping.len() >= bytes).then_some(Device(mapping))
}

/// One client of `Audio`.
struct Player {
    mixer: Rc<Mixer>,
    component: String,
    events: audio::EventSender,
    stream: Cell<Option<u64>>,
}

impl audio::Server for Player {
    async fn chime(&self, _: &audio::Context, sound: Sound) -> Result<(), audio::AudioError> {
        let played = self.mixer.chime(&self.component, sound);
        match (played, self.mixer.engine.borrow().has_device()) {
            (true, _) => Ok(()),
            (false, true) => Err(audio::AudioError::TooMany),
            (false, false) => Err(audio::AudioError::NoDevice),
        }
    }

    async fn open_stream(&self, _: &audio::Context) -> Result<audio::Stream, audio::AudioError> {
        let mixer = &self.mixer;
        let mut engine = mixer.engine.borrow_mut();
        if !engine.has_device() {
            return Err(audio::AudioError::NoDevice);
        }
        if self.stream.get().is_some() || engine.streams.len() >= STREAMS {
            return Err(audio::AudioError::TooMany);
        }
        let size = STREAM_FRAMES as usize * FRAME;
        let memory = Memory::create_committed(size).map_err(|_| audio::AudioError::TooMany)?;
        let ring = memory
            .map(Access::Read)
            .map_err(|_| audio::AudioError::TooMany)?;
        let samples = memory
            .duplicate(CLIENT)
            .map_err(|_| audio::AudioError::TooMany)?;
        let id = mixer.next.get();
        mixer.next.set(id + 1);
        engine.streams.insert(
            id,
            Stream {
                component: self.component.clone(),
                cursor: Default::default(),
                ring,
                frames: STREAM_FRAMES,
            },
        );
        mixer.listeners.borrow_mut().insert(id, self.events.clone());
        self.stream.set(Some(id));
        Ok(audio::Stream {
            samples,
            frames: STREAM_FRAMES,
            rate: RATE,
        })
    }

    async fn write(&self, _: &audio::Context, total: u64) -> Result<(), audio::AudioError> {
        let written = self
            .stream
            .get()
            .is_some_and(|id| self.mixer.engine.borrow_mut().write_stream(id, total));
        self.mixer.wake.notify_one();
        written.then_some(()).ok_or(audio::AudioError::BadPosition)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(id) = self.stream.get() {
            self.mixer.engine.borrow_mut().remove_stream(id);
            self.mixer.listeners.borrow_mut().remove(&id);
            self.mixer.wake.notify_one();
        }
    }
}

/// The server of `AudioControl`, the same for all clients.
struct Control(Rc<Mixer>);

impl audio_control::Server for Control {
    async fn state(&self, _: &audio_control::Context) -> State {
        self.0.state()
    }

    async fn set_volume(&self, _: &audio_control::Context, volume: u32) {
        self.0
            .set(VOLUME.into(), Value::Int(volume.min(100).into()));
    }

    async fn set_muted(&self, _: &audio_control::Context, muted: bool) {
        self.0.set(MUTED.into(), Value::Bool(muted));
    }

    async fn set_component_volume(
        &self,
        _: &audio_control::Context,
        component: String,
        volume: u32,
    ) {
        // Only of those that are listed, so that no names are made up.
        if self.0.sources.borrow().contains(&component) {
            let key = format!("{VOLUME}.{component}");
            self.0.set(key, Value::Int(volume.min(100).into()));
        }
    }

    async fn preview(&self, _: &audio_control::Context, sound: Sound) -> bool {
        self.0.chime(DESKTOP, sound)
    }
}

async fn serve(mixer: Rc<Mixer>, client: Incoming) -> Result<(), ServeError> {
    match client.contract.as_str() {
        Audio::NAME => {
            let connection: Connection<Audio> = client.channel.into();
            mixer.add_source(&client.component);
            let player = Player {
                events: connection.events(),
                component: client.component,
                stream: Cell::new(None),
                mixer,
            };
            audio::serve(connection, player).await
        }
        AudioControl::NAME => {
            let connection: Connection<AudioControl> = client.channel.into();
            mixer.watchers.add(connection.events());
            audio_control::serve(connection, Control(mixer)).await
        }
        _ => Ok(()),
    }
}

/// The component. Grants: `output`, the sound driver; `settings`.
pub async fn run(startup: Startup) {
    let mixer = Rc::new(Mixer {
        engine: RefCell::new(Engine::new()),
        wake: Notify::new(),
        sounds: [Sound::Notice, Sound::Refusal, Sound::Done]
            .map(|sound| Rc::new(sounds::render(sound, RATE))),
        // The system sounds are the desktop's, so it is there from the start.
        sources: RefCell::new(BTreeSet::from([DESKTOP.into()])),
        watchers: Subscribers::default(),
        listeners: RefCell::default(),
        next: Cell::new(1),
        unsaved: RefCell::default(),
        save: Notify::new(),
        settings: startup.service("settings"),
        loaded: Notify::new(),
    });
    let loaded = mixer.loaded.notified();
    let follower = mixer.clone();
    let _following = exec::spawn(async move { follower.follow_settings().await }).cancel_on_drop();
    let saver = mixer.clone();
    let _saving = exec::spawn(async move { saver.save_settings().await }).cancel_on_drop();
    // The first sound must have the right volume.
    if time::timeout(PATIENCE, loaded).await.is_err() {
        warn!("no settings yet, starting with the defaults");
    }
    let device = (mixer.clone(), startup.clone());
    let _device =
        exec::spawn(async move { device.0.follow_device(device.1).await }).cancel_on_drop();
    startup
        .serve_clients(|client| serve(mixer.clone(), client))
        .await;
    if time::timeout(LAST_CHANCE, mixer.write_settings())
        .await
        .is_err()
    {
        warn!("the volume is not remembered");
    }
}
