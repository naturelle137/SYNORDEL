//! Object store service: the engine of `lib/store` on a disk, for the whole
//! system. Contract: `contracts/storage.sidl`.
//!
//! | Module | Content |
//! |---|---|
//! | `gpt` | finds the partition |
//! | `disk` | block device of the engine over the driver, across its restarts |
//! | `medium` | which disk, formatting of an empty partition, store in memory |
//! | `vault` | the mounted store, events, mounting again, tidying up |
//! | `service` | the contracts |
//! | `welcome` | the objects of a new store |
//! | `convert` | types of the contract and of the engine |
//!
//! Whoever is connected to `ObjectStore` sees and changes everything; the
//! manifest decides who that is. Applications get a `DataObject` for a single
//! object.
#![no_std]

extern crate alloc;

mod convert;
mod disk;
mod gpt;
mod medium;
mod service;
mod vault;
mod welcome;

use synordel_contracts::Connection;
use synordel_contracts::common::Value;
use synordel_contracts::storage::ObjectStore;
use synordel_rt::exec::{Either, select};
use synordel_rt::time::{Duration, timeout};
use synordel_rt::{Startup, info};

use vault::Vault;

/// Grant that leads to the driver of each disk.
const DISK: &str = "disk";
/// The component manager gives two seconds for the end.
const LAST_FLUSH: Duration = Duration::from_millis(1500);

/// Provides `synordel.storage.ObjectStore`.
pub async fn run(startup: Startup) {
    let mounted = medium::open(&startup, DISK).await;
    let english = matches!(startup.argument("locale"), Some(Value::Text(l)) if l.starts_with("en"));
    welcome::prepare(&mounted.store, english).await;
    let stats = mounted.store.stats();
    info!(
        "store {:?}: generation {}, {} objects, {} of {} MiB used",
        mounted.medium.place,
        stats.generation,
        stats.objects,
        stats.used >> 20,
        stats.capacity >> 20,
    );
    let vault = Vault::new(mounted);
    let serve = startup.serve_clients(|client| {
        let component = client.component.clone();
        let connection: Connection<ObjectStore> = client.into_end::<ObjectStore>().into();
        service::serve_store(vault.clone(), component, connection)
    });
    match select(serve, vault.maintain()).await {
        Either::First(()) => {}
        Either::Second(never) => match never {},
    }
    // Late, but better than nothing if this takes too long: what clients were
    // told is durable already.
    let _ = timeout(LAST_FLUSH, vault.finish()).await;
}
