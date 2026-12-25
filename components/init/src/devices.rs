//! Drivers: every PCI function that matches a driver of the manifest gets an
//! instance of it.

use alloc::format;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};

use synordel_contracts::components::components::State;
use synordel_contracts::manifest::PciMatch;
use synordel_contracts::pci::{PciAddress, PciBus, PciError, PciInfo, pci_bus};
use synordel_contracts::startup::host::HostError;
use synordel_contracts::{CallError, Contract};
use synordel_rt::{Handle, error, info};

use crate::detach;
use crate::instance::{Component, Goal, Purpose};
use crate::manager::Manager;
use crate::platform::StartError;

#[derive(Default)]
pub struct Devices {
    watched: Cell<bool>,
    bus: RefCell<Option<pci_bus::Client>>,
}

fn matches(spec: &PciMatch, function: &PciInfo) -> bool {
    match spec.vendor {
        Some(vendor) => vendor == function.vendor && spec.devices.contains(&function.device),
        None => {
            (spec.class, spec.subclass, spec.interface)
                == (function.class, function.subclass, function.interface)
        }
    }
}

impl Manager {
    /// Looks for devices, once now and again whenever the bus service has
    /// restarted.
    pub(crate) fn watch_devices(self: &Rc<Self>) {
        if self.devices.watched.replace(true) {
            return;
        }
        let manager = self.clone();
        detach(async move {
            while !manager.is_shutting_down() {
                manager.use_bus().await;
            }
        });
    }

    fn drivers(&self) -> impl Iterator<Item = &Rc<Component>> {
        self.components().iter().filter(|c| c.is_driver())
    }

    /// Goes on without the devices that are not known.
    fn finish_search(&self) {
        for driver in self.drivers() {
            driver.devices_known.set(true);
            self.announce(driver);
        }
    }

    /// Works with one start of the bus service until it ends.
    async fn use_bus(self: &Rc<Self>) {
        let bus = match self.provider_of(PciBus::NAME) {
            Some(provider) => {
                self.connect(self.as_client(), provider, None, PciBus::NAME)
                    .await
            }
            None => Err(HostError::Unavailable),
        };
        let Ok(bus) = bus else {
            error!("there is no bus service, devices do not work");
            self.finish_search();
            // Somebody may restart it.
            let available = || {
                self.provider_of(PciBus::NAME)
                    .is_some_and(|provider| provider.state() != State::Failed)
            };
            while !available() && !self.is_shutting_down() {
                self.changed.notified().await;
            }
            return;
        };
        let bus = pci_bus::Client::from_channel(bus);
        let functions = match bus.functions().await {
            Ok(functions) => functions,
            // The next round waits for the restart.
            Err(_) => return,
        };
        self.devices.bus.replace(Some(bus.clone()));
        self.end_lost_devices(&functions);
        for function in &functions {
            self.add_device(function);
        }
        info!("{} devices", functions.len());
        self.finish_search();
        bus.disconnected().await;
        self.devices.bus.take();
        self.changed.notify_all();
    }

    /// Ends the drivers of functions that a new bus service does not find any
    /// more.
    fn end_lost_devices(&self, functions: &[PciInfo]) {
        for instance in self.drivers().flat_map(|driver| driver.instances()) {
            let is_there = |f: &PciInfo| Purpose::Device(f.address) == instance.purpose;
            if instance.supervised.get() && !functions.iter().any(is_there) {
                instance.redirect(Goal::Stop);
                instance.kill();
            }
        }
    }

    fn add_device(self: &Rc<Self>, function: &PciInfo) {
        // One driver for each function: the first one in the manifest.
        let driver = self.drivers().find(|c| {
            c.spec
                .pci
                .as_ref()
                .is_some_and(|spec| matches(spec, function))
        });
        let Some(driver) = driver else {
            return;
        };
        let purpose = Purpose::Device(function.address);
        let known = driver
            .instances()
            .into_iter()
            .find(|instance| instance.purpose == purpose);
        match known {
            // The capability of the running process ended with the old bus
            // service. The new one has stopped the devices, so memory they
            // were writing to can be given back now.
            Some(instance) if instance.supervised.get() => {
                instance.redirect(Goal::Restart);
                instance.kill();
            }
            Some(_) => {}
            None => {
                let instance = self.add_instance(driver, purpose);
                if driver.wanted.get() {
                    self.supervise(&instance);
                }
            }
        }
    }

    /// The function for a driver that is being started.
    pub(crate) async fn open_device(&self, address: PciAddress) -> Result<Handle, StartError> {
        let bus = loop {
            if let Some(bus) = self.devices.bus.borrow().clone() {
                break bus;
            }
            let provider = self.provider_of(PciBus::NAME);
            if provider.is_none_or(|bus| bus.state() == State::Failed) {
                return Err(StartError::Temporary("there is no bus service".into()));
            }
            self.changed.notified().await;
        };
        match bus.open(address).await {
            Ok(function) => Ok(function.into()),
            Err(CallError::Service(PciError::NoSuchFunction)) => {
                Err(StartError::Permanent("the device is gone".into()))
            }
            Err(error) => Err(StartError::Temporary(format!(
                "the device cannot be opened: {error}"
            ))),
        }
    }
}
