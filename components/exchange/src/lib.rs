//! The folder that the host shares with the machine (`contracts/exchange.sidl`),
//! reached through `virtio-9p` with 9P2000.L.
//!
//! | Module | Content |
//! |---|---|
//! | `p9` | the messages of the protocol, over any [`Wire`] |
//! | `folder` | listing and reading, names and limits |
//! | `write` | writing beside, then giving names |
//! | `device` | the virtio queue as a [`Wire`] |
//! | `service` | the contract |
//!
//! Everything from the host is data of another domain: a reply that does not
//! make sense fails its request, and no path leads out of the folder: names are
//! walked one at a time, symbolic links and special files are never opened.
#![no_std]

extern crate alloc;

mod device;
mod folder;
mod p9;
mod service;
mod write;

use alloc::rc::Rc;

use synordel_contracts::pci::PciFunction;
use synordel_rt::{Startup, error};

pub use folder::{Folder, MAX_DEPTH, MAX_FILES, is_plain_name};
pub use p9::Wire;
pub use write::{MAX_STAGED, PART};

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// Grants: `device`.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("no device"))?;
    let wire = device::VirtioWire::open(function).await.map_err(|why| {
        error!("the folder cannot be used: {why}");
        Failure(why.0)
    })?;
    let folder = Folder::attach(wire).await.map_err(|_| {
        error!("the host does not answer");
        Failure("the host does not answer")
    })?;
    let folder = Rc::new(synordel_rt::sync::Mutex::new(folder));
    startup
        .serve_clients(|client| service::serve(folder.clone(), client))
        .await;
    Ok(())
}
