//! USB host controller after xHCI 1.2 with the input devices behind it:
//! keyboards, mice, tablets. They describe their reports themselves, so
//! nothing here knows a model.
//!
//! | Module | Content |
//! |---|---|
//! | `registers`, `memory` | registers, structures and rings in shared memory |
//! | `controller` | start, commands, events, root ports |
//! | `device` | address and configuration of a device, its transfers |
//! | `usb`, `hid` | descriptors; reports to events. No hardware, host tests |
//! | `sink` | line to the compositor |
//!
//! Every root port has a task that waits for a device, runs it and cleans up
//! when it was unplugged. Hubs are not supported.
#![no_std]

extern crate alloc;

mod controller;
mod device;
pub mod hid;
mod memory;
mod registers;
mod sink;
pub mod usb;

use alloc::boxed::Box;
use alloc::rc::Rc;

use synordel_contracts::pci::PciFunction;
use synordel_rt::exec::{self, Either, TaskSet};
use synordel_rt::sync::Notify;
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Mapping, Startup, error, info, warn};

use controller::Controller;
use device::{Device, End};
use sink::Output;

pub use registers::RegisterFile;

/// Why something cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// A plug that has just made contact may lose it again.
const DEBOUNCE: Duration = Duration::from_millis(100);
/// Attempts with a device that does not behave.
const ATTEMPTS: u32 = 4;
/// After this time a device counts as one that has worked.
const WORKED: Duration = Duration::from_secs(5);

/// Drives one controller. Returns when it is to finish or the controller has
/// failed; the component manager starts it again then.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    run_with(startup, |mapping| Box::new(mapping)).await
}

/// Like [`run`], with other registers in the place of those of the device.
pub async fn run_with(
    startup: Startup,
    open: impl FnOnce(Mapping) -> Box<dyn RegisterFile>,
) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("the grant `device` is missing"))?;
    let controller = Controller::start(function, open)
        .await
        .inspect_err(|failure| error!("{}", failure.0))?;
    info!("{} ports", controller.registers.ports);
    let output = Rc::new(Output::default());
    exec::spawn(output.clone().connect(startup.clone()));
    startup.ready();

    let mut ports = TaskSet::new();
    let changed = Rc::new(Notify::new());
    for number in 1..=controller.registers.ports {
        ports.push(serve_port(
            controller.clone(),
            number,
            output.clone(),
            changed.clone(),
        ));
    }
    let distribute = async {
        loop {
            controller.port_changed.notified().await;
            if controller.has_failed() {
                return;
            }
            controller.confirm_changes();
            changed.notify_all();
        }
    };
    let end = exec::select(
        startup.terminating(),
        exec::select(distribute, async {
            while ports.next().await.is_some() {}
            core::future::pending::<()>().await
        }),
    )
    .await;
    controller.stop();
    match end {
        Either::First(()) => Ok(()),
        Either::Second(_) => Err(Failure("the controller has failed")),
    }
}

/// Everything that is plugged into one port, one after the other.
async fn serve_port(
    controller: Rc<Controller>,
    number: u8,
    output: Rc<Output>,
    changed: Rc<Notify>,
) {
    let connected = |wanted: bool| {
        let (controller, changed) = (controller.clone(), changed.clone());
        async move {
            loop {
                let change = changed.notified();
                if controller.is_connected(number) == wanted {
                    return;
                }
                change.await;
            }
        }
    };
    'plugs: loop {
        connected(true).await;
        let mut attempt = 0;
        // Until it is unplugged. A device that was replaced quickly has lost
        // its address, so its transfers fail and it is opened again.
        while controller.is_connected(number) {
            attempt += 1;
            if attempt > 1 {
                sleep(DEBOUNCE).await;
            }
            let device = match Device::open(&controller, number).await {
                Ok(device) => device,
                Err(failure) => {
                    if attempt >= ATTEMPTS {
                        if controller.is_connected(number) {
                            warn!("port {number}: {}", failure.0);
                        }
                        break;
                    }
                    continue;
                }
            };
            let start = Instant::now();
            let result = exec::select(device.run(number, &output), connected(false)).await;
            device.close().await;
            if start.elapsed() > WORKED {
                attempt = 0;
            }
            match result {
                Either::First(Ok(End::Useless)) => break,
                // It may have been replaced by another one.
                Either::First(Ok(End::Silent)) if attempt < ATTEMPTS => {}
                Either::First(Err(_)) if attempt < ATTEMPTS => {}
                Either::First(result) => {
                    let reason = result.err().map_or("the device has stopped", |f| f.0);
                    warn!("port {number}: {reason}");
                    break;
                }
                Either::Second(()) => {
                    info!("port {number}: unplugged");
                    // The next one may be there already.
                    continue 'plugs;
                }
            }
        }
        connected(false).await;
    }
}
