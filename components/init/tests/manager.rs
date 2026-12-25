//! The component manager with components that run as tasks of the test.

mod common;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use common::{Machine, component, counter_service, driver, service_grant, wait_until};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::components::Components;
use synordel_contracts::components::components::{self, ComponentError, State};
use synordel_contracts::example::Counter;
use synordel_contracts::example::counter;
use synordel_contracts::manifest::{ComponentSpec, GrantKind, GrantSpec, Restart};
use synordel_contracts::pci::{PciAddress, PciFunction, PciInfo};
use synordel_contracts::startup::host::HostError;
use synordel_contracts::storage::{DataObject, ObjectStore, StoreError, data_object};
use synordel_contracts::{CallError, Contract, DOCUMENT_WRITE};
use synordel_init::platform::End;
use synordel_rt::exec::{block_on, join, yield_now};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Startup, sync};
use synordel_testsuite::store;

fn provides<C: Contract>(id: &str) -> ComponentSpec {
    ComponentSpec {
        provides: vec![C::NAME.into()],
        restart: Restart::Always,
        ..component(id)
    }
}

/// A component that gets the control over the system and runs `script`.
fn desktop() -> ComponentSpec {
    ComponentSpec {
        grants: vec![service_grant::<Components>("components", "init")],
        autostart: true,
        ..component("desktop")
    }
}

async fn control(startup: &Startup) -> components::Client {
    startup.connect::<Components>("components").await.unwrap()
}

async fn state_of(control: &components::Client, id: &str) -> components::Info {
    let list = control.list().await.unwrap();
    list.into_iter().find(|info| info.id == id).unwrap()
}

#[test]
fn services_start_when_they_are_needed() {
    block_on(async {
        let machine = Machine::new();
        let starts = machine.program("counter", counter_service);
        machine.program("user", |startup| async move {
            let counter = startup.connect::<Counter>("counter").await.unwrap();
            assert_eq!(counter.add(2).await, Ok(2));
            startup.ready();
            0
        });
        let idle = machine.program("idle", counter_service);
        let user = ComponentSpec {
            grants: vec![service_grant::<Counter>("counter", "counter")],
            autostart: true,
            ..component("user")
        };
        let specs = vec![
            user,
            provides::<Counter>("counter"),
            provides::<Counter>("idle"),
        ];
        let progress = RefCell::new(Vec::new());
        let manager = machine.start(specs);
        manager
            .boot(|percent| progress.borrow_mut().push(percent))
            .await;
        assert_eq!((starts.get(), idle.get()), (1, 0));
        assert_eq!(progress.borrow().first(), Some(&Some(0)));
        assert!(progress.borrow().ends_with(&[Some(100), None]));
    });
}

#[test]
fn components_start_with_the_arguments_of_the_command_line() {
    block_on(async {
        let machine = Machine::new();
        machine.boot_argument("keys.repeat_floor", 10_000);
        machine.program("desktop", |startup| async move {
            let floor = startup.argument("keys.repeat_floor");
            i32::from(floor != Some(&Value::Int(10_000)))
        });
        let manager = machine.start(vec![component("desktop")]);
        assert_eq!(manager.run_to_end("desktop").await, Some(End::Exited(0)));
    });
}

#[test]
fn only_declared_grants_are_connected() {
    block_on(async {
        let machine = Machine::new();
        machine.program("counter", counter_service);
        machine.program("outsider", |startup| async move {
            for name in ["counter", "secret", "log", ""] {
                let result = startup.connect::<Counter>(name).await;
                let expected = CallError::Service(HostError::NotGranted);
                assert_eq!(result.unwrap_err(), expected, "{name}");
                let result = startup.instances(name).await;
                assert_eq!(result.unwrap_err(), expected, "{name}");
            }
            let missing = startup.connect::<Counter>("missing").await;
            assert_eq!(
                missing.unwrap_err(),
                CallError::Service(HostError::Unavailable)
            );
            0
        });
        let outsider = ComponentSpec {
            grants: vec![
                GrantSpec {
                    name: "log".into(),
                    kind: GrantKind::Authority,
                    mask: synordel_rt::abi::authority::LOG,
                    ..GrantSpec::default()
                },
                service_grant::<Counter>("missing", "nobody"),
            ],
            ..component("outsider")
        };
        let manager = machine.start(vec![outsider, provides::<Counter>("counter")]);
        assert_eq!(manager.run_to_end("outsider").await, Some(End::Exited(0)));
    });
}

