//! Runs components in host tests: a small component manager that connects
//! grants to servers of the same test.
//!
//! ```ignore
//! block_on(async {
//!     let counter = Component::spawn("counter", my_component::counter);
//!     let client = counter.connect::<Counter>()?;
//!     let visitor = Builder::new()
//!         .service::<Counter>("counter", &counter)
//!         .spawn("visitor", my_component::visitor);
//!     assert_eq!(visitor.exit_code().await, 0);
//! });
//! ```

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::future::Future;

use synordel_contracts::common::{Property, Value};
use synordel_contracts::startup::{self as contract, Host, host};
use synordel_idl::{Contract, wire};
use synordel_sys::exec::{self, JoinHandle};
use synordel_sys::sync::Notify;
use synordel_sys::{Channel, Handle, Result};

use crate::entry::Termination;
use crate::startup::{Environment, Startup};

type Connect = Box<dyn Fn(Channel)>;

/// Instances behind a `Service` grant.
enum Provider {
    Component(Component, &'static str),
    Test(Connect),
}

type Providers = BTreeMap<String, Vec<Provider>>;

/// A component running in the test.
#[derive(Clone)]
pub struct Component {
    inner: Rc<ComponentInner>,
}

struct ComponentInner {
    name: String,
    events: host::EventSender,
    ready: Cell<bool>,
    changed: Notify,
    exit: Cell<Option<i32>>,
    task: RefCell<Option<JoinHandle<()>>>,
    clients: Cell<u64>,
}

/// Options for a component under test.
#[derive(Default)]
pub struct Builder {
    arguments: Vec<Property>,
    providers: Providers,
    capabilities: Vec<(String, Handle)>,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    pub fn argument(mut self, name: &str, value: Value) -> Self {
        self.arguments.push(Property {
            name: name.into(),
            value,
        });
        self
    }

    fn provider(mut self, grant: &str, provider: Provider) -> Self {
        self.providers
            .entry(grant.into())
            .or_default()
            .push(provider);
        self
    }

    /// `Service` grant: connections to contract `C` of another component.
    /// Called again for the same grant it adds an instance, as of a driver
    /// with several devices; they are numbered from 1.
    pub fn service<C: Contract>(self, grant: &str, provider: &Component) -> Self {
        self.provider(grant, Provider::Component(provider.clone(), C::NAME))
    }

    /// `Service` grant answered by the test: `serve` gets the channel of each
    /// new connection. Adds an instance like [`Builder::service`].
    pub fn connection(self, grant: &str, serve: impl Fn(Channel) + 'static) -> Self {
        self.provider(grant, Provider::Test(Box::new(serve)))
    }

    /// Any other grant.
    pub fn capability(mut self, grant: &str, capability: impl Into<Handle>) -> Self {
        self.capabilities.push((grant.into(), capability.into()));
        self
    }

    /// Starts `main` as a task of the test. Needs a running executor.
    pub fn spawn<F, R>(self, name: &str, main: F) -> Component
    where
        F: FnOnce(Startup) -> R + 'static,
        R: Future<Output: Termination> + 'static,
    {
        let (client, server) = synordel_idl::pair::<Host>().expect("emulated kernel");
        let connection = server.into_connection();
        let component = Component {
            inner: Rc::new(ComponentInner {
                name: name.into(),
                events: connection.events(),
                ready: Cell::new(false),
                changed: Notify::new(),
                exit: Cell::new(None),
                task: RefCell::new(None),
                clients: Cell::new(0),
            }),
        };
        let manager = Manager {
            component: component.clone(),
            providers: self.providers,
        };
        exec::spawn(async move {
            // Ends with the component.
            let _ = host::serve(connection, manager).await;
        });
        let mut grants = alloc::vec![contract::Grant {
            name: "host".into(),
            capability: client.into(),
        }];
        for (name, capability) in self.capabilities {
            grants.push(contract::Grant { name, capability });
        }
        let message = wire::encode_message(contract::Startup {
            component: name.into(),
            arguments: self.arguments,
            grants,
        })
        .expect("startup message");
        let own = component.clone();
        let task = exec::spawn(async move {
            // Through bytes, as on the real system.
            let code = match Startup::from_message(message) {
                Ok(startup) => main(startup).await.exit_code(),
                Err(error) => panic!("{error}"),
            };
            own.inner.exit.set(Some(code));
            own.inner.changed.notify_all();
        });
        component.inner.task.replace(Some(task));
        component
    }
}

impl Component {
    /// Starts a component without grants except `host`.
    pub fn spawn<F, R>(name: &str, main: F) -> Component
    where
        F: FnOnce(Startup) -> R + 'static,
        R: Future<Output: Termination> + 'static,
    {
        Builder::new().spawn(name, main)
    }

