//! `synordel.system.Components`: the state of the system for the desktop, and
//! the actions on it.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use synordel_contracts::common::{ObjectId, Property};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{
    self, ComponentError, Context, Info, Server, System,
};
use synordel_contracts::{Connection, ServeError};
use synordel_rt::Channel;

use crate::manager::Manager;

/// One client.
pub struct Control {
    manager: Rc<Manager>,
    german: Cell<bool>,
}

impl Control {
    pub fn new(manager: Rc<Manager>, german: bool) -> Self {
        Control {
            manager,
            german: Cell::new(german),
        }
    }

    pub async fn serve(self, channel: Channel) -> Result<(), ServeError> {
        let connection: Connection<Components> = channel.into();
        self.manager.watchers.add(connection.events());
        components::serve(connection, self).await
    }
}

impl Server for Control {
    async fn list(&self, _: &Context) -> Vec<Info> {
        self.manager.describe(self.german.get())
    }

    async fn system(&self, _: &Context) -> System {
        self.manager.system()
    }

    async fn launch(
        &self,
        _: &Context,
        id: String,
        object: Option<ObjectId>,
        arguments: Vec<Property>,
    ) -> Result<u64, ComponentError> {
        self.manager.launch(&id, object, arguments).await
    }

    async fn document(&self, _: &Context, id: String, instance: u64) -> Option<ObjectId> {
        self.manager.document(&id, instance)
    }

    async fn restart(&self, _: &Context, id: String) -> Result<(), ComponentError> {
        self.manager.restart(&id).await
    }

    async fn terminate(&self, _: &Context, id: String) -> Result<(), ComponentError> {
        self.manager.terminate(&id).await
    }

    async fn log(&self, _: &Context, lines: u32) -> Vec<String> {
        self.manager.log(lines)
    }

    async fn shutdown(&self, _: &Context, reboot: bool) -> Result<(), ComponentError> {
        self.manager.shut_down(reboot)
    }

    async fn set_locale(&self, _: &Context, locale: String) {
        self.german.set(!locale.starts_with("en"));
    }
}
