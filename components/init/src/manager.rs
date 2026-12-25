//! All components together: who may talk to whom, and the start and end of
//! the system.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::{ObjectId, Property};
use synordel_contracts::components::components::{self, ComponentError, Info, State, System};
use synordel_contracts::components::{self as contract, components::GrantInfo};
use synordel_contracts::display::Display;
use synordel_contracts::manifest::{GrantKind, Manifest};
use synordel_contracts::pci::PciBus;
use synordel_contracts::startup::host::HostError;
use synordel_contracts::storage::ObjectStore;
use synordel_contracts::{Contract, SendError, Subscribers};
use synordel_rt::sync::{Notify, oneshot};
use synordel_rt::{Channel, error, info, warn};

use crate::control::Control;
use crate::detach;
use crate::devices::Devices;
use crate::instance::{Component, Goal, Instance, Purpose, is_pending};
use crate::journal::Journal;
use crate::platform::{End, Platform};

/// Id of the component manager itself in the manifest.
const OWN_ID: &str = "init";

/// The component that wants a connection, for the provider and for finding
/// circles.
#[derive(Clone, Copy)]
pub struct Client<'a> {
    pub component: &'a Component,
    pub number: u64,
}

pub struct Manager {
    pub(crate) platform: Box<dyn Platform>,
    version: String,
    commit: String,
    german: bool,
    components: Vec<Rc<Component>>,
    by_id: BTreeMap<String, usize>,
    /// Entry for this component itself; its id is `init`.
    own: Rc<Component>,
    /// A state somewhere has changed.
    pub(crate) changed: Notify,
    pub(crate) watchers: Subscribers<components::EventSender>,
    /// Which component waits for which: pairs of `Component::index`.
    waiting: RefCell<Vec<(usize, usize)>>,
    last_number: Cell<u64>,
    shutting_down: Cell<bool>,
    /// The display driver has a client that draws.
    screen_taken: Cell<bool>,
    journal: RefCell<Journal>,
    pub(crate) devices: Devices,
}

/// Removes the entry of a component that does not wait any more.
struct Waiting<'a> {
    manager: &'a Manager,
    edge: (usize, usize),
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut waiting = self.manager.waiting.borrow_mut();
        if let Some(at) = waiting.iter().position(|edge| *edge == self.edge) {
            waiting.swap_remove(at);
        }
    }
}

impl Manager {
    /// `german`: language for clients that have not chosen one.
    pub fn new(manifest: Manifest, platform: Box<dyn Platform>, german: bool) -> Rc<Manager> {
        let mut by_id = BTreeMap::new();
        let mut components = Vec::new();
        for spec in manifest.components {
            let index = components.len();
            if by_id.insert(spec.id.clone(), index).is_some() {
                error!("the manifest has {} twice, the last one counts", spec.id);
            }
            components.push(Rc::new(Component::new(spec, index)));
        }
        let own = match by_id.get(OWN_ID) {
            Some(&index) => components[index].clone(),
            None => {
                // Works, but nobody can be granted access to `Components`.
                let spec = synordel_contracts::manifest::ComponentSpec {
                    id: OWN_ID.into(),
                    ..Default::default()
                };
                Rc::new(Component::new(spec, components.len()))
            }
        };
        Rc::new(Manager {
            platform,
            version: manifest.version,
            commit: manifest.commit,
            german,
            components,
            by_id,
            own,
            changed: Notify::new(),
            watchers: Subscribers::default(),
            waiting: RefCell::default(),
            last_number: Cell::new(0),
            shutting_down: Cell::new(false),
            screen_taken: Cell::new(false),
            journal: RefCell::default(),
            devices: Devices::default(),
        })
    }

    pub(crate) fn component(&self, id: &str) -> Option<&Rc<Component>> {
        self.by_id.get(id).map(|&index| &self.components[index])
    }

    pub(crate) fn components(&self) -> &[Rc<Component>] {
        &self.components
    }

    fn is_own(&self, component: &Component) -> bool {
        component.index == self.own.index
    }

    /// The first component that provides a contract.
    pub(crate) fn provider_of(&self, contract: &str) -> Option<&Rc<Component>> {
        self.components
            .iter()
            .find(|component| component.spec.provides.iter().any(|name| name == contract))
    }

    /// This component as a client of others.
    pub(crate) fn as_client(&self) -> Client<'_> {
        Client {
            component: &self.own,
            number: 0,
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.get()
    }

    pub(crate) fn set_state(&self, instance: &Instance, state: State) {
        if instance.state.replace(state) != state {
            self.announce(&instance.component);
        }
    }

