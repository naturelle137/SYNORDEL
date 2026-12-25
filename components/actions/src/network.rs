//! Actions on the network: show what goes over it, take the access of a
//! component away or give it back, end a connection. Taking away is free to
//! an agent under its mandate; giving back always needs the user.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_action_kit::Failure;
use synordel_contracts::CallError;
use synordel_contracts::common::{Origin, Property, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::ComponentError;
use synordel_contracts::network::{
    ControlError, NetworkActivity, NetworkControl, network_control,
};
use synordel_rt::Service;

use crate::call::{Call, Done};
use crate::undo::{Obstacle, Undo};

const MONITOR: &str = "monitor";

pub struct Network {
    pub components: Rc<Service<Components>>,
    pub control: Service<NetworkControl>,
    pub activity: Service<NetworkActivity>,
}

impl Network {
    pub async fn invoke(&self, call: &Call) -> Result<Done, Failure> {
        match call.action.as_str() {
            "network.show" => self.show(call).await,
            "network.block" => self.block(call).await,
            "network.allow" => self.allow(call).await,
            "network.disconnect" => self.disconnect(call).await,
            action => {
                let texts = synordel_action_kit::Texts::new(call.locale);
                Err(Failure::failed(texts.problem_unknown(action)))
            }
        }
    }

    async fn control(&self, texts: &crate::Texts) -> Result<network_control::Client, Failure> {
        let control = self.control.client().await;
        control.map_err(|_| Failure::failed(texts.network_unreachable()))
    }

    async fn show(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let failed = || Failure::failed(texts.network_show_failed());
        // A monitor that is open turns to the page, a new one starts on it.
        let _ = self.control(&texts).await?.show().await;
        let components = self.components.client().await.map_err(|_| failed())?;
        let page = [Property {
            name: "page".into(),
            value: Value::Text("network".into()),
        }];
        match components.launch(MONITOR, None, &page).await {
            Ok(_) | Err(CallError::Service(ComponentError::AlreadyRunning)) => {
                Ok(Done::new(texts.network_show_done()))
            }
            Err(_) => Err(failed()),
        }
    }

    /// Whether the access of `component` is taken away now; `Err` if it has
    /// no network grant at all.
    async fn blocked(&self, call: &Call, component: &str) -> Result<bool, Failure> {
        let texts = call.texts();
        let unreachable = || Failure::failed(texts.network_unreachable());
        let activity = self.activity.client().await.map_err(|_| unreachable())?;
        let all = activity.usage().await.map_err(|_| unreachable())?;
        let found = all.into_iter().find(|usage| usage.component == component);
        found
            .map(|usage| usage.blocked)
            .ok_or_else(|| Failure::arguments(texts.network_no_access()))
    }

    async fn set_blocked(
        &self,
        texts: &crate::Texts,
        component: &str,
        blocked: bool,
    ) -> Result<(), Failure> {
        let control = self.control(texts).await?;
        match control.set_blocked(component, blocked).await {
            Ok(()) => Ok(()),
            Err(CallError::Service(ControlError::Storage)) => {
                Err(Failure::failed(match blocked {
                    true => texts.network_block_unsaved(),
                    false => texts.network_allow_unsaved(),
                }))
            }
            Err(CallError::Service(ControlError::Unknown)) => {
                Err(Failure::arguments(texts.network_no_access()))
            }
            Err(_) => Err(Failure::failed(texts.network_unreachable())),
        }
    }

    async fn block(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let id = call.arguments.text("component").unwrap_or("");
        let name = call.quote(&self.label(call, id).await);
        if self.blocked(call, id).await? {
            return Ok(Done::new(texts.network_block_same(&name)));
        }
        self.set_blocked(&texts, id, true).await?;
        Ok(Done {
            // Only the user's own block is taken back: an agent's undo must
            // not lift one that the user has confirmed in the meantime.
            undo: (call.origin == Origin::User).then(|| Undo::Unblock(id.into())),
            ..Done::new(texts.network_block_done(&name))
        })
    }

    async fn allow(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let id = call.arguments.text("component").unwrap_or("");
        let name = call.quote(&self.label(call, id).await);
        if !self.blocked(call, id).await? {
            return Ok(Done::new(texts.network_allow_same(&name)));
        }
        self.set_blocked(&texts, id, false).await?;
        Ok(Done::new(texts.network_allow_done(&name)))
    }

    /// Takes a block back.
    pub async fn unblock(&self, texts: &crate::Texts, component: &str) -> Result<(), Obstacle> {
        let done = self.set_blocked(texts, component, false).await;
        done.map_err(Obstacle::passing)
    }

    /// The name of a component for people, its id if that is not known.
    async fn label(&self, call: &Call, id: &str) -> String {
        let all = async {
            let components = self.components.client().await.ok()?;
            let _ = components.set_locale(call.locale.language.code());
            components.list().await.ok()
        };
        let all: Vec<_> = all.await.unwrap_or_default();
        let found = all.into_iter().find(|info| info.id == id);
        found.map_or_else(|| id.into(), |info| info.label)
    }

    async fn disconnect(&self, call: &Call) -> Result<Done, Failure> {
        let texts = call.texts();
        let gone = || Failure::failed(texts.network_disconnect_gone());
        let id = match call.arguments.get("connection") {
            Some(Value::Int(id)) => u64::try_from(*id).map_err(|_| gone())?,
            _ => return Err(gone()),
        };
        match self.control(&texts).await?.end(id).await {
            Ok(()) => Ok(Done::new(texts.network_disconnect_done())),
            Err(CallError::Service(_)) => Err(gone()),
            Err(_) => Err(Failure::failed(texts.network_unreachable())),
        }
    }
}