#[test]
fn clients_of_a_restarted_service_connect_again() {
    block_on(async {
        let machine = Machine::new();
        let starts = machine.program("counter", counter_service);
        machine.program("user", |startup| async move {
            let control = control(&startup).await;
            let counter = startup.service::<Counter>("counter");
            for round in 0..5 {
                let add = async |client: counter::Client| client.add(1).await;
                // Each start counts from zero again.
                assert_eq!(counter.call(add).await, Ok(1), "round {round}");
                control.terminate("counter").await.unwrap();
            }
            wait_until(async || state_of(&control, "counter").await.state == State::Running).await;
            assert_eq!(state_of(&control, "counter").await.restarts, 5);
            0
        });
        let user = ComponentSpec {
            grants: vec![
                service_grant::<Components>("components", "init"),
                service_grant::<Counter>("counter", "counter"),
            ],
            ..component("user")
        };
        let manager = machine.start(vec![user, provides::<Counter>("counter")]);
        assert_eq!(manager.run_to_end("user").await, Some(End::Exited(0)));
        assert_eq!(starts.get(), 6);
    });
}

#[test]
fn a_service_that_always_fails_is_given_up_and_can_be_restarted() {
    block_on(async {
        let machine = Machine::new();
        let healthy = Rc::new(Cell::new(false));
        let starts = machine.program("counter", {
            let healthy = healthy.clone();
            move |startup| {
                let healthy = healthy.get();
                async move {
                    if healthy {
                        return counter_service(startup).await;
                    }
                    7
                }
            }
        });
        machine.program("user", move |startup| {
            let healthy = healthy.clone();
            async move {
                let control = control(&startup).await;
                let result = startup.connect::<Counter>("counter").await;
                assert_eq!(
                    result.unwrap_err(),
                    CallError::Service(HostError::Unavailable)
                );
                assert_eq!(state_of(&control, "counter").await.state, State::Failed);
                assert_eq!(
                    control.restart("counter").await,
                    Err(CallError::Service(ComponentError::Failed))
                );
                healthy.set(true);
                assert_eq!(control.restart("counter").await, Ok(()));
                let counter = startup.connect::<Counter>("counter").await.unwrap();
                assert_eq!(counter.add(1).await, Ok(1));
                // An orderly restart of something healthy.
                assert_eq!(control.restart("counter").await, Ok(()));
                assert_eq!(counter.add(1).await, Err(CallError::Disconnected));
                0
            }
        });
        let user = ComponentSpec {
            grants: vec![
                service_grant::<Components>("components", "init"),
                service_grant::<Counter>("counter", "counter"),
            ],
            ..component("user")
        };
        let manager = machine.start(vec![user, provides::<Counter>("counter")]);
        assert_eq!(manager.run_to_end("user").await, Some(End::Exited(0)));
        // 1 + 7 repetitions, twice; then healthy and once more.
        assert_eq!(starts.get(), 18);
    });
}

#[test]
fn components_that_need_each_other_start() {
    block_on(async {
        let machine = Machine::new();
        // Three in a circle; each connects before it is ready.
        for (id, value) in [("a", 1), ("b", 2), ("c", 3)] {
            machine.program(id, move |startup| async move {
                let next = startup.connect::<Counter>("next").await.unwrap();
                let serving = counter_service(startup);
                let asking = async {
                    assert_eq!(next.add(value).await, Ok(value));
                };
                join(serving, asking).await.0
            });
        }
        let member = |id, next| ComponentSpec {
            grants: vec![service_grant::<Counter>("next", next)],
            autostart: true,
            ..provides::<Counter>(id)
        };
        let manager = machine.start(vec![member("a", "b"), member("b", "c"), member("c", "a")]);
        let boot = manager.boot(|_| ());
        assert_eq!(timeout(Duration::from_secs(60), boot).await, Ok(()));
    });
}