    pub(crate) fn announce(&self, component: &Component) {
        self.changed.notify_all();
        self.watchers
            .emit(|watcher| watcher.changed(&component.spec.id));
    }

    pub(crate) fn add_instance(&self, component: &Rc<Component>, purpose: Purpose) -> Rc<Instance> {
        let number = self.last_number.get() + 1;
        self.last_number.set(number);
        let instance = Instance::new(component, number, purpose);
        component.instances.borrow_mut().push(instance.clone());
        instance
    }

    // ---- start ------------------------------------------------------------

    /// Starts a service or driver that is not running. One that has failed
    /// stays so until somebody restarts it.
    pub(crate) fn start(self: &Rc<Self>, component: &Rc<Component>) {
        if self.is_shutting_down() || self.is_own(component) || component.spec.application {
            return;
        }
        if component.is_driver() {
            component.wanted.set(true);
            self.watch_devices();
        } else if component.instances.borrow().is_empty() {
            self.add_instance(component, Purpose::Service);
        }
        for instance in component.instances() {
            if instance.state.get() == State::Stopped {
                self.supervise(&instance);
            }
        }
    }

    /// Starts everything that belongs to a running system and waits until it
    /// is ready or has failed. `progress` gets the finished percentage, `None`
    /// once the desktop draws.
    pub async fn boot(self: &Rc<Self>, progress: impl Fn(Option<u32>)) {
        let wanted: Vec<_> = self
            .components
            .iter()
            .filter(|c| c.spec.autostart && !self.is_own(c))
            .cloned()
            .collect();
        for component in &wanted {
            self.start(component);
        }
        loop {
            let settled = wanted.iter().filter(|c| c.is_settled()).count();
            progress(
                (!self.screen_taken.get())
                    .then(|| (settled * 100).checked_div(wanted.len()).unwrap_or(100) as u32),
            );
            if settled == wanted.len() {
                // Lets go of the screen.
                progress(None);
                return;
            }
            self.changed.notified().await;
        }
    }

    /// Runs one component until its process has ended.
    pub async fn run_to_end(self: &Rc<Self>, id: &str) -> Option<End> {
        let component = self.component(id)?.clone();
        self.start(&component);
        while !component.is_settled() || component.state() == State::Running {
            self.changed.notified().await;
        }
        let instance = component.instances().into_iter().next()?;
        instance.end.get()
    }

    // ---- connections --------------------------------------------------------

    /// Finds out whether `component` waits for `other`, directly or through
    /// others.
    fn waits_for(&self, component: usize, other: usize) -> bool {
        let waiting = self.waiting.borrow();
        let mut reached = Vec::from([component]);
        let mut next = 0;
        while let Some(&from) = reached.get(next) {
            next += 1;
            for (_, to) in waiting.iter().filter(|(source, _)| *source == from) {
                if *to == other {
                    return true;
                }
                if !reached.contains(to) {
                    reached.push(*to);
                }
            }
        }
        false
    }

    /// Opens a connection for `client` to `contract` of `provider`, to a
    /// certain instance or the first one that is ready. Waits while the
    /// provider starts.
    pub(crate) async fn connect(
        self: &Rc<Self>,
        client: Client<'_>,
        provider: &Rc<Component>,
        instance: Option<u64>,
        contract: &str,
    ) -> Result<Channel, HostError> {
        if self.is_own(provider) {
            return self.connect_here(contract);
        }
        self.start(provider);
        let edge = (client.component.index, provider.index);
        self.waiting.borrow_mut().push(edge);
        let _waiting = Waiting {
            manager: self,
            edge,
        };
        loop {
            if self.is_shutting_down() {
                return Err(HostError::Unavailable);
            }
            let candidates: Vec<_> = provider
                .instances()
                .into_iter()
                .filter(|i| instance.is_none_or(|number| i.number == number))
                .collect();
            let ready = candidates
                .iter()
                .find(|i| i.state.get() == State::Running && i.accepts_clients());
            let chosen = ready.or_else(|| {
                // The provider would wait for this client, and the client for
                // the provider.
                let started = candidates.iter().find(|i| i.accepts_clients())?;
                self.waits_for(provider.index, client.component.index)
                    .then(|| {
                        info!(
                            "{} and {} need each other to start",
                            client.component.spec.id, provider.spec.id
                        );
                        started
                    })
            });
            if let Some(chosen) = chosen {
                match deliver(chosen, client, contract) {
                    Ok(channel) => {
                        if provider
                            .spec
                            .provides
                            .iter()
                            .any(|name| name == Display::NAME)
                        {
                            self.screen_taken.set(true);
                            self.changed.notify_all();
                        }
                        return Ok(channel);
                    }
                    // It is ending; its supervisor will notice.
                    Err(SendError::Disconnected) => {}
                    Err(error) => {
                        warn!("{} does not take clients: {error}", chosen.name());
                        return Err(HostError::Unavailable);
                    }
                }
            }
            // A process whose end has begun is still `Running` here until its
            // supervisor has noticed.
            let hopeless = candidates
                .iter()
                .all(|i| !is_pending(i.state.get()) && i.state.get() != State::Running)
                && (!provider.is_driver() || provider.devices_known.get());
            if hopeless {
                return Err(HostError::Unavailable);
            }
            self.changed.notified().await;
        }
    }

