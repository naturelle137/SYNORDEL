//! `NetworkActivity` for whoever looks, `NetworkControl` for the user's hand.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::network::{
    ControlError, OpenConnection, Usage, network_activity, network_control,
};

use crate::blocked;
use crate::core::Core;

pub struct Look(pub Rc<Core>);

impl network_activity::Server for Look {
    async fn usage(&self, _: &network_activity::Context) -> Vec<Usage> {
        self.0.usage()
    }

    async fn connections(&self, _: &network_activity::Context) -> Vec<OpenConnection> {
        self.0.activity.borrow().connections()
    }
}

pub struct Hand(pub Rc<Core>);

impl network_control::Server for Hand {
    async fn end(&self, _: &network_control::Context, id: u64) -> Result<(), ControlError> {
        match self.0.end(id) {
            true => Ok(()),
            false => Err(ControlError::Unknown),
        }
    }

    async fn set_blocked(
        &self,
        _: &network_control::Context,
        component: String,
        blocked: bool,
    ) -> Result<(), ControlError> {
        blocked::change(&self.0, &component, blocked).await
    }

    async fn show(&self, _: &network_control::Context) {
        self.0.shows.emit(|shows| shows.show_requested());
    }
}
