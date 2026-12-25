//! `synordel.system.Host`: what a running component may ask for.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::components::components::State;
use synordel_contracts::manifest::{GrantKind, GrantSpec};
use synordel_contracts::startup::host::{Context, HostError, Server};
use synordel_rt::exec::{Either, select};
use synordel_rt::{Channel, info, warn};

use crate::instance::{Component, Goal, Instance, Purpose};
use crate::manager::{Client, Manager};

/// The connection to the process of one instance.
pub struct Line {
    manager: Rc<Manager>,
    instance: Rc<Instance>,
}

impl Line {
    pub fn new(manager: Rc<Manager>, instance: Rc<Instance>) -> Self {
        Line { manager, instance }
    }

    /// The manifest decides, not the request.
    fn grant(&self, name: &str) -> Result<&GrantSpec, HostError> {
        let spec = &self.instance.component.spec;
        let grant = spec
            .grants
            .iter()
            .find(|grant| grant.name == name)
            .filter(|grant| {
                matches!(
                    grant.kind,
                    GrantKind::Service | GrantKind::Document | GrantKind::Network
                )
            });
        grant.ok_or_else(|| {
            warn!("{} asks for {name}, which it was not granted", spec.id);
            HostError::NotGranted
        })
    }

    fn provider(&self, grant: &GrantSpec) -> Result<&Rc<Component>, HostError> {
        let provider = self.manager.component(&grant.provider);
        provider.ok_or(HostError::Unavailable)
    }

    async fn open(&self, grant: &str, number: Option<u64>) -> Result<Channel, HostError> {
        let grant = self.grant(grant)?;
        if grant.kind == GrantKind::Document {
            let Purpose::Launch {
                object: Some(object),
                ..
            } = self.instance.purpose
            else {
                return Err(HostError::NotGranted);
            };
            let document = self.manager.open_document(&self.instance, grant, object);
            return document.await.map(Channel::from).map_err(|error| {
                warn!("{}: {error}", self.instance.name());
                HostError::Unavailable
            });
        }
        let client = Client {
            component: &self.instance.component,
            number: self.instance.number,
        };
        let provider = self.provider(grant)?;
        self.manager
            .connect(client, provider, number, &grant.contract)
            .await
    }
}

/// Gives up when the component that asks is gone.
async fn while_connected<T>(
    cx: &Context,
    request: impl Future<Output = Result<T, HostError>>,
) -> Result<T, HostError> {
    match select(request, cx.closed()).await {
        Either::First(result) => result,
        Either::Second(()) => Err(HostError::Unavailable),
    }
}

impl Server for Line {
    async fn connect(&self, cx: &Context, grant: String) -> Result<Channel, HostError> {
        while_connected(cx, self.open(&grant, None)).await
    }

    async fn ready(&self, _: &Context) {
        let instance = &self.instance;
        if instance.goal.get() != Goal::Run || instance.state.get() != State::Starting {
            return;
        }
        match instance.purpose {
            Purpose::Device(at) => info!(
                "synordel: ready {} for {:02x}:{:02x}.{}",
                instance.component.spec.id, at.bus, at.device, at.function
            ),
            _ => info!("synordel: ready {}", instance.component.spec.id),
        }
        self.manager.set_state(instance, State::Running);
    }

    async fn instances(&self, cx: &Context, grant: String) -> Result<Vec<u64>, HostError> {
        let grant = self.grant(&grant)?;
        let provider = self.provider(grant)?;
        while_connected(cx, self.manager.instances(provider)).await
    }

    async fn connect_instance(
        &self,
        cx: &Context,
        grant: String,
        instance: u64,
    ) -> Result<Channel, HostError> {
        while_connected(cx, self.open(&grant, Some(instance))).await
    }
}
