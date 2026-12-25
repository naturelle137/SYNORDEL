//! `testsuite`: the tests themselves. Lines `test <name> ... ok` and `bench
//! <name> <number> <unit>` are read by `cargo xtask test`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Rect, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{self, ComponentError, Info, State};
use synordel_contracts::display::Display;
use synordel_contracts::display::display;
use synordel_contracts::example::Counter;
use synordel_contracts::example::counter::{self, CounterError, Reading};
use synordel_contracts::pci::{PciBus, PciError};
use synordel_contracts::startup::host::HostError;
use synordel_contracts::storage::ObjectStore;
use synordel_contracts::test::{Probe, probe};
use synordel_rt::abi::authority;
use synordel_rt::exec::{join, join_all};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Access, Domain, Error, Memory, Service, Startup, error, info, raw, signals};

use crate::probes::ask;
use crate::{Outcome, check, goals, own, storage, text};

/// Longest wait for something that should happen soon. Generous, because the
/// host may be busy and software emulation is slow.
const PATIENCE: Duration = Duration::from_secs(30);

struct Suite {
    startup: Startup,
    control: components::Client,
    counter: Service<Counter>,
}

fn unavailable<T>(result: &Result<T, CallError<HostError>>) -> bool {
    matches!(result, Err(CallError::Service(HostError::Unavailable)))
}

fn mode(mode: &str) -> Vec<Property> {
    Vec::from([Property {
        name: "mode".into(),
        value: Value::Text(mode.into()),
    }])
}

pub async fn run(startup: Startup) -> i32 {
    let control = match startup.connect::<Components>("components").await {
        Ok(control) => control,
        Err(error) => {
            error!("no connection to the component manager: {error}");
            return 1;
        }
    };
    startup.ready();
    let suite = Suite {
        counter: startup.service("counter"),
        startup,
        control,
    };
    let mut failures = 0;
    macro_rules! test {
        ($($name:ident),* $(,)?) => {
            $(
                let result = timeout(PATIENCE * 3, suite.$name()).await;
                match result.unwrap_or(Err("does not end".into())) {
                    Ok(()) => info!("test system::{} ... ok", stringify!($name)),
                    Err(reason) => {
                        failures += 1;
                        info!("test system::{} ... FAILED: {reason}", stringify!($name));
                    }
                }
            )*
        };
    }
    test!(
        // First, so that it can be seen while the others run.
        picture,
        components_run,
        information,
        log,
        nothing_undeclared,
        authority,
        start_on_demand,
        circle,
        document,
        devices,
        revoked_registers,
        disk,
        objects,
        settings,
        actions,
        goals,
        services_end,
        drivers_restart,
        disk_driver_ends,
        object_store_ends,
        reconnection,
        orderly_restart,
        crashes,
        memory_limit,
        crowd,
        given_up,
        nothing_leaks,
        speed,
    );
    if failures > 0 {
        error!("{failures} tests failed");
        return 1;
    }
    // The last test; `cargo xtask test` sees whether the machine goes off.
    if let Err(error) = suite.control.shutdown(false).await {
        error!("cannot switch off: {error}");
        return 1;
    }
    suite.startup.terminating().await;
    0
}

impl Suite {
    async fn info(&self, id: &str) -> Outcome<Info> {
        let list = self.control.list().await.map_err(text)?;
        let found = list.into_iter().find(|info| info.id == id);
        found.ok_or_else(|| format!("{id} is not listed"))
    }

    async fn wait_state(&self, id: &str, state: State) -> Outcome<Info> {
        let start = Instant::now();
        loop {
            let info = self.info(id).await?;
            if info.state == state {
                return Ok(info);
            }
            check!(
                start.elapsed() < PATIENCE,
                "{id} is {:?} instead of {state:?}",
                info.state
            );
            sleep(Duration::from_millis(2)).await;
        }
    }

    async fn launch(&self, arguments: &str) -> Outcome<u64> {
        let arguments = mode(arguments);
        let result = self.control.launch("test-app", None, &arguments).await;
        result.map_err(text)
    }

    async fn free_memory(&self) -> Outcome<u64> {
        let system = self.control.system().await.map_err(text)?;
        Ok(system.memory_free)
    }

