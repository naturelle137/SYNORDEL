use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::Future;

use synordel_contracts::common::{Property, Value};
use synordel_contracts::startup::{self as contract, host};
use synordel_idl::{CallError, Contract, ServeError, ServerEnd, wire};
use synordel_sys::sync::{Mutex, Notify, Receiver, Sender, unbounded};
use synordel_sys::{Authority, Channel, Handle, Message, exec};

use crate::service::Service;

/// What the runtime passes to a component's main function.
pub trait Environment: Sized {
    /// Reads the first message of the startup channel. Runs inside of the
    /// executor.
    fn from_message(message: Message) -> Result<Self, &'static str>;
}

/// Error of [`Startup::connect`]: `Service(NotGranted | Unavailable)` or a
/// failure of the connection to the component manager.
pub type ConnectError = CallError<host::HostError>;

/// A grant is missing or was taken before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantError;

impl fmt::Display for GrantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the grant is missing from the manifest or was taken before")
    }
}

impl core::error::Error for GrantError {}

/// Request of the component manager to finish.
#[derive(Default)]
struct Termination {
    requested: Cell<bool>,
    /// The component wants to finish on its own terms.
    handled: Cell<bool>,
    changed: Notify,
}

impl Termination {
    fn request(&self) {
        self.requested.set(true);
        self.changed.notify_all();
        #[cfg(not(unix))]
        if !self.handled.get() {
            crate::entry::exit(0);
        }
    }
}

struct Inner {
    component: String,
    arguments: Vec<Property>,
    grants: RefCell<Vec<contract::Grant>>,
    host: Option<host::Client>,
    incoming: Mutex<Receiver<Incoming>>,
    termination: Termination,
}

/// Everything a component starts with: its name, arguments and grants, and
/// the line to the component manager. Clones refer to the same start.
#[derive(Clone)]
pub struct Startup {
    inner: Rc<Inner>,
}

impl Environment for Startup {
    fn from_message(message: Message) -> Result<Self, &'static str> {
        wire::decode_message(message)
            .map(Startup::new)
            .map_err(|_| "the startup message is malformed")
    }
}

impl Startup {
    /// Takes the grants `log` and `host` for the runtime and starts listening
    /// to the component manager. Must run inside of an executor.
    pub fn new(message: contract::Startup) -> Startup {
        let contract::Startup {
            component,
            arguments,
            mut grants,
        } = message;
        let mut take = |name: &str| {
            let index = grants.iter().position(|grant| grant.name == name)?;
            Some(grants.remove(index).capability)
        };
        if let Some(log) = take("log") {
            crate::log::set_authority(Authority::from(log));
        }
        let host = take("host").map(|host| host::Client::from_channel(host.into()));
        // The component manager limits the number of clients.
        let (sender, incoming) = unbounded();
        let startup = Startup {
            inner: Rc::new(Inner {
                component,
                arguments,
                grants: RefCell::new(grants),
                host: host.clone(),
                incoming: Mutex::new(incoming),
                termination: Termination::default(),
            }),
        };
        if let Some(host) = host {
            exec::spawn(listen(host, sender, startup.inner.clone()));
        }
        startup
    }

    /// Id of this component in the manifest.
    pub fn component(&self) -> &str {
        &self.inner.component
    }

    pub fn arguments(&self) -> &[Property] {
        &self.inner.arguments
    }

    pub fn argument(&self, name: &str) -> Option<&Value> {
        let argument = self.inner.arguments.iter().find(|a| a.name == name)?;
        Some(&argument.value)
    }

    /// An argument that is a number, such as `framebuffer.width`; see
    /// `contracts/startup.sidl` for those the component manager adds.
    pub fn number<T: TryFrom<i64>>(&self, name: &str) -> Option<T> {
        match self.argument(name)? {
            Value::Int(value) => T::try_from(*value).ok(),
            _ => None,
        }
    }

    /// Takes a granted capability, for example
    /// `startup.take::<Memory>("framebuffer")`. The kernel checks its type on
    /// first use.
    pub fn take<T: From<Handle>>(&self, grant: &str) -> Result<T, GrantError> {
        let mut grants = self.inner.grants.borrow_mut();
        let index = grants
            .iter()
            .position(|candidate| candidate.name == grant)
            .ok_or(GrantError)?;
        Ok(grants.remove(index).capability.into())
    }

    /// Takes a grant that is a ready connection, such as the `document`
    /// chosen by the user.
    pub fn take_client<C: Contract>(&self, grant: &str) -> Result<C::Client, GrantError> {
        self.take::<Channel>(grant).map(C::Client::from)
    }

