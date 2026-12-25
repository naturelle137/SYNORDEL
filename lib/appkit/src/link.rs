//! Connections to services that survive a restart of the service, and what
//! the interface says while one is away.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::pin::pin;
use core::time::Duration;

use synordel_contracts::startup::host::HostError;
use synordel_contracts::{actions, audio, components, compositor, intent, settings, storage};
use synordel_i18n::Locale;
use synordel_idl::{CallError, Contract};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Notify;
use synordel_rt::time::{Instant, sleep, sleep_until};
use synordel_rt::{Service, Startup, warn};
use synordel_ui::{Element, ElementExt, Sender, Task, TextRole, Tone, icon, row, spacer, text};

use crate::texts::Texts;

/// Most restarts take less than a millisecond; nobody has to read about them.
const PATIENCE: Duration = Duration::from_millis(400);
/// A service that is away for longer does not come back by itself.
const LONG: Duration = Duration::from_secs(8);

/// How long a new connection has to last to count as working.
const PROOF: Duration = Duration::from_millis(100);
/// Pauses between attempts, so that a service that ends at once is not asked
/// without end.
const FIRST_PAUSE: Duration = Duration::from_millis(1);
const LAST_PAUSE: Duration = Duration::from_secs(1);

/// What the user is told about a service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence {
    #[default]
    Ready,
    /// Away for a moment: it is being started again.
    Restarting,
    /// Away for a long time.
    Away,
}

struct Line {
    contract: &'static str,
    /// Since when the service does not answer.
    away: Cell<Option<Instant>>,
    changed: Rc<Notify>,
}

impl Line {
    fn presence(&self) -> Presence {
        match self.away.get().map(Instant::elapsed) {
            Some(time) if time >= LONG => Presence::Away,
            Some(time) if time >= PATIENCE => Presence::Restarting,
            _ => Presence::Ready,
        }
    }

    /// When the presence changes by itself.
    fn next_change(&self) -> Option<Instant> {
        let since = self.away.get()?;
        [PATIENCE, LONG]
            .into_iter()
            .map(|delay| since + delay)
            .find(|at| *at > Instant::now())
    }

    fn set_away(&self, away: bool) {
        if self.away.get().is_some() != away {
            self.away.set(away.then(Instant::now));
            self.changed.notify_one();
        }
    }
}

/// All connections of an application.
#[derive(Clone, Default)]
pub struct Connections {
    lines: Rc<RefCell<Vec<Rc<Line>>>>,
    changed: Rc<Notify>,
}

impl Connections {
    pub(crate) fn link<C: Contract>(&self, startup: &Startup, grant: &str) -> Link<C> {
        let line = Rc::new(Line {
            contract: C::NAME,
            away: Cell::new(None),
            changed: self.changed.clone(),
        });
        self.lines.borrow_mut().push(line.clone());
        Link(Rc::new(LinkInner {
            startup: startup.clone(),
            grant: grant.into(),
            service: startup.service(grant),
            line,
        }))
    }

    fn worst(&self) -> Option<(Presence, &'static str)> {
        let lines = self.lines.borrow();
        let away = |presence| {
            let line = lines.iter().find(|line| line.presence() == presence)?;
            Some((presence, line.contract))
        };
        away(Presence::Away).or_else(|| away(Presence::Restarting))
    }

    /// Sends `message` whenever [`Connections::notice`] has something else to
    /// say. Return it once from `start`; the message needs no reaction.
    pub fn watch<M: Clone + 'static>(&self, message: M) -> Task<M> {
        let this = self.clone();
        Task::run(move |sender| async move {
            let mut shown = None;
            loop {
                let now = this.worst();
                if now != shown {
                    shown = now;
                    sender.send(message.clone());
                }
                let lines = this.lines.borrow().clone();
                let next = lines.iter().filter_map(|line| line.next_change()).min();
                match next {
                    Some(at) => {
                        select(this.changed.notified(), sleep_until(at)).await;
                    }
                    None => this.changed.notified().await,
                }
            }
        })
    }

    /// One sentence about a service that is away, or nothing.
    pub fn sentence(&self, locale: Locale) -> Option<String> {
        let (presence, contract) = self.worst()?;
        Some(sentence(contract, presence, locale))
    }

    /// Line for the edge of a view, present only while a service is away:
    /// `col![content.grow(1)].push_some(kit.connections().notice(cx.locale))`.
    pub fn notice<M: Clone + 'static>(&self, locale: Locale) -> Option<Element<M>> {
        let (presence, contract) = self.worst()?;
        let (name, tone) = match presence {
            Presence::Away => ("warning", Tone::Warning),
            _ => ("restart", Tone::TextSecondary),
        };
        let line = row![
            icon(name).tone(tone),
            text(sentence(contract, presence, locale))
                .role(TextRole::Small)
                .max_lines(2),
            spacer(),
        ];
        Some(
            line.gap(8)
                .padding_xy(12, 6)
                .background(Tone::Plane)
                .key("connections"),
        )
    }
}