    async fn add(&self, amount: u64) -> Result<u64, CallError<CounterError>> {
        let add = async |counter: counter::Client| counter.add(amount).await;
        self.counter.call(add).await
    }

    // ---- the system as it is ------------------------------------------------

    async fn components_run(&self) -> Outcome {
        for info in self.control.list().await.map_err(text)? {
            check!(info.state != State::Failed, "{} has failed", info.id);
            check!(info.restarts == 0, "{} has restarted", info.id);
        }
        for id in ["init", "pci", "display"] {
            let info = self.info(id).await?;
            check!(
                info.state == State::Running && info.instances == 1,
                "{info:?}"
            );
            check!(info.memory > 0 && info.cpu_ns > 0, "{info:?}");
            check!(
                !info.label.is_empty() && !info.grants.is_empty(),
                "{info:?}"
            );
            check!(id == "init" || info.memory < info.memory_limit, "{info:?}");
        }
        check!(self.info("pci").await?.label == "Gerätebus");
        self.control.set_locale("en-US").map_err(text)?;
        check!(self.info("pci").await?.label == "Device bus");
        Ok(())
    }

    async fn information(&self) -> Outcome {
        let system = self.control.system().await.map_err(text)?;
        check!(system.uptime_ns > 0 && system.generation > 0, "{system:?}");
        check!(system.processors as usize == system.cpu_busy_ns.len());
        check!(system.processors > 0, "{system:?}");
        check!(system.memory_free > 0, "{system:?}");
        check!(system.memory_total > system.memory_free, "{system:?}");
        check!(!system.version.is_empty() && !system.commit.is_empty());
        Ok(())
    }

    async fn log(&self) -> Outcome {
        let marker = format!("marker {}", Instant::now().0);
        info!("{marker}");
        let lines = self.control.log(5).await.map_err(text)?;
        check!(lines.len() == 5, "{lines:?}");
        check!(lines.iter().any(|line| line.contains(&marker)), "{lines:?}");
        let lines = self.control.log(1000).await.map_err(text)?;
        let ready = "synordel: ready pci";
        check!(lines.iter().any(|line| line.contains(ready)));
        // For `cargo xtask test`: how long the start took.
        let started = lines.iter().find_map(|line| {
            let (_, rest) = line.split_once("all components started after ")?;
            rest.split(' ').next()?.parse::<u64>().ok()
        });
        info!(
            "bench start of all components {} ms",
            started.ok_or("no time")?
        );
        Ok(())
    }

    // ---- grants -----------------------------------------------------------------

    async fn nothing_undeclared(&self) -> Outcome {
        for name in ["storage", "nvme", "pci", "log", "host", ""] {
            let result = self.startup.connect::<Counter>(name).await;
            let refused = matches!(result, Err(CallError::Service(HostError::NotGranted)));
            check!(refused, "`{name}` is reachable");
            let result = self.startup.instances(name).await;
            check!(result.is_err(), "`{name}` can be seen");
        }
        let poor = self.startup.connect::<Probe>("poor").await.map_err(text)?;
        ask(&poor, "owns").await?;
        ask(&poor, "reaches").await
    }

    async fn authority(&self) -> Outcome {
        own::has_only_authority(authority::LOG)
    }

    // ---- services ---------------------------------------------------------------

    async fn start_on_demand(&self) -> Outcome {
        let before = self.info("counter").await?;
        check!(before.state == State::Stopped, "{before:?}");
        check!(self.add(2).await == Ok(2));
        let after = self.info("counter").await?;
        check!(after.state == State::Running, "{after:?}");
        Ok(())
    }

    async fn circle(&self) -> Outcome {
        let circle = self.startup.connect::<Probe>("circle");
        let circle = timeout(PATIENCE, circle).await.map_err(text)?;
        ask(&circle.map_err(text)?, "around").await
    }

    /// A service ends without warning; its clients go on.
    async fn reconnection(&self) -> Outcome {
        const ROUNDS: u32 = 25;
        let before = self.info("counter").await?.restarts;
        let mut total = Duration::ZERO;
        for round in 0..ROUNDS {
            let value = self.add(1).await;
            check!(value == Ok(1) || round == 0, "round {round}: {value:?}");
            let start = Instant::now();
            self.control.terminate("counter").await.map_err(text)?;
            let value = self.add(0).await;
            check!(value == Ok(0), "round {round}: {value:?}");
            total += start.elapsed();
        }
        let after = self.info("counter").await?.restarts;
        check!(after - before == ROUNDS, "{} restarts", after - before);
        info!(
            "bench answer of a service that was ended before {} us",
            total.as_micros() / u128::from(ROUNDS)
        );
        Ok(())
    }

