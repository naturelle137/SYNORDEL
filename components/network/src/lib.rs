//! The network stack. It takes frames from the one driver it is granted and
//! offers connections to the hosts the manifest names for each component,
//! by name: it asks the name server itself, so no component can name an
//! address.
//!
//! | Module | Content |
//! |---|---|
//! | `stack` | smoltcp over two queues of frames: IPv4, DHCP, DNS, TCP, UDP |
//! | `core` | shared state, status, limits of connections |
//! | `connection` | `Network` and `Connection` |
//! | `policy` | the hosts of each component |
//! | `activity` | traffic, open connections and refusals per component |
//! | `blocked` | components whose access the user has taken away |
//! | `control` | `NetworkActivity` and `NetworkControl` |
//! | `address` | which addresses a name must not lead to |
//! | `drive` | the adapter, its frames and the setting `network.enabled` |
//!
//! Off (`network.enabled`) means no packet leaves: the adapter is switched
//! off and the stack forgotten, with nothing said to anybody.
#![no_std]

extern crate alloc;

mod activity;
mod address;
mod blocked;
mod connection;
mod control;
mod core;
mod drive;
mod policy;
mod stack;

use alloc::rc::Rc;

use synordel_contracts::manifest::Manifest;
use synordel_contracts::network::network_status::{self, State};
use synordel_contracts::network::{
    Network, NetworkActivity, NetworkControl, NetworkStatus, network, network_activity,
    network_control,
};
use synordel_contracts::settings::Settings;
use synordel_contracts::{Connection, Contract};
use synordel_idl::wire;
use synordel_rt::exec::{Either3, select3};
use synordel_rt::{Access, Memory, Startup, warn};

use crate::core::Core;
pub use crate::core::PER_COMPONENT;
use crate::policy::Policy;

/// Why the service cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

struct Status(Rc<Core>);

impl network_status::Server for Status {
    async fn state(&self, _: &network_status::Context) -> State {
        self.0.state()
    }
}

/// The manifest that the component manager has started everybody from.
fn manifest(startup: &Startup) -> Option<Manifest> {
    let memory = startup.take::<Memory>("manifest").ok()?;
    let size = startup.number::<usize>("manifest.size")?;
    let mapping = memory.map_range(0, size, Access::Read).ok()?;
    wire::from_bytes(mapping.as_slice()).ok()
}

/// Provides `Network`, `NetworkStatus`, `NetworkActivity` and
/// `NetworkControl`. Grants: `adapter` (`Nic`),
/// `settings`, `manifest`.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let manifest = manifest(&startup).ok_or(Failure("the manifest cannot be read"))?;
    let settings = startup.service::<Settings>("settings");
    let core = Core::new(Policy::new(&manifest), settings);
    let serve = startup.serve_clients(|client| {
        let core = core.clone();
        async move {
            match client.contract.as_str() {
                Network::NAME => {
                    let connector = connection::Connector {
                        core,
                        component: client.component.clone(),
                    };
                    network::serve(client.into_end::<Network>(), connector).await
                }
                NetworkStatus::NAME => {
                    let connection: Connection<NetworkStatus> =
                        client.into_end::<NetworkStatus>().into();
                    core.watchers.add(connection.events());
                    network_status::serve(connection, Status(core.clone())).await
                }
                NetworkActivity::NAME => {
                    let end = client.into_end::<NetworkActivity>();
                    network_activity::serve(end, control::Look(core.clone())).await
                }
                NetworkControl::NAME => {
                    let connection: Connection<NetworkControl> =
                        client.into_end::<NetworkControl>().into();
                    core.shows.add(connection.events());
                    network_control::serve(connection, control::Hand(core.clone())).await
                }
                other => {
                    warn!("no contract {other}");
                    Ok(())
                }
            }
        }
    });
    let settings = drive::follow_setting(&core);
    let adapter = drive::adapters(&core, &startup);
    match select3(serve, adapter, settings).await {
        Either3::First(()) => Ok(()),
        _ => Err(Failure("the network cannot go on")),
    }
}
