use alloc::string::String;
use core::cell::RefCell;
use core::fmt;
use core::future::Future;

use synordel_contracts::startup::host::HostError;
use synordel_idl::{CallError, Contract};
use synordel_sys::sync::Mutex;
use synordel_sys::time::{Duration, sleep};

use crate::startup::{ConnectError, Startup};

const FIRST_DELAY: Duration = Duration::from_millis(50);
const LAST_DELAY: Duration = Duration::from_secs(2);

/// Connection to a service that is opened again after the service has
/// restarted. State a client built up in the service (buffers, subscriptions)
/// is lost then, so the user has to build it up again on the new client.
///
/// ```ignore
/// loop {
///     let store = service.available().await?;
///     let mut events = store.events();
///     while let Some(event) = events.next().await { … }
/// }
/// ```
pub struct Service<C: Contract> {
    startup: Startup,
    grant: String,
    client: RefCell<Option<C::Client>>,
    /// Several tasks that notice a restart share one new connection.
    connecting: Mutex<()>,
}

impl<C: Contract> Service<C> {
    pub(crate) fn new(startup: Startup, grant: &str) -> Self {
        Service {
            startup,
            grant: grant.into(),
            client: RefCell::new(None),
            connecting: Mutex::new(()),
        }
    }

    fn connected(&self) -> Option<C::Client> {
        self.client
            .borrow()
            .clone()
            .filter(|client| !client.as_ref().is_disconnected())
    }

    /// The current connection, or a new one if there is none.
    pub async fn client(&self) -> Result<C::Client, ConnectError> {
        if let Some(client) = self.connected() {
            return Ok(client);
        }
        let _guard = self.connecting.lock().await;
        if let Some(client) = self.connected() {
            return Ok(client);
        }
        let client = self.startup.connect::<C>(&self.grant).await?;
        self.client.replace(Some(client.clone()));
        Ok(client)
    }

    /// Like [`Service::client`], but waits as long as the service is stopped
    /// or has failed. Errors other than `Unavailable` are final.
    pub async fn available(&self) -> Result<C::Client, ConnectError> {
        let mut delay = FIRST_DELAY;
        loop {
            match self.client().await {
                Err(CallError::Service(HostError::Unavailable)) => {
                    sleep(delay).await;
                    delay = (delay * 2).min(LAST_DELAY);
                }
                result => return result,
            }
        }
    }

    /// Runs `request` and repeats it once on a new connection if the service
    /// ended meanwhile. It may then have taken effect twice, so use this only
    /// for requests where that does no harm.
    pub async fn call<T, E, F, R>(&self, request: F) -> Result<T, CallError<E>>
    where
        F: Fn(C::Client) -> R,
        R: Future<Output = Result<T, CallError<E>>>,
    {
        for _ in 0..2 {
            let client = match self.client().await {
                Ok(client) => client,
                // To the caller a service without a connection is one that
                // has ended.
                Err(CallError::Service(_)) => return Err(CallError::Disconnected),
                Err(CallError::Kernel(error)) => return Err(CallError::Kernel(error)),
                Err(_) => return Err(CallError::Disconnected),
            };
            match request(client).await {
                Err(CallError::Disconnected) => {
                    // Also covers a server that closed the connection but
                    // whose last messages are still unread.
                    self.client.replace(None);
                }
                result => return result,
            }
        }
        Err(CallError::Disconnected)
    }
}

impl<C: Contract> fmt::Debug for Service<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Service<{}>({})", C::NAME, self.grant)
    }
}