    /// Numbers of the instances of a provider, once they are known.
    pub(crate) async fn instances(
        self: &Rc<Self>,
        provider: &Rc<Component>,
    ) -> Result<Vec<u64>, HostError> {
        self.start(provider);
        while provider.is_driver() && !provider.devices_known.get() {
            if self.is_shutting_down() {
                return Err(HostError::Unavailable);
            }
            self.changed.notified().await;
        }
        let instances = provider.instances.borrow();
        Ok(instances.iter().map(|instance| instance.number).collect())
    }

    /// The component manager is a provider, too.
    fn connect_here(self: &Rc<Self>, contract: &str) -> Result<Channel, HostError> {
        if contract != contract::Components::NAME {
            return Err(HostError::Unavailable);
        }
        let (client, server) = Channel::create().map_err(|_| HostError::Unavailable)?;
        let control = Control::new(self.clone(), self.german);
        detach(async move {
            if let Err(error) = control.serve(server).await {
                warn!("connection to the component manager ended: {error}");
            }
        });
        Ok(client)
    }

    // ---- what the desktop can do ----------------------------------------------

    pub(crate) async fn launch(
        self: &Rc<Self>,
        id: &str,
        object: Option<ObjectId>,
        arguments: Vec<Property>,
    ) -> Result<u64, ComponentError> {
        let component = self.component(id).ok_or(ComponentError::Unknown)?;
        let spec = &component.spec;
        let refused = !spec.application
            || self.is_shutting_down()
            || object.is_some() && !component.has_grant(GrantKind::Document);
        if refused {
            return Err(ComponentError::Denied);
        }
        if !spec.multiple && !component.instances.borrow().is_empty() {
            return Err(ComponentError::AlreadyRunning);
        }
        component.crashed.set(false);
        let instance = self.add_instance(component, Purpose::Launch { object, arguments });
        let (sender, launched) = oneshot();
        instance.launched.replace(Some(sender));
        self.supervise(&instance);
        launched.await.unwrap_or(Err(ComponentError::Failed))?;
        Ok(instance.number)
    }

    /// What an instance was launched with.
    pub(crate) fn document(&self, id: &str, instance: u64) -> Option<ObjectId> {
        let instances = self.component(id)?.instances();
        let found = instances.iter().find(|i| i.number == instance)?;
        match found.purpose {
            Purpose::Launch { object, .. } => object,
            _ => None,
        }
    }

    /// A component that can be ended and started from outside.
    fn controlled(&self, id: &str) -> Result<&Rc<Component>, ComponentError> {
        let component = self.component(id).ok_or(ComponentError::Unknown)?;
        if self.is_own(component) || self.is_shutting_down() {
            return Err(ComponentError::Denied);
        }
        Ok(component)
    }

    pub(crate) async fn restart(self: &Rc<Self>, id: &str) -> Result<(), ComponentError> {
        let component = self.controlled(id)?;
        for instance in component.instances() {
            if instance.supervised.get() {
                self.set_state(&instance, State::Restarting);
                instance.redirect(Goal::Restart);
            } else {
                self.supervise(&instance);
            }
        }
        self.start(component);
        while !component.is_settled() {
            self.changed.notified().await;
        }
        match component.state() {
            State::Running => Ok(()),
            _ => Err(ComponentError::Failed),
        }
    }

    /// Answers when the processes have ended, so that the caller does not see
    /// an old state.
    pub(crate) async fn terminate(&self, id: &str) -> Result<(), ComponentError> {
        let mut ending = Vec::new();
        for instance in self.controlled(id)?.instances() {
            let process = instance.process.borrow().clone();
            if let Some(process) = process
                && instance.accepts_clients()
            {
                info!("{} is ended on request", instance.name());
                instance.ended_on_request.set(true);
                process.kill();
                ending.push((instance, process));
            }
        }
        for (instance, process) in ending {
            let is_there = || {
                let current = instance.process.borrow();
                current.as_ref().is_some_and(|p| Rc::ptr_eq(p, &process))
            };
            while is_there() {
                self.changed.notified().await;
            }
        }
        Ok(())
    }

