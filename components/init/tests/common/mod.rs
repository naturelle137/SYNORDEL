//! A machine for host tests: programs are async functions, "domains" are
//! tasks, the bus and the object store exist only in memory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use synordel_contracts::common::Property;
use synordel_contracts::components::components::System;
use synordel_contracts::example::counter::{
    self, CounterError, Info, Mode, Reading, ServerEnd, ShareResult,
};
use synordel_contracts::example::{Counter, CounterObserver};
use synordel_contracts::manifest::{
    ComponentSpec, GrantKind, GrantSpec, Manifest, PciMatch, Restart,
};
use synordel_contracts::pci::{
    PciAddress, PciBus, PciError, PciFunction, PciInfo, pci_bus, pci_function,
};
use synordel_contracts::startup;
use synordel_contracts::{ClientEnd, Connection, Contract, pair};
use synordel_idl::wire;
use synordel_init::Manager;
use synordel_init::platform::{End, Ended, Platform, Process, Resource, StartError, Usage};
use synordel_rt::exec::{self, spawn};
use synordel_rt::sync::Notify;
use synordel_rt::time::{sleep, timeout};
use synordel_rt::{Environment, Error, Interrupt, Memory, Startup};

type Running = Pin<Box<dyn Future<Output = i32>>>;
type Program = Rc<dyn Fn(Startup) -> Running>;
/// A program and the number of its starts.
type Installed = (Program, Rc<Cell<u32>>);

#[derive(Default)]
struct State {
    programs: RefCell<BTreeMap<String, Installed>>,
    functions: RefCell<Vec<PciInfo>>,
    running: Cell<usize>,
    failures: RefCell<Vec<String>>,
    off: Cell<bool>,
    boot_arguments: RefCell<Vec<(&'static str, i64)>>,
    changed: Notify,
}

#[derive(Clone, Default)]
pub struct Machine(Rc<State>);

impl Machine {
    pub fn new() -> Machine {
        Machine::default()
    }

    /// Installs the program of component `id`; counts its starts.
    pub fn program<F, R>(&self, id: &str, main: F) -> Rc<Cell<u32>>
    where
        F: Fn(Startup) -> R + 'static,
        R: Future<Output = i32> + 'static,
    {
        let starts = Rc::new(Cell::new(0));
        let program: Program = Rc::new(move |startup| Box::pin(main(startup)));
        self.0
            .programs
            .borrow_mut()
            .insert(format!("component/{id}"), (program, starts.clone()));
        starts
    }

    /// What the command line gives every component.
    pub fn boot_argument(&self, name: &'static str, value: i64) {
        self.0.boot_arguments.borrow_mut().push((name, value));
    }

    pub fn functions(&self, functions: Vec<PciInfo>) {
        self.0.functions.replace(functions);
    }

    pub fn start(&self, mut components: Vec<ComponentSpec>) -> Rc<Manager> {
        components.push(ComponentSpec {
            provides: vec![synordel_contracts::components::Components::NAME.into()],
            ..component("init")
        });
        let manifest = Manifest {
            version: "1".into(),
            commit: "abc".into(),
            components,
        };
        Manager::new(manifest, Box::new(self.clone()), true)
    }

    /// Components that ended with a panic code or another failure.
    pub fn failures(&self) -> Vec<String> {
        self.0.failures.borrow().clone()
    }

    pub fn running(&self) -> usize {
        self.0.running.get()
    }

    pub async fn wait_quiet(&self) {
        sleep(Duration::from_millis(50)).await;
    }

    pub async fn wait_power_off(&self) -> bool {
        let off = async {
            while !self.0.off.get() {
                self.0.changed.notified().await;
            }
        };
        timeout(Duration::from_secs(60), off).await.is_ok()
    }

