//! NVM Express driver, one instance for each controller. It provides
//! `contracts/block.sidl`; what is on the disk is none of its business.
//!
//! | Module | Content |
//! |---|---|
//! | `registers` | registers, commands and results as the specification has them |
//! | `identify` | what controller and namespace say about themselves |
//! | `queue` | one pair of submission and completion queue |
//! | `controller` | start, commands with time limits, reset after a fault |
//! | `buffers` | transfer memory shared with clients |
//! | `service` | the contract |
//!
//! Commands of all clients go to one queue of up to 255 entries at the same
//! time. A command that is not answered in time leads to a reset of the
//! controller, after which everything unanswered is sent again: reading,
//! writing and flushing the same blocks twice does no harm. If the controller
//! cannot be started again the driver ends and the component manager starts a
//! new one.
#![no_std]

extern crate alloc;

mod buffers;
mod controller;
mod identify;
mod queue;
mod registers;
mod service;

use alloc::rc::Rc;

use synordel_contracts::block::Block;
use synordel_contracts::pci::PciFunction;
use synordel_rt::exec::{Either, select};
use synordel_rt::time::Duration;
use synordel_rt::{Startup, error, info};

use controller::Controller;
pub use controller::{Failure, Limits};
use service::Clients;

/// Runs the driver until it has to finish or its controller is lost.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    run_with(startup, Limits::default()).await
}

/// Like [`run`], for tests with other time limits.
pub async fn run_with(startup: Startup, limits: Limits) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("no device"))?;
    let controller = Controller::start(function, limits)
        .await
        .inspect_err(|failure| error!("the disk cannot be used: {}", failure.0))?;
    let disk = controller.info();
    info!(
        "{} {}: {} blocks of {} bytes, {} commands at once",
        disk.model,
        disk.serial,
        disk.blocks,
        disk.block_size,
        controller.depth(),
    );
    let clients = Rc::<Clients>::default();
    let serve = startup.serve_clients(|client| {
        let connection = client.into_end::<Block>().into();
        service::serve(&controller, &clients, connection)
    });
    match select(serve, controller.supervise()).await {
        Either::First(()) => {
            controller.shut_down(Duration::from_millis(1500)).await;
            Ok(())
        }
        Either::Second(failure) => {
            error!("the disk is lost: {}", failure.0);
            Err(failure)
        }
    }
}