    /// Language of the system, BCP 47.
    pub(crate) fn language(&self) -> &'static str {
        if self.german { "de" } else { "en" }
    }

    pub(crate) fn describe(&self, german: bool) -> Vec<Info> {
        let text = |de: &str, en: &str| String::from(if german { de } else { en });
        let describe = |component: &Rc<Component>| {
            let spec = &component.spec;
            let grants = spec.grants.iter().map(|grant| GrantInfo {
                name: grant.name.clone(),
                description: text(&grant.description_de, &grant.description_en),
            });
            let mut info = Info {
                id: spec.id.clone(),
                label: text(&spec.label_de, &spec.label_en),
                icon: spec.icon.clone(),
                application: spec.application,
                state: component.state(),
                restarts: component.restarts.get(),
                memory_limit: spec.memory_limit,
                grants: grants.collect(),
                opens: spec.opens.clone(),
                ..Info::default()
            };
            let mut add = |usage: crate::platform::Usage| {
                info.instances += 1;
                info.memory += usage.memory;
                info.cpu_ns += usage.cpu_ns;
            };
            if self.is_own(component) {
                add(self.platform.own_usage());
                info.state = State::Running;
            }
            for instance in component.instances() {
                if let Some(process) = &*instance.process.borrow() {
                    add(process.usage());
                }
            }
            info
        };
        self.components.iter().map(describe).collect()
    }

    pub(crate) fn system(&self) -> System {
        let system = self.platform.system().unwrap_or_else(|error| {
            error!("cannot read the statistics of the system: {error:?}");
            System::default()
        });
        System {
            version: self.version.clone(),
            commit: self.commit.clone(),
            ..system
        }
    }

    pub(crate) fn log(&self, lines: u32) -> Vec<String> {
        self.journal
            .borrow_mut()
            .tail(&*self.platform, lines as usize)
            .unwrap_or_else(|error| {
                error!("cannot read the log: {error:?}");
                Vec::new()
            })
    }

    // ---- the end ----------------------------------------------------------------

    /// Begins to end the system. The rest happens in a task, so that the
    /// caller gets an answer.
    pub(crate) fn shut_down(self: &Rc<Self>, reboot: bool) -> Result<(), ComponentError> {
        if self.shutting_down.replace(true) {
            return Err(ComponentError::Denied);
        }
        info!("synordel: shutting down");
        // Whoever waits for a connection gives up.
        self.changed.notify_all();
        let manager = self.clone();
        detach(async move {
            manager.end_all().await;
            info!("synordel: power off");
            if let Err(error) = manager.platform.power(reboot) {
                error!("cannot switch off: {error:?}");
            }
        });
        Ok(())
    }

    /// Whether `component` uses something that `other` provides, so that it
    /// has to end first.
    fn uses(&self, component: &Component, other: &Component) -> bool {
        let provides = |contract: &str| other.spec.provides.iter().any(|name| name == contract);
        component.is_driver() && provides(PciBus::NAME)
            || component.spec.grants.iter().any(|grant| match grant.kind {
                GrantKind::Service | GrantKind::Network => grant.provider == other.spec.id,
                GrantKind::Document => provides(ObjectStore::NAME),
                _ => false,
            })
    }

    async fn end_all(self: &Rc<Self>) {
        let mut remaining: Vec<_> = self.components.to_vec();
        remaining.retain(|c| c.instances.borrow().iter().any(|i| i.supervised.get()));
        while !remaining.is_empty() {
            let (mut unused, mut rest): (Vec<_>, Vec<_>) =
                remaining.iter().cloned().partition(|c| {
                    !remaining
                        .iter()
                        .any(|other| other.index != c.index && self.uses(other, c))
                });
            if unused.is_empty() {
                // They use each other; there is no right order.
                core::mem::swap(&mut unused, &mut rest);
            }
            for instance in unused.iter().flat_map(|c| c.instances()) {
                instance.redirect(Goal::Stop);
            }
            let is_active = |c: &Rc<Component>| c.instances().iter().any(|i| i.supervised.get());
            while unused.iter().any(is_active) {
                self.changed.notified().await;
            }
            remaining = rest;
        }
    }
}

/// Hands a new connection to a running process and returns the client's end.
fn deliver(instance: &Instance, client: Client<'_>, contract: &str) -> Result<Channel, SendError> {
    let (ours, theirs) = Channel::create()?;
    let line = instance.line.borrow();
    let line = line.as_ref().ok_or(SendError::Disconnected)?;
    let id = &client.component.spec.id;
    line.incoming(contract, id, client.number, theirs)?;
    Ok(ours)
}
