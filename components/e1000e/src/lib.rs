//! Driver for Intel 82574 and 82583 adapters (`e1000e`), one instance for each
//! function of class 2/0/0. It provides `contracts/network.sidl`'s `Nic`;
//! what is in the frames is none of its business.
//!
//! | Module | Content |
//! |---|---|
//! | `registers` | registers and descriptors as the datasheet has them |
//! | `adapter` | reset, rings, frames |
//!
//! The adapter is off until the client switches it on, and off again as soon
//! as the client is gone. A device of another make is left alone: the driver
//! stays, and `info` says `Unsupported`.
#![no_std]

extern crate alloc;

mod adapter;
mod registers;

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::network::Nic;
use synordel_contracts::network::nic::{self, Info, NicError};
use synordel_contracts::pci::{PciFunction, PciInfo};
use synordel_contracts::{Connection, ServeError};
use synordel_rt::exec::{Either, select};
use synordel_rt::{Interrupt, Startup, error, info, warn};

use adapter::Adapter;
pub use adapter::MTU;

/// Why the driver cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// 82574L, 82574LA and 82583V.
const SUPPORTED: [u16; 3] = [0x10d3, 0x10f6, 0x150c];
const INTEL: u16 = 0x8086;

pub fn is_supported(function: &PciInfo) -> bool {
    function.vendor == INTEL && SUPPORTED.contains(&function.device)
}

/// The client events go to.
type Events = Rc<RefCell<Option<(u64, nic::EventSender)>>>;

struct Service {
    adapter: Option<Rc<Adapter>>,
}

impl nic::Server for Service {
    async fn info(&self, _: &nic::Context) -> Result<Info, NicError> {
        let adapter = self.adapter.as_ref().ok_or(NicError::Unsupported)?;
        Ok(adapter.info())
    }

    async fn set_enabled(&self, _: &nic::Context, enabled: bool) -> Result<(), NicError> {
        let adapter = self.adapter.as_ref().ok_or(NicError::Unsupported)?;
        adapter.set_enabled(enabled);
        Ok(())
    }

    async fn send(&self, _: &nic::Context, frame: Vec<u8>) -> Result<(), NicError> {
        let adapter = self.adapter.as_ref().ok_or(NicError::Unsupported)?;
        adapter.send(&frame)
    }
}

/// Serves one client; the adapter goes off with it.
async fn serve_client(
    connection: Connection<Nic>,
    adapter: Option<Rc<Adapter>>,
    events: Events,
    number: u64,
) -> Result<(), ServeError> {
    events.replace(Some((number, connection.events())));
    let service = Service {
        adapter: adapter.clone(),
    };
    let result = nic::serve(connection, service).await;
    // A newer client may have taken over.
    let mine = events
        .borrow()
        .as_ref()
        .is_some_and(|(of, _)| *of == number);
    if mine {
        events.take();
        if let Some(adapter) = &adapter {
            adapter.set_enabled(false);
        }
    }
    result
}

/// Passes on what arrives, until the bus service takes the device back.
async fn receive(adapter: &Adapter, interrupt: Interrupt, events: &Events) -> Failure {
    let mut link = adapter.link();
    let mut buffer = Adapter::buffer();
    loop {
        if interrupt.wait().await.is_err() || interrupt.ack().is_err() {
            return Failure("the interrupt is gone");
        }
        // Acknowledged first: what comes from now on raises it again.
        adapter.take_causes();
        let events = events.borrow();
        let Some((_, events)) = events.as_ref() else {
            continue;
        };
        if adapter.link() != link {
            link = adapter.link();
            info!("link {}", if link { "up" } else { "down" });
            // A client that does not listen has its own trouble.
            let _ = events.link(link);
        }
        while let Some(frame) = adapter.receive(&mut buffer) {
            if events.received(frame).is_err() {
                // It does not keep up; the network loses frames anyway.
                break;
            }
        }
    }
}

/// Runs the driver until it has to finish or its device is lost.
pub async fn run(startup: Startup) -> Result<(), Failure> {
    let function = startup
        .take_client::<PciFunction>("device")
        .map_err(|_| Failure("no device"))?;
    let found = function
        .info()
        .await
        .map_err(|_| Failure("the device cannot be read"))?;
    let (adapter, interrupt) = match is_supported(&found) {
        true => {
            let (adapter, interrupt) = Adapter::start(&function)
                .await
                .inspect_err(|failure| error!("the adapter cannot be used: {}", failure.0))?;
            let mac = adapter.info().mac;
            info!(
                "adapter {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
            );
            (Some(Rc::new(adapter)), Some(interrupt))
        }
        false => {
            warn!(
                "no driver for the network adapter {:04x}:{:04x}",
                found.vendor, found.device
            );
            (None, None)
        }
    };
    let events = Events::default();
    let number = Cell::new(0);
    let serve = startup.serve_clients(|client| {
        number.set(number.get() + 1);
        serve_client(
            client.into_end::<Nic>().into(),
            adapter.clone(),
            events.clone(),
            number.get(),
        )
    });
    let listen = async {
        match (&adapter, interrupt) {
            (Some(adapter), Some(interrupt)) => receive(adapter, interrupt, &events).await,
            _ => core::future::pending().await,
        }
    };
    match select(serve, listen).await {
        Either::First(()) => {
            if let Some(adapter) = &adapter {
                adapter.set_enabled(false);
            }
            Ok(())
        }
        Either::Second(failure) => {
            error!("the adapter is lost: {}", failure.0);
            Err(failure)
        }
    }
}
