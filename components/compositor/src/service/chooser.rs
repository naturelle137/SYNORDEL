//! `synordel.desktop.Chooser`.

use alloc::rc::Rc;
use alloc::string::String;

use synordel_contracts::common::{ObjectId, Rect, Size};
use synordel_contracts::compositor::chooser::{self as contract, ChooserError, Context};
use synordel_contracts::compositor::{Chooser, Surface};
use synordel_contracts::{ClientEnd, Connection, ServeError};

use super::Shared;
use crate::desktop::{Owner, from_contract};

struct Server {
    shared: Rc<Shared>,
    owner: Owner,
}

pub async fn serve(
    shared: Rc<Shared>,
    owner: Owner,
    connection: Connection<Chooser>,
) -> Result<(), ServeError> {
    contract::serve(connection, Server { shared, owner }).await
}

impl contract::Server for Server {
    async fn create(
        &self,
        _: &Context,
        component: String,
        instance: u64,
        anchor: Rect,
        size: Size,
    ) -> Result<ClientEnd<Surface>, ChooserError> {
        let owner = self.owner.clone();
        let anchor = from_contract(&anchor);
        self.shared
            .open(
                |desktop| {
                    let made = desktop.create_chooser(owner, &component, instance, anchor, size);
                    made.ok_or(ChooserError::NoWindow)
                },
                ChooserError::NoWindow,
            )
            .map(|(_, client)| client)
    }

    async fn focus_object(&self, _: &Context, object: ObjectId) -> bool {
        self.shared.change(|desktop| desktop.focus_object(object))
    }
}
