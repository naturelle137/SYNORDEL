//! `test-greedy`: a client of the store that never stops asking. It opens
//! transactions and fills them, opens objects and gives nothing back; see
//! `tests/system/greedy.steps`.

use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectStore, Query, StoreError, transaction};
use synordel_rt::time::sleep;
use synordel_rt::{Startup, info};

use crate::{Outcome, check, text};

/// Far more than a component may have of anything.
const ENOUGH: usize = 2000;
const DENIED: CallError<StoreError> = CallError::Service(StoreError::Denied);

async fn open(store: &object_store::Client) -> Result<transaction::Client, CallError<StoreError>> {
    let changes = store.begin(Origin::Application, "greedy", "").await?;
    Ok(changes.into_client())
}

/// Returns the transactions and the object capabilities, which stay open.
async fn take(store: &object_store::Client) -> Outcome {
    let property = Property {
        name: "data".into(),
        value: Value::Bytes(vec![7; 40_000]),
    };
    // Each one as full as it gets, until all together are.
    let mut held = Vec::new();
    let mut changes_made = 0;
    'fill: loop {
        check!(held.len() < ENOUGH, "no limit on pending changes");
        let changes = open(store).await.map_err(text)?;
        loop {
            match changes.set_property(ObjectId::default(), &property).await {
                Ok(()) => changes_made += 1,
                Err(CallError::Service(StoreError::Invalid)) => break,
                Err(error) if error == DENIED => break 'fill held.push(changes),
                Err(error) => return Err(text(error)),
            }
            check!(changes_made < ENOUGH, "no limit on pending changes");
        }
        held.push(changes);
    }
    loop {
        match open(store).await {
            Ok(changes) => held.push(changes),
            Err(error) if error == DENIED => break,
            Err(error) => return Err(text(error)),
        }
        check!(held.len() < ENOUGH, "no limit on transactions");
    }
    let any = Query {
        limit: 1,
        ..Query::default()
    };
    let object = store.query(&any).await.map_err(text)?;
    let object = object.first().ok_or("an empty store")?.id;
    let mut objects = Vec::new();
    let access = Access {
        read: true,
        write: false,
        delegate: false,
    };
    loop {
        match store.open(object, access, "greedy").await {
            Ok(opened) => objects.push(opened),
            Err(error) if error == DENIED => break,
            Err(error) => return Err(text(error)),
        }
        check!(objects.len() < ENOUGH, "no limit on open objects");
    }
    info!(
        "greedy: refused at {} transactions with {changes_made} changes and {} open objects",
        held.len(),
        objects.len()
    );
    // It goes on for ever, and keeps what it has.
    loop {
        sleep(Duration::from_millis(100)).await;
        check!(open(store).await.map(drop) == Err(DENIED), "not refused");
    }
}

pub async fn run(startup: &Startup) {
    let store = startup.connect::<ObjectStore>("objects").await;
    let result = match store {
        Ok(store) => take(&store).await,
        Err(error) => Err(text(error)),
    };
    if let Err(reason) = result {
        info!("greedy: FAILED {reason}");
    }
}