    async fn orderly_restart(&self) -> Outcome {
        self.add(5).await.map_err(text)?;
        let before = self.info("counter").await?;
        self.control.restart("counter").await.map_err(text)?;
        let after = self.info("counter").await?;
        check!(after.state == State::Running, "{after:?}");
        check!(after.restarts == before.restarts, "counts as a failure");
        check!(self.add(1).await == Ok(1));
        let refused = |error| Err(CallError::Service(error));
        let unknown = self.control.restart("nothing").await;
        check!(unknown == refused(ComponentError::Unknown));
        for id in ["init", "nothing"] {
            check!(self.control.terminate(id).await.is_err(), "{id}");
        }
        Ok(())
    }

    /// The pauses between its starts take some seconds.
    async fn given_up(&self) -> Outcome {
        let result = self.startup.connect::<Probe>("failing").await;
        check!(unavailable(&result), "{:?}", result.map(drop));
        let info = self.info("test-failing").await?;
        check!(
            info.state == State::Failed && info.restarts == 7,
            "{info:?}"
        );
        // Answered at once now.
        check!(unavailable(&self.startup.connect::<Probe>("failing").await));
        Ok(())
    }

    // ---- applications -------------------------------------------------------------

    async fn document(&self) -> Outcome {
        let launch = |object: ObjectId| async move {
            let arguments = mode("document");
            let result = self.control.launch("test-app", Some(object), &arguments);
            result.await
        };
        let refused = |error| Err(CallError::Service(error));
        let store = self.startup.connect::<ObjectStore>("objects").await;
        let store = store.map_err(text)?;
        let create = async |kind| {
            let content = b"for test-app";
            let made = store.create(kind, "Chosen", content, &[], Origin::User, "");
            Ok::<_, String>(made.await.map_err(text)?.id)
        };
        let (note, picture) = (create("text/note").await?, create("image/png").await?);
        check!(launch(picture).await == refused(ComponentError::Denied));
        check!(launch(ObjectId::default()).await == refused(ComponentError::Failed));
        launch(note).await.map_err(text)?;
        self.wait_state("test-app", State::Stopped).await?;
        let changed = store.info(note).await.map_err(text)?;
        check!(changed.versions == 2, "{changed:?}");
        for id in [note, picture] {
            store.set_recovery(id, true).await.map_err(text)?;
            store.erase(id).await.map_err(text)?;
        }
        self.launch("no-document").await?;
        self.wait_state("test-app", State::Stopped).await?;
        let service = self.control.launch("counter", None, &[]).await;
        check!(service == refused(ComponentError::Denied));
        Ok(())
    }

    /// Every way to fail ends only the one who failed.
    async fn crashes(&self) -> Outcome {
        let counter = self.counter.client().await.map_err(text)?;
        let value = counter.add(0).await.map_err(text)?;
        let modes = [
            "panic",
            "null",
            "overflow-stack",
            "exhaust-memory",
            "privileged",
            "hang",
        ];
        for mode in modes {
            self.launch(mode).await?;
            let mut expected = State::Failed;
            if mode == "hang" {
                sleep(Duration::from_millis(20)).await;
                check!(self.info("test-app").await?.state == State::Running);
                self.control.terminate("test-app").await.map_err(text)?;
                expected = State::Stopped;
            }
            self.wait_state("test-app", expected).await?;
            check!(counter.add(1).await.is_ok(), "{mode} has ended others");
        }
        let count = modes.len() as u64;
        check!(counter.add(0).await == Ok(value + count));
        Ok(())
    }