    /// Program of the bus service over the functions of this machine.
    pub fn bus_service(&self) -> impl Fn(Startup) -> Running + use<> {
        let machine = self.clone();
        move |startup| {
            let bus = Bus {
                functions: machine.0.functions.borrow().clone(),
            };
            Box::pin(async move {
                let bus = Rc::new(bus);
                startup
                    .serve_clients(|client| {
                        pci_bus::serve(client.into_end::<PciBus>(), bus.clone())
                    })
                    .await;
                0
            })
        }
    }
}

impl Platform for Machine {
    fn start(
        &self,
        spec: &ComponentSpec,
        name: &str,
        startup: startup::Startup,
    ) -> Result<Box<dyn Process>, StartError> {
        let missing = || StartError::Permanent(format!("no program {}", spec.program));
        let (program, starts) = self
            .0
            .programs
            .borrow()
            .get(&spec.program)
            .cloned()
            .ok_or_else(missing)?;
        starts.set(starts.get() + 1);
        // Through bytes, as on the real system.
        let message =
            wire::encode_message(startup).map_err(|e| StartError::Permanent(e.to_string()))?;
        let process = Rc::new(ProcessState {
            end: Cell::new(None),
            changed: Notify::new(),
            machine: self.clone(),
            name: name.into(),
        });
        self.0.running.set(self.0.running.get() + 1);
        let state = process.clone();
        let task = spawn(async move {
            let startup = Startup::from_message(message).expect("startup message");
            let code = program(startup).await;
            state.finish(End::Exited(code));
        });
        Ok(Box::new(Task { process, task }))
    }

    fn resource(&self, grant: &GrantSpec) -> Result<Resource, StartError> {
        match grant.kind {
            GrantKind::Authority => Ok(Resource {
                capability: Some(synordel_rt::Handle::from_raw(
                    synordel_rt::raw::host::create_authority(grant.mask),
                )),
                facts: Vec::new(),
            }),
            _ => Err(StartError::Permanent("not in this machine".into())),
        }
    }

    fn boot_arguments(&self) -> Vec<(&'static str, i64)> {
        self.0.boot_arguments.borrow().clone()
    }

    fn system(&self) -> Result<System, Error> {
        Ok(System::default())
    }

    fn own_usage(&self) -> Usage {
        Usage::default()
    }

    fn read_log(&self, _: &mut [u8], _: &mut u64) -> Result<usize, Error> {
        Ok(0)
    }

    fn power(&self, _: bool) -> Result<(), Error> {
        self.0.off.set(true);
        self.0.changed.notify_all();
        Ok(())
    }
}

struct ProcessState {
    end: Cell<Option<End>>,
    changed: Notify,
    machine: Machine,
    name: String,
}

impl ProcessState {
    fn finish(&self, end: End) {
        if self.end.get().is_some() {
            return;
        }
        self.end.set(Some(end));
        let machine = &self.machine.0;
        machine.running.set(machine.running.get() - 1);
        if let End::Exited(code) = end
            && code != 0
        {
            machine
                .failures
                .borrow_mut()
                .push(format!("{} {code}", self.name));
        }
        self.changed.notify_all();
    }
}

struct Task {
    process: Rc<ProcessState>,
    task: exec::JoinHandle<()>,
}

impl Process for Task {
    fn ended(&self) -> Ended<'_> {
        Box::pin(async {
            loop {
                if let Some(end) = self.process.end.get() {
                    return end;
                }
                self.process.changed.notified().await;
            }
        })
    }

    fn is_running(&self) -> bool {
        self.process.end.get().is_none()
    }

    fn kill(&self) {
        self.task.cancel();
        self.process.finish(End::Killed);
    }

    fn usage(&self) -> Usage {
        Usage {
            memory: 4096,
            cpu_ns: 1,
        }
    }
}

// ---- manifest -----------------------------------------------------------------

pub fn component(id: &str) -> ComponentSpec {
    ComponentSpec {
        id: id.into(),
        program: format!("component/{id}"),
        label_de: format!("{id} de"),
        label_en: format!("{id} en"),
        restart: Restart::Never,
        ..ComponentSpec::default()
    }
}

pub fn driver(id: &str, class: u8) -> ComponentSpec {
    ComponentSpec {
        provides: vec![Counter::NAME.into()],
        restart: Restart::Always,
        pci: Some(PciMatch {
            class,
            subclass: 0,
            interface: 0,
            vendor: None,
            devices: Vec::new(),
        }),
        grants: vec![GrantSpec {
            name: "device".into(),
            kind: GrantKind::Device,
            ..GrantSpec::default()
        }],
        ..component(id)
    }
}

