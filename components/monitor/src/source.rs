//! Where the values come from and who carries out what the user wants.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::pin::Pin;
use core::time::Duration;

use synordel_appkit::contracts::components::Components;
use synordel_appkit::contracts::components::components::{self, ComponentError};
use synordel_appkit::contracts::manifest::{ComponentSpec, Manifest};
use synordel_appkit::contracts::network::{
    ControlError, NetworkActivity, NetworkControl, OpenConnection, Usage as NetworkUsage,
    network_activity, network_control,
};
use synordel_appkit::contracts::storage::{ObjectStore, object_store};
use synordel_appkit::{Kit, Link, Recovery, end_component};
use synordel_i18n::Language;
use synordel_idl::{CallError, wire};
use synordel_rt::exec::{join, select};
use synordel_rt::time::{Instant, Interval, sleep};
use synordel_rt::{Access, Authority, Memory, system, warn};

use crate::model::{PlaceKind, Sample, Storage, Usage};

pub type Answer<T> = Pin<Box<dyn Future<Output = T>>>;
pub type Problem = CallError<ComponentError>;

pub type Report = Rc<dyn Fn(Event)>;
pub type NetworkProblem = CallError<ControlError>;

/// What goes over the network now.
#[derive(Clone, Debug, Default)]
pub struct Traffic {
    /// Every component with a network grant.
    pub usage: Vec<NetworkUsage>,
    pub connections: Vec<OpenConnection>,
}

/// The system as the application sees it.
pub trait Source {
    /// Reports a sample every second and after every event, without end.
    fn watch(&self, language: Language, report: Report) -> Answer<()>;
    /// The newest lines of the log, oldest first.
    fn log(&self) -> Answer<Option<Vec<String>>>;
    fn restart(&self, id: &str) -> Answer<Result<(), Problem>>;
    /// Ends a component as if it had crashed and watches what happens then.
    fn end(&self, id: &str) -> Answer<Result<Recovery, Problem>>;
    /// Ends an open connection.
    fn end_connection(&self, id: u64) -> Answer<Result<(), NetworkProblem>>;
    /// Takes the network access of a component away or gives it back.
    fn set_blocked(&self, id: &str, blocked: bool) -> Answer<Result<(), NetworkProblem>>;
    /// The declared state of the system: who may access what. Empty if the
    /// application may not read it.
    fn declared(&self) -> Rc<Vec<ComponentSpec>>;
}

#[derive(Clone, Debug)]
pub enum Event {
    Sample(Rc<Sample>),
    Storage(Storage),
    /// `None` while the network service does not answer.
    Network(Option<Rc<Traffic>>),
    /// Somebody asks for the page about the network.
    ShowNetwork,
}

/// Lines the component manager gives at most.
const LINES: u32 = 1000;
const PERIOD: Duration = Duration::from_secs(1);
/// Seconds between questions about the store, which change slowly.
const STORE_PERIOD: Duration = Duration::from_secs(4);
/// Events of one restart come together; one look at all of them is enough.
const PAUSE: Duration = Duration::from_millis(20);

/// The services of the running system.
pub struct Services {
    components: Link<Components>,
    store: Link<ObjectStore>,
    activity: Link<NetworkActivity>,
    control: Link<NetworkControl>,
    kernel: Rc<Option<Authority>>,
    declared: Rc<Vec<ComponentSpec>>,
}

impl Services {
    pub fn new(kit: &Kit) -> Services {
        let startup = kit.startup();
        let kernel = startup.take::<Authority>("statistics").ok();
        let declared = startup
            .take::<Memory>("manifest")
            .ok()
            .and_then(|memory| read_manifest(&memory, startup.number("manifest.size")?));
        if kernel.is_none() {
            warn!("without the grant `statistics` messages are not counted");
        }
        Services {
            components: kit.link("components"),
            store: kit.link("storage"),
            activity: kit.link("activity"),
            control: kit.link("network"),
            kernel: Rc::new(kernel),
            declared: Rc::new(declared.unwrap_or_default()),
        }
    }
}

fn read_manifest(memory: &Memory, size: usize) -> Option<Vec<ComponentSpec>> {
    let mapping = memory.map_range(0, size, Access::Read).ok()?;
    let manifest: Manifest = wire::from_bytes(mapping.as_slice()).ok()?;
    Some(manifest.components)
}

/// Instances of drivers and applications have a number behind the id.
fn component_of(domain: &str) -> &str {
    domain.split_once('#').map_or(domain, |(id, _)| id)
}