    async fn memory_limit(&self) -> Outcome {
        self.launch("hoard").await?;
        let start = Instant::now();
        let mut last = 0;
        loop {
            sleep(Duration::from_millis(10)).await;
            let info = self.info("test-app").await?;
            check!(info.state == State::Running, "{info:?}");
            check!(info.memory <= info.memory_limit, "{info:?}");
            // It takes blocks of 256 KiB until none fits.
            if info.memory + (256 << 10) > info.memory_limit && info.memory == last {
                break;
            }
            last = info.memory;
            check!(start.elapsed() < PATIENCE, "{info:?}");
        }
        let full = self.free_memory().await?;
        self.control.terminate("test-app").await.map_err(text)?;
        self.wait_state("test-app", State::Stopped).await?;
        let after = self.free_memory().await?;
        check!(
            after > full + (10 << 20),
            "{full} free before, {after} after"
        );
        Ok(())
    }

    /// Many at once, while their service is ended under them.
    async fn crowd(&self) -> Outcome {
        const APPLICATIONS: usize = 12;
        let launches = (0..APPLICATIONS).map(|_| self.launch("count"));
        for number in join_all(launches).await {
            number?;
        }
        let storm = async {
            for _ in 0..5 {
                sleep(Duration::from_millis(30)).await;
                self.control.terminate("counter").await.map_err(text)?;
            }
            Ok::<(), String>(())
        };
        let (storm, end) = join(storm, self.wait_state("test-app", State::Stopped)).await;
        storm?;
        end?;
        Ok(())
    }

    // ---- devices --------------------------------------------------------------------

    async fn devices(&self) -> Outcome {
        let edu = self.startup.connect::<Probe>("edu").await.map_err(text)?;
        for check in ["registers", "message", "dma"] {
            ask(&edu, check)
                .await
                .map_err(|e| format!("{check}: {e}"))?;
        }
        let network = self
            .startup
            .connect::<Probe>("network")
            .await
            .map_err(text)?;
        ask(&network, "vectors").await?;
        let instances = self.startup.instances("edu").await.map_err(text)?;
        check!(instances.len() == 1, "{instances:?}");
        let edu = self
            .startup
            .connect_instance::<Probe>("edu", instances[0])
            .await
            .map_err(text)?;
        ask(&edu, "registers").await?;
        let other = self
            .startup
            .connect_instance::<Probe>("edu", instances[0] + 1000)
            .await;
        check!(unavailable(&other));
        Ok(())
    }

    async fn disk(&self) -> Outcome {
        storage::disk(&self.startup).await
    }

    async fn objects(&self) -> Outcome {
        storage::objects(&self.startup).await
    }

    async fn disk_driver_ends(&self) -> Outcome {
        storage::driver_ends(&self.startup, &self.control).await
    }

    async fn settings(&self) -> Outcome {
        goals::settings(&self.startup).await
    }

    async fn actions(&self) -> Outcome {
        goals::actions(&self.startup).await
    }

    async fn goals(&self) -> Outcome {
        goals::goals(&self.startup).await
    }

    async fn services_end(&self) -> Outcome {
        goals::services_end(&self.startup, &self.control).await
    }

    async fn object_store_ends(&self) -> Outcome {
        storage::store_ends(&self.startup, &self.control).await
    }

    /// What a service has lent ends when it takes it back, also in the address
    /// space of the borrower.
    async fn revoked_registers(&self) -> Outcome {
        let bus = self.startup.connect::<PciBus>("bus").await.map_err(text)?;
        let functions = bus.functions().await.map_err(text)?;
        // The SATA controller of the reference machine has no driver.
        let controller = functions
            .iter()
            .find(|f| (f.class, f.subclass) == (1, 6))
            .ok_or("no SATA controller")?;
        let function = bus
            .open(controller.address)
            .await
            .map_err(text)?
            .into_client();
        let second = bus.open(controller.address).await.map(drop);
        check!(second == Err(CallError::Service(PciError::InUse)));
        let bar = function.map_bar(5).await.map_err(text)?;
        let registers = bar.memory.map(Access::Read).map_err(text)?;
        // Version of the interface
        let version = registers.register::<u32>(0x10).read();
        check!(version >> 16 == 1, "version {version:#x}");
        let interrupts = function.interrupts(1).await.map_err(text)?;
        // Somebody who already waits learns about it.
        let waiting = interrupts[0].wait_for(signals::SIGNALED);
        let (seen, ()) = join(timeout(PATIENCE, waiting), async { drop(function) }).await;
        check!(seen == Ok(Ok(signals::REVOKED)), "{seen:?}");
        check!(interrupts[0].ack() == Err(Error::Revoked));
        let mut bytes = [0; 4];
        check!(bar.memory.read(0, &mut bytes) == Err(Error::Revoked));
        check!(bar.memory.map(Access::Read).map(drop) == Err(Error::Revoked));
        let own = Domain::current().map_err(text)?;
        let (address, length) = (registers.as_ptr() as u64, registers.len() as u64);
        core::mem::forget(registers);
        // SAFETY: nobody uses the range any more; there should be nothing.
        let unmapped = unsafe { raw::memory_unmap(own.raw(), address, length) };
        check!(
            unmapped == Err(Error::NotFound),
            "still mapped: {unmapped:?}"
        );
        // And the next one gets it.
        bus.open(controller.address).await.map_err(text)?;
        Ok(())
    }