#[test]
fn applications_get_exactly_the_chosen_object() {
    block_on(async {
        let machine = Machine::new();
        let store = machine.program("storage", common::store_service);
        let (report, mut reports) = sync::channel::<(String, u64)>(8);
        machine.program("note", move |startup| {
            let report = report.clone();
            async move {
                startup.ready();
                let document = startup
                    .take_client::<DataObject>("document")
                    .map(|client| async move { client.info().await.unwrap().name });
                let name = match document {
                    Ok(name) => name.await,
                    Err(_) => "nothing".into(),
                };
                let width = startup.number("width").unwrap_or(0);
                report.send((name, width)).await.unwrap();
                // Opened again, for example after a restart of the store.
                let again = startup.service::<DataObject>("document");
                let info = again
                    .call(async |document: data_object::Client| document.info().await)
                    .await;
                assert_eq!(info.is_ok(), startup.number("width") == Some(3u64));
                assert!(startup.connect::<ObjectStore>("storage").await.is_err());
                startup.terminating().await;
                0
            }
        });
        machine.program("viewer", |_| async { 0 });
        let mut reports = {
            let mut list = Vec::new();
            move || {
                list.extend(reports.try_receive());
                list.pop()
            }
        };
        machine.program("desktop", |startup| async move {
            let control = control(&startup).await;
            startup.ready();
            let refused = |error| Err(CallError::Service(error));
            let width = Property {
                name: "width".into(),
                value: Value::Int(3),
            };
            let first = control.launch("note", Some(store::TEXT), &[width]).await;
            let second = control.launch("note", None, &[]).await;
            assert!(first.is_ok() && second.is_ok() && first != second);
            // The wrong kind; an object that does not exist.
            assert_eq!(
                control.launch("note", Some(store::PICTURE), &[]).await,
                refused(ComponentError::Denied)
            );
            assert_eq!(
                control.launch("note", Some(ObjectId::default()), &[]).await,
                refused(ComponentError::Failed)
            );
            assert_eq!(
                control.launch("viewer", Some(store::TEXT), &[]).await,
                refused(ComponentError::Denied)
            );
            assert_eq!(
                control.launch("storage", None, &[]).await,
                refused(ComponentError::Denied)
            );
            assert_eq!(
                control.launch("nothing", None, &[]).await,
                refused(ComponentError::Unknown)
            );
            let info = state_of(&control, "note").await;
            assert_eq!((info.instances, info.state), (2, State::Running));
            assert_eq!(info.label, "note de");
            control.set_locale("en-GB").unwrap();
            assert_eq!(state_of(&control, "note").await.label, "note en");
            assert_eq!(info.opens, ["text/*"]);
            startup.terminating().await;
            0
        });
        let application = |id: &str| ComponentSpec {
            application: true,
            multiple: true,
            opens: vec!["text/*".into()],
            ..component(id)
        };
        let note = ComponentSpec {
            grants: vec![GrantSpec {
                name: "document".into(),
                kind: GrantKind::Document,
                ..GrantSpec::default()
            }],
            ..application("note")
        };
        let manager = machine.start(vec![
            desktop(),
            note,
            application("viewer"),
            provides::<ObjectStore>("storage"),
        ]);
        let _boot = synordel_rt::spawn(async move { manager.boot(|_| ()).await });
        let mut found = Vec::new();
        while found.len() < 2 {
            found.extend(reports());
            yield_now().await;
        }
        found.sort();
        assert_eq!(found, [("nothing".into(), 0), ("object 1".into(), 3)]);
        machine.wait_quiet().await;
        assert_eq!(store.get(), 1);
        assert_eq!(machine.failures(), Vec::<String>::new());
    });
}

