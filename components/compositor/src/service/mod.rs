//! The contracts in front of the desktop: who is connected, and how what the
//! desktop decides gets to them.

mod chooser;
mod output;
mod shell;
mod sink;
mod splash;
mod surface;
mod thumbnail;

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::Value;
use synordel_contracts::compositor::compositor::{self as contract, Options, SurfaceError};
use synordel_contracts::compositor::surface::EventSender;
use synordel_contracts::compositor::{Chooser, Compositor, ShellControl, Surface, shell_control};
use synordel_contracts::input::{Sink, sink as input};
use synordel_contracts::{ClientEnd, Contract, SendError, ServeError, Subscribers};
use synordel_rt::sync::Notify;
use synordel_rt::time::{Duration, Instant, sleep_until};
use synordel_rt::{Startup, exec, warn};
use synordel_ui::Fonts;

use crate::desktop::{Desktop, Effect, Id, Owner};

/// Pictures nobody sees are answered this seldom, so that their components
/// rest.
const HIDDEN_PAUSE: Duration = Duration::from_millis(200);

pub fn now() -> Duration {
    Duration::from_nanos(Instant::now().0)
}

/// Line to the component of a surface.
struct Remote {
    events: EventSender,
    /// The surface was taken away.
    gone: Notify,
}

/// State of the component, shared by all its connections.
pub struct Shared {
    desktop: RefCell<Desktop>,
    remotes: RefCell<BTreeMap<Id, Rc<Remote>>>,
    shells: Subscribers<shell_control::EventSender>,
    drivers: Subscribers<input::EventSender>,
    /// The desktop has changed.
    work: Notify,
    /// It may have another deadline.
    deadline: Notify,
    /// The log knows that the desktop is there.
    announced: Cell<bool>,
    /// Pictures begun and finished.
    begun: Cell<u64>,
    finished: Cell<u64>,
    shown: Notify,
    connections: Cell<u64>,
}

impl Shared {
    fn new(desktop: Desktop) -> Rc<Shared> {
        Rc::new(Shared {
            desktop: RefCell::new(desktop),
            remotes: RefCell::default(),
            shells: Subscribers::default(),
            drivers: Subscribers::default(),
            work: Notify::new(),
            deadline: Notify::new(),
            announced: Cell::new(false),
            begun: Cell::new(0),
            finished: Cell::new(0),
            shown: Notify::new(),
            connections: Cell::new(0),
        })
    }

    /// Lets something happen on the desktop and tells everybody concerned.
    fn change<R>(&self, change: impl FnOnce(&mut Desktop) -> R) -> R {
        let (result, effects) = {
            let mut desktop = self.desktop.borrow_mut();
            let result = change(desktop.at(now()));
            (result, desktop.take_effects())
        };
        let mut effects = effects;
        while let Some(effect) = effects.pop_front() {
            if let Some(deaf) = self.send(effect) {
                let mut desktop = self.desktop.borrow_mut();
                desktop.is_deaf(deaf);
                effects.append(&mut desktop.take_effects());
            }
        }
        self.work.notify_one();
        self.deadline.notify_one();
        result
    }

    /// Returns a surface whose component does not take its messages.
    fn send(&self, effect: Effect) -> Option<Id> {
        let to = |id: Id, send: &dyn Fn(&EventSender) -> Result<(), SendError>| {
            let remote = self.remotes.borrow().get(&id).cloned()?;
            // A component that has ended is noticed by its connection.
            matches!(send(&remote.events), Err(SendError::Kernel(_))).then_some(id)
        };
        match effect {
            Effect::State(id, state) => return to(id, &|events| events.configure(&state)),
            Effect::Key(id, event) => return to(id, &|events| events.key(&event)),
            Effect::Pointer(id, event) => return to(id, &|events| events.pointer(event)),
            Effect::Close(id) => return to(id, &|events| events.close_requested()),
            Effect::Gone(id) => {
                if let Some(remote) = self.remotes.borrow_mut().remove(&id) {
                    remote.gone.notify_all();
                }
            }
            Effect::Windows => self.shells.emit(|shell| shell.windows_changed()),
            Effect::Shortcut(name) => self.shells.emit(|shell| shell.shortcut(name)),
            Effect::Unresponsive(id) => self.shells.emit(|shell| shell.unresponsive(id.into())),
            Effect::Lights(locks) => self
                .drivers
                .emit(|driver| driver.lights(locks.num, locks.caps, locks.scroll)),
        }
        None
    }