fn sentence(contract: &str, presence: Presence, locale: Locale) -> String {
    let t = Texts::new(locale);
    let name = match contract {
        storage::ObjectStore::NAME | storage::DataObject::NAME => t.service_storage(),
        actions::Actions::NAME => t.service_actions(),
        intent::Intent::NAME => t.service_intent(),
        settings::Settings::NAME => t.service_settings(),
        audio::Audio::NAME | audio::AudioControl::NAME => t.service_sound(),
        components::Components::NAME => t.service_components(),
        compositor::Compositor::NAME | compositor::ShellControl::NAME => t.service_compositor(),
        _ => t.service_other(),
    };
    match presence {
        Presence::Away => t.service_away(name),
        _ => t.service_restarting(name),
    }
}

struct LinkInner<C: Contract> {
    startup: Startup,
    grant: String,
    service: Service<C>,
    line: Rc<Line>,
}

/// Connection to a service, opened on first use and again after the service
/// has restarted. Clones share it.
pub struct Link<C: Contract>(Rc<LinkInner<C>>);

impl<C: Contract> Clone for Link<C> {
    fn clone(&self) -> Self {
        Link(self.0.clone())
    }
}

impl<C: Contract> Link<C> {
    /// Whether the service answers, as far as the last use has shown.
    pub fn presence(&self) -> Presence {
        self.0.line.presence()
    }

    /// The connected client. Waits while the service is starting; `None` if
    /// the manifest does not grant it.
    pub async fn client(&self) -> Option<C::Client> {
        let client = self.connected().await;
        if client.is_some() {
            self.0.line.set_away(false);
        }
        client
    }

    async fn connected(&self) -> Option<C::Client> {
        let inner = &self.0;
        loop {
            match inner.service.client().await {
                Ok(client) => return Some(client),
                Err(CallError::Service(HostError::NotGranted)) => {
                    warn!("{:?} is not granted", inner.service);
                    return None;
                }
                Err(CallError::Service(HostError::Unavailable)) => {
                    inner.line.set_away(true);
                    sleep(Duration::from_millis(250)).await;
                }
                // The component manager is gone: the system goes down.
                Err(_) => return None,
            }
        }
    }

    /// A new connection that is not shared, for a task that needs all events
    /// for itself. It ends with the service.
    pub async fn separate(&self) -> Option<C::Client> {
        let inner = &self.0;
        inner.startup.connect::<C>(&inner.grant).await.ok()
    }

    /// Runs `request` and repeats it once if the service ended meanwhile, so
    /// only for requests that do no harm when they take effect twice. Fails
    /// with `Disconnected` instead of waiting for a service that is away.
    pub async fn call<T, E, F, R>(&self, request: F) -> Result<T, CallError<E>>
    where
        F: Fn(C::Client) -> R,
        R: Future<Output = Result<T, CallError<E>>>,
    {
        let result = self.0.service.call(request).await;
        let away = matches!(&result, Err(error) if error.is_disconnected());
        self.0.line.set_away(away);
        result
    }

    /// Task that runs `work` with every new connection: loads the state,
    /// then follows the events of the service until the connection ends.
    /// Finishes if `work` returns while the service still answers.
    pub fn follow<M, F>(&self, work: impl Fn(C::Client, Sender<M>) -> F + 'static) -> Task<M>
    where
        M: 'static,
        F: Future<Output = ()> + 'static,
    {
        let link = self.clone();
        Task::run(move |sender| async move {
            link.serve(|client| work(client, sender.clone())).await;
        })
    }

    /// Like [`Link::follow`] outside of an interface.
    pub async fn serve<F: Future<Output = ()>>(&self, work: impl Fn(C::Client) -> F) {
        let line = &self.0.line;
        let mut pause = FIRST_PAUSE;
        while let Some(client) = self.connected().await {
            let mut work = pin!(work(client.clone()));
            let served = async {
                // Taking a connection is not a proof that it works.
                if let Either::Second(()) = select(work.as_mut(), sleep(PROOF)).await {
                    line.set_away(false);
                    pause = FIRST_PAUSE;
                    work.await;
                }
            };
            match select(client.as_ref().disconnected(), served).await {
                Either::Second(()) if !client.as_ref().is_disconnected() => {
                    line.set_away(false);
                    return;
                }
                _ => line.set_away(true),
            }
            sleep(pause).await;
            pause = (pause * 2).min(LAST_PAUSE);
        }
    }
}