/// Reading is all there is unless the manifest grants more, at the start and
/// when the object is opened again.
#[test]
fn a_document_can_be_changed_only_with_that_right() {
    block_on(async {
        let machine = Machine::new();
        machine.program("storage", common::store_service);
        for (id, may_write) in [("editor", true), ("reader", false)] {
            machine.program(id, move |startup| async move {
                let first = startup.take_client::<DataObject>("document").unwrap();
                let again = startup.connect::<DataObject>("document").await.unwrap();
                startup.ready();
                for document in [first, again] {
                    let info = document.info().await;
                    let renamed = document.rename("other").await;
                    let denied = Err(CallError::Service(StoreError::Denied));
                    let expected = if may_write { Ok(()) } else { denied };
                    if info.is_err() || renamed != expected {
                        return 1;
                    }
                }
                0
            });
        }
        machine.program("desktop", |startup| async move {
            let control = control(&startup).await;
            startup.ready();
            for id in ["editor", "reader"] {
                control.launch(id, Some(store::TEXT), &[]).await.unwrap();
                wait_until(async || {
                    let state = state_of(&control, id).await.state;
                    matches!(state, State::Stopped | State::Failed)
                })
                .await;
            }
            0
        });
        let application = |id: &str, mask| ComponentSpec {
            application: true,
            opens: vec!["text/*".into()],
            grants: vec![GrantSpec {
                name: "document".into(),
                kind: GrantKind::Document,
                mask,
                ..GrantSpec::default()
            }],
            ..component(id)
        };
        let manager = machine.start(vec![
            desktop(),
            application("editor", DOCUMENT_WRITE),
            application("reader", 0),
            provides::<ObjectStore>("storage"),
        ]);
        assert_eq!(manager.run_to_end("desktop").await, Some(End::Exited(0)));
        assert_eq!(machine.failures(), Vec::<String>::new());
    });
}

#[test]
fn a_single_instance_is_started_once_and_can_be_started_again() {
    block_on(async {
        let machine = Machine::new();
        let starts = machine.program("game", |startup| async move {
            startup.ready();
            sleep(Duration::from_millis(5)).await;
            i32::from(startup.argument("fail").is_some())
        });
        machine.program("desktop", |startup| async move {
            let control = control(&startup).await;
            let mut events = control.events();
            control.launch("game", None, &[]).await.unwrap();
            assert_eq!(
                control.launch("game", None, &[]).await,
                Err(CallError::Service(ComponentError::AlreadyRunning))
            );
            wait_until(async || state_of(&control, "game").await.state == State::Stopped).await;
            let fail = Property {
                name: "fail".into(),
                value: Value::None,
            };
            control.launch("game", None, &[fail]).await.unwrap();
            wait_until(async || state_of(&control, "game").await.state == State::Failed).await;
            control.launch("game", None, &[]).await.unwrap();
            wait_until(async || state_of(&control, "game").await.state == State::Stopped).await;
            let components::Event::Changed { id } = events.next().await.unwrap();
            assert_eq!(id, "game");
            0
        });
        let game = ComponentSpec {
            application: true,
            ..component("game")
        };
        let manager = machine.start(vec![desktop(), game]);
        assert_eq!(manager.run_to_end("desktop").await, Some(End::Exited(0)));
        assert_eq!(starts.get(), 3);
    });
}

fn function(device: u8, class: u8) -> PciInfo {
    PciInfo {
        address: PciAddress {
            bus: 0,
            device,
            function: 0,
        },
        vendor: 0x1234,
        device: 0x11e8,
        class,
        ..PciInfo::default()
    }
}