    /// Hands the component a client named `test`.
    pub fn connect<C: Contract>(&self) -> Result<C::Client> {
        let (client, server) = Channel::create()?;
        self.deliver(C::NAME, "test", server);
        Ok(client.into())
    }

    /// Hands the component `channel` as a new connection of `component` to
    /// `contract`, as the component manager does.
    pub fn deliver(&self, contract: &str, component: &str, channel: Channel) {
        let instance = self.inner.clients.get() + 1;
        self.inner.clients.set(instance);
        // A component that has ended drops the channel, which the client
        // sees, as with the real component manager.
        let _ = self
            .inner
            .events
            .incoming(contract, component, instance, channel);
    }

    /// Waits until the component has called `ready`.
    pub async fn ready(&self) {
        while !self.inner.ready.get() {
            self.inner.changed.notified().await;
        }
    }

    /// Asks the component to finish and returns its exit code.
    pub async fn terminate(&self) -> i32 {
        let _ = self.inner.events.terminate();
        self.exit_code().await
    }

    /// Waits for the component to end by itself.
    pub async fn exit_code(&self) -> i32 {
        loop {
            if let Some(code) = self.inner.exit.get() {
                return code;
            }
            self.inner.changed.notified().await;
        }
    }

    /// Ends the component without a chance to clean up, as after a crash.
    /// Only its main task ends, including `serve_clients`; tasks it has
    /// spawned go on.
    pub fn kill(&self) {
        if let Some(task) = self.inner.task.take() {
            task.cancel();
        }
        self.inner.exit.set(Some(-1));
        self.inner.changed.notify_all();
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }
}

struct Manager {
    component: Component,
    providers: Providers,
}

impl Manager {
    fn connect(&self, grant: &str, index: usize) -> core::result::Result<Channel, host::HostError> {
        let providers = self
            .providers
            .get(grant)
            .ok_or(host::HostError::NotGranted)?;
        let provider = providers.get(index).ok_or(host::HostError::Unavailable)?;
        let (client, server) = Channel::create().map_err(|_| host::HostError::Unavailable)?;
        match provider {
            Provider::Test(serve) => serve(server),
            Provider::Component(provider, _) if provider.inner.exit.get().is_some() => {
                return Err(host::HostError::Unavailable);
            }
            Provider::Component(provider, contract) => {
                provider.deliver(contract, self.component.name(), server);
            }
        }
        Ok(client)
    }
}

impl host::Server for Manager {
    async fn connect(
        &self,
        _: &host::Context,
        grant: String,
    ) -> core::result::Result<Channel, host::HostError> {
        Manager::connect(self, &grant, 0)
    }

    async fn ready(&self, _: &host::Context) {
        self.component.inner.ready.set(true);
        self.component.inner.changed.notify_all();
    }

    async fn instances(
        &self,
        _: &host::Context,
        grant: String,
    ) -> core::result::Result<Vec<u64>, host::HostError> {
        let providers = self.providers.get(&grant);
        let providers = providers.ok_or(host::HostError::NotGranted)?;
        Ok((1..=providers.len() as u64).collect())
    }

    async fn connect_instance(
        &self,
        _: &host::Context,
        grant: String,
        instance: u64,
    ) -> core::result::Result<Channel, host::HostError> {
        let index = usize::try_from(instance.wrapping_sub(1)).unwrap_or(usize::MAX);
        Manager::connect(self, &grant, index)
    }
}
