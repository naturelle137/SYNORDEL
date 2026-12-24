//! The contracts `PciBus` and `PciFunction`.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;

use synordel_contracts::pci::{
    PciAddress, PciBus, PciError, PciFunction, PciInfo, pci_bus, pci_function,
};
use synordel_contracts::{ClientEnd, Connection, pair};
use synordel_rt::sync::Notify;
use synordel_rt::{Interrupt, Memory, Startup, exec, info, warn};

use crate::function::{Loan, Space};
use crate::machine::Machine;
use crate::registers::class;
use crate::scan::{Found, scan};

enum Owner {
    Nobody,
    Driver(Connection<PciFunction>),
    /// The driver is gone, the device is being stopped.
    Returning,
}

struct Slot {
    found: Found,
    owner: RefCell<Owner>,
    changed: Notify,
    /// Was at work when this service started: it may still have addresses from
    /// the firmware or from a driver of an earlier start.
    used_before: Cell<bool>,
    /// Memory of an earlier owner that the device may still know, see
    /// [`Loan::end`].
    suspect: RefCell<Vec<Memory>>,
}

struct Bus {
    machine: Rc<dyn Machine>,
    slots: Vec<Rc<Slot>>,
}

/// Address, vendor, device and class of functions. Several share a line of the
/// log, because every line costs time on the serial port.
struct Listed<'a>(&'a [Found]);

impl fmt::Display for Listed<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, found) in self.0.iter().enumerate() {
            let (info, at) = (&found.info, found.info.address);
            let separator = if index > 0 { ", " } else { "" };
            write!(
                f,
                "{separator}{:02x}:{:02x}.{} {:04x}:{:04x} {:02x}.{:02x}.{:02x}",
                at.bus,
                at.device,
                at.function,
                info.vendor,
                info.device,
                info.class,
                info.subclass,
                info.interface
            )?;
        }
        Ok(())
    }
}

/// Provides `synordel.device.PciBus`.
pub async fn run(startup: Startup, machine: impl Machine + 'static) {
    let machine: Rc<dyn Machine> = Rc::new(machine);
    let found = scan(&*machine);
    for functions in found.chunks(4) {
        info!("{}", Listed(functions));
    }
    let slot = |found: Found| {
        let space = Space::new(&machine, found.info.address);
        let used_before = found.usable && space.is_bus_master();
        // The picture has to stay.
        if found.usable && found.info.class != class::DISPLAY {
            space.quiet();
        }
        Rc::new(Slot {
            found,
            owner: RefCell::new(Owner::Nobody),
            changed: Notify::new(),
            used_before: Cell::new(used_before),
            suspect: RefCell::default(),
        })
    };
    let bus = Rc::new(Bus {
        machine: machine.clone(),
        slots: found.into_iter().map(slot).collect(),
    });
    startup
        .serve_clients(|client| pci_bus::serve(client.into_end::<PciBus>(), bus.clone()))
        .await;
    // Nothing may write to memory while the machine restarts.
    for slot in &bus.slots {
        if !matches!(*slot.owner.borrow(), Owner::Nobody) {
            Space::new(&machine, slot.found.info.address).quiet();
        }
    }
}

impl pci_bus::Server for Bus {
    async fn functions(&self, _: &pci_bus::Context) -> Vec<PciInfo> {
        self.slots.iter().map(|slot| slot.found.info).collect()
    }

    async fn open(
        &self,
        _: &pci_bus::Context,
        address: PciAddress,
    ) -> Result<ClientEnd<PciFunction>, PciError> {
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.found.usable && slot.found.info.address == address)
            .ok_or(PciError::NoSuchFunction)?;
        loop {
            match &*slot.owner.borrow() {
                Owner::Nobody => break,
                Owner::Driver(connection) if !connection.is_closed() => {
                    return Err(PciError::InUse);
                }
                // The end of the last owner is on its way.
                Owner::Driver(_) | Owner::Returning => {}
            }
            slot.changed.notified().await;
        }
        let (client, server) = pair::<PciFunction>().map_err(|_| PciError::NoMemory)?;
        let connection: Connection<PciFunction> = server.into();
        slot.owner.replace(Owner::Driver(connection.clone()));
        if slot.used_before.take() {
            let space = Space::new(&self.machine, address);
            space.quiet();
            // Without such a reset the driver has to do it, see the contract.
            space.reset().await;
        }
        let lent = Rc::new(Lent {
            slot: slot.clone(),
            loan: RefCell::new(Some(Loan::begin(&self.machine, address))),
        });
        exec::spawn(lent.serve(connection));
        Ok(client)
    }
}

/// The server for one driver.
struct Lent {
    slot: Rc<Slot>,
    /// `None` after the end of the connection.
    loan: RefCell<Option<Loan>>,
}

impl Lent {
    async fn serve(self: Rc<Self>, connection: Connection<PciFunction>) {
        if let Err(error) = pci_function::serve(connection, self.clone()).await {
            warn!("connection of a driver ended: {error}");
        }
        self.slot.owner.replace(Owner::Returning);
        if let Some(loan) = self.loan.take() {
            let suspect = loan.end().await;
            self.slot.suspect.borrow_mut().extend(suspect);
        }
        self.slot.owner.replace(Owner::Nobody);
        self.slot.changed.notify_all();
    }

    fn with<T>(
        &self,
        request: impl FnOnce(&mut Loan) -> Result<T, PciError>,
    ) -> Result<T, PciError> {
        match &mut *self.loan.borrow_mut() {
            Some(loan) => request(loan),
            None => Err(PciError::Device),
        }
    }
}

impl pci_function::Server for Lent {
    async fn info(&self, _: &pci_function::Context) -> PciInfo {
        self.slot.found.info
    }

    async fn map_bar(
        &self,
        _: &pci_function::Context,
        index: u8,
    ) -> Result<pci_function::MapBarResult, PciError> {
        self.with(|loan| loan.map_bar(index))
    }

    async fn enable_bus_mastering(&self, _: &pci_function::Context) -> Result<(), PciError> {
        self.with(|loan| {
            // The driver has reset the device before, as the contract says.
            self.slot.suspect.borrow_mut().clear();
            loan.enable_bus_mastering();
            Ok(())
        })
    }

    async fn interrupts(
        &self,
        _: &pci_function::Context,
        count: u32,
    ) -> Result<Vec<Interrupt>, PciError> {
        self.with(|loan| loan.interrupts(count))
    }

    async fn allocate_dma(
        &self,
        _: &pci_function::Context,
        size: u64,
    ) -> Result<pci_function::AllocateDmaResult, PciError> {
        self.with(|loan| loan.allocate_dma(size))
    }

    async fn read_config(
        &self,
        _: &pci_function::Context,
        offset: u16,
        width: u8,
    ) -> Result<u32, PciError> {
        self.with(|loan| loan.read_config(offset, width))
    }
}