#[test]
fn drivers_are_started_for_each_device() {
    block_on(async {
        let machine = Machine::new();
        machine.functions(vec![function(1, 1), function(2, 1), function(3, 9)]);
        let bus = machine.program("pci", machine.bus_service());
        let disks = machine.program("disk", |startup| async move {
            let device = startup.take_client::<PciFunction>("device").unwrap();
            let address = device.info().await.unwrap().address;
            // The counter counts from the number of the device.
            common::serve_counter(startup, address.device.into()).await
        });
        machine.program("user", |startup| async move {
            let control = control(&startup).await;
            let instances = startup.instances("disk").await.unwrap();
            assert_eq!(instances.len(), 2);
            assert!(startup.instances("none").await.unwrap().is_empty());
            let missing = startup.connect::<Counter>("none").await;
            assert_eq!(
                missing.unwrap_err(),
                CallError::Service(HostError::Unavailable)
            );
            for round in 0..3 {
                for (index, instance) in instances.iter().enumerate() {
                    let disk = startup.connect_instance::<Counter>("disk", *instance).await;
                    let value = disk.unwrap().add(0).await;
                    assert_eq!(value, Ok(index as u64 + 1), "round {round}");
                }
                let first = startup.connect::<Counter>("disk").await.unwrap();
                assert_eq!(first.add(0).await, Ok(1));
                // After the driver, then after the bus service has ended.
                let victim = if round == 0 { "disk" } else { "pci" };
                control.terminate(victim).await.unwrap();
                first.disconnected().await;
            }
            let wrong = startup.connect_instance::<Counter>("disk", 999).await;
            assert!(wrong.is_err());
            0
        });
        let user = ComponentSpec {
            grants: vec![
                service_grant::<Components>("components", "init"),
                service_grant::<Counter>("disk", "disk"),
                service_grant::<Counter>("none", "none"),
            ],
            ..component("user")
        };
        let manager = machine.start(vec![
            user,
            driver("disk", 1),
            driver("late", 1),
            driver("none", 77),
            provides::<synordel_contracts::pci::PciBus>("pci"),
        ]);
        let result = timeout(Duration::from_secs(60), manager.run_to_end("user")).await;
        assert_eq!(result, Ok(Some(End::Exited(0))));
        assert_eq!(bus.get(), 3);
        machine.wait_quiet().await;
        // Both, once at first and once after each of three failures.
        assert_eq!(disks.get(), 8);
    });
}

#[test]
fn the_system_ends_in_the_right_order() {
    block_on(async {
        let machine = Machine::new();
        machine.functions(vec![function(1, 1)]);
        let order = Rc::new(RefCell::new(Vec::new()));
        let bus = machine.bus_service();
        machine.program("pci", {
            let order = order.clone();
            move |startup| {
                let (order, serving) = (order.clone(), bus(startup));
                async move {
                    let code = serving.await;
                    order.borrow_mut().push("pci");
                    code
                }
            }
        });
        let polite = |id: &'static str, needs: Option<&'static str>| {
            let order = order.clone();
            machine.program(id, move |startup| {
                let order = order.clone();
                async move {
                    if let Some(needs) = needs {
                        let service = startup.connect::<Counter>(needs).await.unwrap();
                        let code = counter_service(startup).await;
                        // Still there: this one ends first.
                        assert_eq!(service.add(1).await, Ok(1));
                        order.borrow_mut().push(id);
                        return code;
                    }
                    let code = counter_service(startup).await;
                    order.borrow_mut().push(id);
                    code
                }
            });
        };
        polite("disk", None);
        polite("storage", Some("disk"));
        polite("shell", Some("storage"));
        // Ignores the request to finish.
        machine.program("stubborn", |startup| async move {
            startup.ready();
            std::future::pending::<i32>().await
        });
        machine.program("desktop", |startup| async move {
            let control = control(&startup).await;
            startup.ready();
            sleep(Duration::from_millis(20)).await;
            control.shutdown(false).await.unwrap();
            assert_eq!(
                control.shutdown(true).await,
                Err(CallError::Service(ComponentError::Denied))
            );
            startup.terminating().await;
            0
        });
        let member = |id: &str, needs: &str| ComponentSpec {
            grants: vec![service_grant::<Counter>(needs, needs)],
            autostart: true,
            ..provides::<Counter>(id)
        };
        let manager = machine.start(vec![
            provides::<synordel_contracts::pci::PciBus>("pci"),
            driver("disk", 1),
            member("storage", "disk"),
            member("shell", "storage"),
            ComponentSpec {
                autostart: true,
                ..component("stubborn")
            },
            desktop(),
        ]);
        let start = Instant::now();
        manager.boot(|_| ()).await;
        assert!(machine.wait_power_off().await);
        assert_eq!(*order.borrow(), ["shell", "storage", "disk", "pci"]);
        // The stubborn one has two seconds, the others need no time.
        assert!(start.elapsed() >= Duration::from_secs(2));
        assert_eq!(machine.running(), 0);
        assert_eq!(machine.failures(), Vec::<String>::new());
    });
}