/// Asks the kernel for what the component manager does not count.
fn ask_kernel(authority: &Authority, sample: &mut Sample) {
    if let Ok(stats) = system::stats(authority) {
        sample.messages = stats.ipc_messages;
    }
    for domain in system::domains(authority).unwrap_or_default() {
        let id = component_of(system::domain_name(&domain));
        let usage: &mut Usage = sample.usage.entry(id.into()).or_default();
        usage.messages += domain.ipc_messages;
        usage.threads += domain.threads;
    }
}

async fn watch_components(
    components: components::Client,
    kernel: Rc<Option<Authority>>,
    language: Language,
    report: Report,
) {
    let _ = components.set_locale(language.code());
    let mut events = components.events();
    let mut ticks = Interval::new(PERIOD);
    loop {
        let (list, system) = (components.list().await, components.system().await);
        let (Ok(list), Ok(system)) = (list, system) else {
            return;
        };
        let mut sample = Sample {
            at: Duration::from_nanos(Instant::now().0),
            components: list,
            system,
            usage: BTreeMap::new(),
            messages: 0,
        };
        if let Some(authority) = &*kernel {
            ask_kernel(authority, &mut sample);
        }
        report(Event::Sample(Rc::new(sample)));
        let ended = Cell::new(false);
        let changed = async {
            ended.set(events.next().await.is_none());
            sleep(PAUSE).await;
        };
        select(changed, ticks.tick()).await;
        if ended.get() {
            return;
        }
    }
}

async fn watch_store(store: object_store::Client, report: Report) {
    while !store.as_ref().is_disconnected() {
        // A store that cannot answer is asked again later.
        if let Ok(stats) = store.stats().await {
            let medium = store.medium().await.ok();
            report(Event::Storage(Storage {
                stats,
                medium: medium.as_ref().map(PlaceKind::from),
            }));
        }
        sleep(STORE_PERIOD).await;
    }
}

async fn watch_network(network: network_activity::Client, report: Report) {
    loop {
        let (usage, connections) = (network.usage().await, network.connections().await);
        let (Ok(usage), Ok(connections)) = (usage, connections) else {
            report(Event::Network(None));
            return;
        };
        report(Event::Network(Some(Rc::new(Traffic {
            usage,
            connections,
        }))));
        sleep(PERIOD).await;
    }
}

async fn watch_requests(control: network_control::Client, report: Report) {
    let mut events = control.events();
    while let Some(network_control::Event::ShowRequested) = events.next().await {
        report(Event::ShowNetwork);
    }
}

impl Source for Services {
    fn watch(&self, language: Language, report: Report) -> Answer<()> {
        let (components, store) = (self.components.clone(), self.store.clone());
        let kernel = self.kernel.clone();
        let (activity, control) = (self.activity.clone(), self.control.clone());
        Box::pin(async move {
            let states = components.serve(|components| {
                watch_components(components, kernel.clone(), language, report.clone())
            });
            let storage = store.serve(|store| watch_store(store, report.clone()));
            let traffic = activity.serve(|activity| watch_network(activity, report.clone()));
            let requests = control.serve(|control| watch_requests(control, report.clone()));
            join(join(states, storage), join(traffic, requests)).await;
        })
    }

    fn log(&self) -> Answer<Option<Vec<String>>> {
        let link = self.components.clone();
        Box::pin(async move {
            let lines = link.call(|components| async move { components.log(LINES).await });
            lines.await.ok()
        })
    }

    fn restart(&self, id: &str) -> Answer<Result<(), Problem>> {
        let (link, id) = (self.components.clone(), String::from(id));
        Box::pin(async move {
            let components = link.client().await.ok_or(CallError::Disconnected)?;
            components.restart(&id).await
        })
    }

    fn end(&self, id: &str) -> Answer<Result<Recovery, Problem>> {
        let (link, id) = (self.components.clone(), String::from(id));
        Box::pin(async move { end_component(&link, &id).await })
    }

    fn end_connection(&self, id: u64) -> Answer<Result<(), NetworkProblem>> {
        let link = self.control.clone();
        Box::pin(async move {
            let control = link.client().await.ok_or(CallError::Disconnected)?;
            control.end(id).await
        })
    }

    fn set_blocked(&self, id: &str, blocked: bool) -> Answer<Result<(), NetworkProblem>> {
        let (link, id) = (self.control.clone(), String::from(id));
        Box::pin(async move {
            let control = link.client().await.ok_or(CallError::Disconnected)?;
            control.set_blocked(&id, blocked).await
        })
    }

    fn declared(&self) -> Rc<Vec<ComponentSpec>> {
        self.declared.clone()
    }
}