    /// A driver ends, then the bus service with all drivers.
    async fn drivers_restart(&self) -> Outcome {
        let edu = self.startup.service::<Probe>("edu");
        let test = async |probe: probe::Client| probe.run("dma").await;
        for victim in ["test-edu", "test-edu", "pci", "test-edu", "pci"] {
            let connected = edu.client().await.map_err(text)?;
            self.control.terminate(victim).await.map_err(text)?;
            timeout(PATIENCE, connected.disconnected())
                .await
                .map_err(|_| format!("the driver has survived the end of {victim}"))?;
            let result = timeout(PATIENCE, edu.call(test)).await.map_err(text)?;
            check!(result == Ok(None), "after the end of {victim}: {result:?}");
        }
        let info = self.wait_state("test-network", State::Running).await?;
        check!(info.instances == 1, "{info:?}");
        // The bus service resets this one between two drivers; its registers
        // have to be where they were.
        let network = self.startup.service::<Probe>("network");
        let before = self.info("test-network").await?.restarts;
        for round in 0..3 {
            let test = async |probe: probe::Client| probe.run("vectors").await;
            let result = timeout(PATIENCE, network.call(test)).await.map_err(text)?;
            check!(result == Ok(None), "round {round}: {result:?}");
            self.control.terminate("test-network").await.map_err(text)?;
        }
        let info = self.wait_state("test-network", State::Running).await?;
        check!(info.restarts == before + 3, "failed on its own: {info:?}");
        Ok(())
    }

    /// Two halves in different colours and a smaller picture inside, each
    /// drawn by a buffer of its own.
    async fn picture(&self) -> Outcome {
        const LEFT: u32 = 0x00c0_3020;
        const RIGHT: u32 = 0x0020_40c0;
        const INNER: u32 = 0x00f0_f0f0;
        // The one that owns the screen: the virtio driver if it has a device.
        let preferred = match self.startup.connect::<Display>("display-virtio").await {
            Ok(display) => display.mode().await.ok().map(|mode| (display, mode)),
            Err(_) => None,
        };
        let (display, mode) = match preferred {
            Some(found) => found,
            None => {
                let display = self
                    .startup
                    .connect::<Display>("display")
                    .await
                    .map_err(text)?;
                let mode = display.mode().await.map_err(text)?;
                (display, mode)
            }
        };
        let (width, height) = (mode.width as usize, mode.height as usize);
        // Longer rows than necessary.
        let stride = width * 4 + 64;
        let buffer = |color: &dyn Fn(usize) -> u32| -> Outcome<Memory> {
            let memory = Memory::create(stride * height).map_err(text)?;
            let mut pixels = memory.map(Access::ReadWrite).map_err(text)?;
            for row in pixels.as_mut_slice_of::<u32>().chunks_exact_mut(stride / 4) {
                for (x, pixel) in row[..width].iter_mut().enumerate() {
                    *pixel = color(x);
                }
            }
            Ok(memory)
        };
        let halves = buffer(&|x| if x < width / 2 { LEFT } else { RIGHT })?;
        let inner = buffer(&|_| INNER)?;
        let attach = |memory| display.attach_buffer(memory, mode.width, mode.height, stride as u32);
        let halves = attach(halves).await.map_err(text)?;
        let inner = attach(inner).await.map_err(text)?;
        let whole = Rect {
            x: -10,
            y: -10,
            width: u32::MAX,
            height: u32::MAX,
        };
        let part = Rect {
            x: 100,
            y: 50,
            width: 200,
            height: 100,
        };
        const ROUNDS: u32 = 20;
        let start = Instant::now();
        for _ in 0..ROUNDS {
            display.present(halves, &[whole]).await.map_err(text)?;
        }
        info!(
            "bench picture of {width}x{height} copied {} us",
            start.elapsed().as_micros() / u128::from(ROUNDS)
        );
        display.present(inner, &[part]).await.map_err(text)?;
        let missing = display.present(99, &[part]).await;
        check!(missing == Err(CallError::Service(display::DisplayError::BadBuffer)));
        info!("synordel: test picture");
        // Time for `cargo xtask test` to look at it is what the others take.
        Ok(())
    }