pub fn service_grant<C: Contract>(name: &str, provider: &str) -> GrantSpec {
    GrantSpec {
        name: name.into(),
        kind: GrantKind::Service,
        provider: provider.into(),
        contract: C::NAME.into(),
        ..GrantSpec::default()
    }
}

pub async fn wait_until(mut condition: impl AsyncFnMut() -> bool) {
    let waiting = async {
        while !condition().await {
            sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(Duration::from_secs(60), waiting)
        .await
        .expect("condition within ten seconds");
}

// ---- services -----------------------------------------------------------------

struct Count(Cell<u64>);

impl counter::Server for Count {
    async fn info(&self, _: &counter::Context) -> Info {
        Info::default()
    }
    async fn add(&self, _: &counter::Context, amount: u64) -> Result<u64, CounterError> {
        self.0.set(self.0.get() + amount);
        Ok(self.0.get())
    }
    async fn add_later(&self, _: &counter::Context, _: u64, _: u64) -> Result<u64, CounterError> {
        Err(CounterError::Busy)
    }
    async fn describe(
        &self,
        _: &counter::Context,
        _: Reading,
        _: Vec<Property>,
        _: [u8; 32],
    ) -> String {
        String::new()
    }
    async fn share(&self, _: &counter::Context, _: Memory) -> Result<ShareResult, CounterError> {
        Err(CounterError::Busy)
    }
    async fn observe(&self, _: &counter::Context, _: ClientEnd<CounterObserver>) {}
    async fn hint(&self, _: &counter::Context, _: Mode) {}
}

pub async fn serve_counter(startup: Startup, start: u64) -> i32 {
    let count = Rc::new(Count(Cell::new(start)));
    startup
        .serve_clients(|client| {
            let end: ServerEnd = client.into_end();
            counter::serve(end, count.clone())
        })
        .await;
    0
}

pub async fn counter_service(startup: Startup) -> i32 {
    serve_counter(startup, 0).await
}

struct Bus {
    functions: Vec<PciInfo>,
}

impl pci_bus::Server for Bus {
    async fn functions(&self, _: &pci_bus::Context) -> Vec<PciInfo> {
        self.functions.clone()
    }

    async fn open(
        &self,
        _: &pci_bus::Context,
        address: PciAddress,
    ) -> Result<ClientEnd<PciFunction>, PciError> {
        let function = self.functions.iter().find(|f| f.address == address);
        let function = *function.ok_or(PciError::NoSuchFunction)?;
        let (client, server) = pair::<PciFunction>().map_err(|_| PciError::NoMemory)?;
        let connection: Connection<PciFunction> = server.into();
        spawn(pci_function::serve(connection, Function(function)));
        Ok(client)
    }
}

struct Function(PciInfo);

impl pci_function::Server for Function {
    async fn info(&self, _: &pci_function::Context) -> PciInfo {
        self.0
    }
    async fn map_bar(
        &self,
        _: &pci_function::Context,
        _: u8,
    ) -> Result<pci_function::MapBarResult, PciError> {
        Err(PciError::NoSuchBar)
    }
    async fn enable_bus_mastering(&self, _: &pci_function::Context) -> Result<(), PciError> {
        Ok(())
    }
    async fn interrupts(
        &self,
        _: &pci_function::Context,
        _: u32,
    ) -> Result<Vec<Interrupt>, PciError> {
        Err(PciError::NoInterrupts)
    }
    async fn allocate_dma(
        &self,
        _: &pci_function::Context,
        _: u64,
    ) -> Result<pci_function::AllocateDmaResult, PciError> {
        Err(PciError::NoMemory)
    }
    async fn read_config(&self, _: &pci_function::Context, _: u16, _: u8) -> Result<u32, PciError> {
        Err(PciError::Device)
    }
}

pub async fn store_service(startup: Startup) -> i32 {
    synordel_testsuite::store::run(startup).await;
    0
}