    /// Opens a connection to the service behind `grant`; waits while it is
    /// starting. For a connection that survives restarts of the service use
    /// [`Startup::service`].
    pub async fn connect<C: Contract>(&self, grant: &str) -> Result<C::Client, ConnectError> {
        let host = self.inner.host.as_ref().ok_or(CallError::Disconnected)?;
        host.connect(grant).await.map(C::Client::from)
    }

    /// Numbers of the instances behind `grant`, one for each device if the
    /// provider is a driver.
    pub async fn instances(&self, grant: &str) -> Result<Vec<u64>, ConnectError> {
        let host = self.inner.host.as_ref().ok_or(CallError::Disconnected)?;
        host.instances(grant).await
    }

    /// Like [`Startup::connect`], to one of [`Startup::instances`].
    pub async fn connect_instance<C: Contract>(
        &self,
        grant: &str,
        instance: u64,
    ) -> Result<C::Client, ConnectError> {
        let host = self.inner.host.as_ref().ok_or(CallError::Disconnected)?;
        let channel = host.connect_instance(grant, instance).await?;
        Ok(C::Client::from(channel))
    }

    /// The service behind `grant`, connected on first use and again whenever
    /// it has restarted.
    pub fn service<C: Contract>(&self, grant: &str) -> Service<C> {
        Service::new(self.clone(), grant)
    }

    /// Tells the component manager that dependants may start.
    pub fn ready(&self) {
        if let Some(host) = &self.inner.host {
            // Fails only if the component manager is gone, and then the
            // system is going down.
            let _ = host.ready();
        }
    }

    /// The next client of a contract this component provides; `None` when the
    /// component is to finish.
    pub async fn next_client(&self) -> Option<Incoming> {
        let mut incoming = self.inner.incoming.lock().await;
        match exec::select(self.terminating(), incoming.receive()).await {
            exec::Either::First(()) => None,
            exec::Either::Second(client) => client,
        }
    }

    /// Declares the component ready and serves all clients concurrently, each
    /// with the future returned by `serve`. Returns when the component is to
    /// finish; connections that are still open are closed then.
    ///
    /// ```ignore
    /// startup
    ///     .serve_clients(|client| {
    ///         let service = service.clone();
    ///         async move {
    ///             match client.contract.as_str() {
    ///                 Counter::NAME => counter::serve(client.into_end(), service).await,
    ///                 _ => Ok(()),
    ///             }
    ///         }
    ///     })
    ///     .await;
    /// ```
    pub async fn serve_clients<F, R>(&self, serve: F)
    where
        F: Fn(Incoming) -> R,
        R: Future<Output = Result<(), ServeError>>,
    {
        self.ready();
        let mut connections = exec::TaskSet::new();
        loop {
            let client = if connections.is_empty() {
                self.next_client().await
            } else {
                match exec::select(self.next_client(), connections.next()).await {
                    exec::Either::First(client) => client,
                    exec::Either::Second(_) => continue,
                }
            };
            let Some(client) = client else {
                return;
            };
            let component = client.component.clone();
            let serving = serve(client);
            connections.push(async move {
                if let Err(error) = serving.await {
                    crate::warn!("connection of {component} ended: {error}");
                }
            });
        }
    }

    /// Completes when the component manager asks the component to finish. It
    /// then has two seconds. A component that never calls this (nor
    /// [`Startup::next_client`]) is ended at once.
    pub async fn terminating(&self) {
        let termination = &self.inner.termination;
        termination.handled.set(true);
        while !termination.requested.get() {
            termination.changed.notified().await;
        }
    }
}

impl fmt::Debug for Startup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Startup")
            .field("component", &self.inner.component)
            .field("arguments", &self.inner.arguments)
            .field("grants", &self.inner.grants.borrow())
            .finish()
    }
}

async fn listen(host: host::Client, clients: Sender<Incoming>, startup: Rc<Inner>) {
    let mut events = host.events();
    while let Some(event) = events.next().await {
        match event {
            host::Event::Incoming {
                contract,
                component,
                instance,
                channel,
            } => {
                let client = Incoming {
                    contract,
                    component,
                    instance,
                    channel,
                };
                // The receiver lives as long as `startup`.
                let _ = clients.send(client).await;
            }
            host::Event::Terminate => startup.termination.request(),
        }
    }
    // Without a component manager nobody can use this component any more.
    startup.termination.request();
}

/// A client that connected to a contract this component provides.
#[derive(Debug)]
pub struct Incoming {
    /// Full name of the contract, `C::NAME`.
    pub contract: String,
    /// Who connected, as established by the component manager.
    pub component: String,
    pub instance: u64,
    pub channel: Channel,
}

impl Incoming {
    /// The server end for the generated `serve`. The caller has compared
    /// `contract` with `C::NAME`.
    pub fn into_end<C: Contract>(self) -> ServerEnd<C> {
        self.channel.into()
    }
}