    /// Repetition of keys and everything else that happens by itself.
    async fn run_timers(&self) {
        loop {
            let deadline = self.desktop.borrow().deadline();
            let changed = self.deadline.notified();
            match deadline {
                Some(deadline) if deadline <= now() => self.change(|desktop| desktop.tick()),
                Some(deadline) => {
                    let due = Instant(deadline.as_nanos() as u64);
                    exec::select(changed, sleep_until(due)).await;
                }
                None => changed.await,
            }
        }
    }

    /// Completes when the changes made up to now are on screen; for surfaces
    /// that are not visible after a pause.
    async fn presented(&self, id: Id) {
        let target = self.begun.get() + 1;
        let pause = Instant::now() + HIDDEN_PAUSE;
        loop {
            let done = self.finished.get() >= target;
            if done && (self.desktop.borrow().is_shown(id) || Instant::now() >= pause) {
                return;
            }
            let shown = self.shown.notified();
            if done {
                exec::select(shown, sleep_until(pause)).await;
            } else {
                shown.await;
            }
        }
    }

    /// Makes a surface with `create` and serves it.
    fn open<E>(
        self: &Rc<Self>,
        create: impl FnOnce(&mut Desktop) -> Result<Id, E>,
        failure: E,
    ) -> Result<(Id, ClientEnd<Surface>), E> {
        let Ok((client, server)) = synordel_contracts::pair::<Surface>() else {
            return Err(failure);
        };
        let id = self.change(create)?;
        let connection = server.into_connection();
        let remote = Rc::new(Remote {
            events: connection.events(),
            gone: Notify::new(),
        });
        self.remotes.borrow_mut().insert(id, remote.clone());
        let shared = self.clone();
        exec::spawn(async move {
            // Ends with the client or when the surface is taken away.
            let serving = surface::serve(shared.clone(), id, connection);
            if let exec::Either::First(Err(error)) =
                exec::select(serving, remote.gone.notified()).await
            {
                warn!("a surface has ended: {error}");
            }
            shared.remotes.borrow_mut().remove(&id);
            shared.change(|desktop| desktop.remove(id));
        });
        Ok((id, client))
    }

    fn owner(&self, component: &str, instance: u64) -> Owner {
        let connection = self.connections.get() + 1;
        self.connections.set(connection);
        Owner {
            component: component.into(),
            instance,
            connection,
        }
    }
}

struct Windows {
    shared: Rc<Shared>,
    owner: Owner,
}

impl contract::Server for Windows {
    async fn create_surface(
        &self,
        _: &contract::Context,
        options: Options,
    ) -> Result<ClientEnd<Surface>, SurfaceError> {
        let owner = self.owner.clone();
        self.shared
            .open(
                |desktop| desktop.create_window(owner, options),
                SurfaceError::TooMany,
            )
            .map(|(_, client)| client)
    }
}

/// Serves all contracts until the component has to finish.
pub async fn run(startup: Startup, fonts: Fonts) -> Result<(), synordel_rt::ConnectError> {
    let screens = output::Screens {
        preferred: startup.service("display-virtio"),
        firmware: startup.service("display"),
    };
    let mut output = screens.open().await?;
    let (width, height) = output.size();
    let mut desktop = Desktop::new(fonts, width, height, now());
    // See `key-repeat-floor` in `docs/contracts.md`.
    if let Some(Value::Int(floor)) = startup.argument("keys.repeat_floor") {
        desktop.set_key_repeat_floor(u32::try_from(*floor).unwrap_or(0));
    }
    let shared = Shared::new(desktop);

    let timers = shared.clone();
    exec::spawn(async move { timers.run_timers().await });
    let pictures = shared.clone();
    exec::spawn(async move {
        loop {
            let next = output.show(&pictures, &screens).await;
            output = match next {
                Some(better) => better,
                None => match screens.open().await {
                    Ok(output) => output,
                    Err(error) => {
                        // Only if the manifest does not grant it any more.
                        warn!("no display: {error}");
                        return;
                    }
                },
            };
        }
    });

    startup
        .serve_clients(|client| {
            let shared = shared.clone();
            let owner = shared.owner(&client.component, client.instance);
            async move { serve(shared, owner, client).await }
        })
        .await;
    Ok(())
}

async fn serve(
    shared: Rc<Shared>,
    owner: Owner,
    client: synordel_rt::Incoming,
) -> Result<(), ServeError> {
    match client.contract.as_str() {
        Compositor::NAME => contract::serve(client.into_end(), Windows { shared, owner }).await,
        ShellControl::NAME => shell::serve(shared, owner, client.channel.into()).await,
        Chooser::NAME => chooser::serve(shared, owner, client.channel.into()).await,
        Sink::NAME => sink::serve(shared, client.channel.into()).await,
        // The manifest promises something this program lacks.
        _ => Ok(()),
    }
}