    // ---- at the end --------------------------------------------------------------------

    /// Starting and ending components must not cost anything in the long run.
    async fn nothing_leaks(&self) -> Outcome {
        let round = async || -> Outcome {
            join_all((0..4).map(|_| self.launch("no-document"))).await;
            self.wait_state("test-app", State::Stopped).await?;
            self.control.terminate("counter").await.map_err(text)?;
            self.add(1).await.map_err(text)?;
            Ok(())
        };
        round().await?;
        let before = (self.free_memory().await?, self.info("init").await?.memory);
        for _ in 0..15 {
            round().await?;
        }
        let after = (self.free_memory().await?, self.info("init").await?.memory);
        // The kernel keeps some freed blocks for itself.
        check!(
            after.0 + (2 << 20) > before.0 && after.1 < before.1 + (512 << 10),
            "(free, init) {before:?} before, {after:?} after"
        );
        Ok(())
    }

    async fn speed(&self) -> Outcome {
        self.control.restart("counter").await.map_err(text)?;
        let counter = self.counter.client().await.map_err(text)?;
        let nanoseconds =
            |start: Instant, count: u32| start.elapsed().as_nanos() / u128::from(count);

        const BLOCKING: u32 = 20_000;
        let mut best = u128::MAX;
        for _ in 0..5 {
            let start = Instant::now();
            for _ in 0..BLOCKING / 5 {
                counter.add_sync(0).map_err(text)?;
            }
            best = best.min(nanoseconds(start, BLOCKING / 5));
        }
        info!("bench blocking call to a service {best} ns");

        const WAITING: u32 = 5_000;
        let start = Instant::now();
        for _ in 0..WAITING {
            counter.add(0).await.map_err(text)?;
        }
        info!(
            "bench awaited call to a service {} ns",
            nanoseconds(start, WAITING)
        );

        const ROUNDS: u32 = 200;
        const AT_ONCE: u32 = 64;
        let start = Instant::now();
        for _ in 0..ROUNDS {
            for result in join_all((0..AT_ONCE).map(|_| counter.add(0))).await {
                result.map_err(text)?;
            }
        }
        let calls = u128::from(ROUNDS * AT_ONCE) * 1_000_000_000 / start.elapsed().as_nanos();
        info!("bench calls of one client, 64 at once {calls} 1/s");

        const LARGE: usize = 32 * 1024;
        let reading = Reading::Text("x".repeat(LARGE));
        let start = Instant::now();
        for _ in 0..500 {
            let answer = counter.describe(&reading, &[], [0; 32]).await;
            check!(answer.map_err(text)?.len() > LARGE);
        }
        // There and back.
        let megabytes = 2 * 500 * LARGE as u128 * 1000 / start.elapsed().as_nanos();
        info!("bench data in messages of 32 KiB {megabytes} MB/s");

        // To a component that does not write to the log about it.
        const CONNECTIONS: u32 = 500;
        let start = Instant::now();
        for _ in 0..CONNECTIONS {
            let probe = self.startup.connect::<Probe>("poor").await;
            probe.map_err(text)?.run("").await.map_err(text)?;
        }
        info!(
            "bench new connection with one call {} ns",
            nanoseconds(start, CONNECTIONS)
        );

        const LAUNCHES: u32 = 20;
        let start = Instant::now();
        for _ in 0..LAUNCHES {
            self.launch("no-document").await?;
            self.wait_state("test-app", State::Stopped).await?;
        }
        info!(
            "bench application started and ended {} us",
            nanoseconds(start, LAUNCHES) / 1000
        );
        Ok(())
    }
}
