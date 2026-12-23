//! Grants, reconnection and shutdown of components.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use synordel_contracts::common::Value;
use synordel_contracts::example::counter::{self, CounterError, Event};
use synordel_contracts::example::{Counter, CounterObserver, counter_observer};
use synordel_contracts::startup::host::HostError;
use synordel_contracts::{CallError, Contract};
use synordel_rt::exec::{block_on, join, yield_now};
use synordel_rt::testing::{Builder, Component};
use synordel_rt::{Channel, GrantError, Memory, Startup, sync, time};

/// Observer contract as a minimal service that counts its starts.
struct Echo(Rc<RefCell<Vec<u64>>>);

impl counter_observer::Server for Echo {
    async fn changed(&self, _: &counter_observer::Context, value: u64) {
        self.0.borrow_mut().push(value);
    }
}

fn echo(
    log: &Rc<RefCell<Vec<u64>>>,
) -> impl FnOnce(Startup) -> std::pin::Pin<Box<dyn Future<Output = ()>>> + use<> {
    let log = log.clone();
    move |startup| {
        Box::pin(async move {
            startup
                .serve_clients(|client| {
                    assert_eq!(client.contract, CounterObserver::NAME);
                    counter_observer::serve(client.into_end::<CounterObserver>(), Echo(log.clone()))
                })
                .await;
        })
    }
}

#[test]
fn grants_are_taken_once() {
    let memory = Memory::create(4096).unwrap();
    memory.write(0, b"hello").unwrap();
    block_on(async {
        let component = Builder::new()
            .capability("data", memory)
            .argument("depth", Value::Int(3))
            .spawn("reader", |startup| async move {
                assert_eq!(startup.component(), "reader");
                assert_eq!(startup.argument("depth"), Some(&Value::Int(3)));
                assert_eq!(startup.argument("other"), None);
                assert_eq!(startup.take::<Memory>("other"), Err(GrantError));
                let data: Memory = startup.take("data")?;
                let mut bytes = [0; 5];
                data.read(0, &mut bytes).unwrap();
                assert_eq!(&bytes, b"hello");
                assert_eq!(startup.take::<Memory>("data"), Err(GrantError));
                // Reserved for the runtime.
                assert_eq!(startup.take::<Channel>("host"), Err(GrantError));
                Ok::<(), GrantError>(())
            });
        assert_eq!(component.exit_code().await, 0);
    });
}

#[test]
fn connections_need_a_grant() {
    block_on(async {
        let component = Component::spawn("lonely", |startup| async move {
            let result = startup.connect::<Counter>("counter").await;
            assert_eq!(
                result.unwrap_err(),
                CallError::Service(HostError::NotGranted)
            );
            let service = startup.service::<Counter>("counter");
            assert!(service.available().await.is_err());
        });
        assert_eq!(component.exit_code().await, 0);
    });
}

#[test]
fn services_are_connected_again_after_a_restart() {
    block_on(async {
        let log = Rc::new(RefCell::new(Vec::new()));
        // The current instance, exchanged by the test.
        let provider = Rc::new(RefCell::new(Component::spawn("echo", echo(&log))));
        let connections = Rc::new(RefCell::new(0));
        let (step, mut steps) = sync::channel::<u64>(1);
        let user = Builder::new()
            .connection("echo", {
                let (provider, connections) = (provider.clone(), connections.clone());
                move |channel| {
                    *connections.borrow_mut() += 1;
                    provider
                        .borrow()
                        .deliver(CounterObserver::NAME, "user", channel);
                }
            })
            .spawn("user", move |startup| async move {
                let echo = startup.service::<CounterObserver>("echo");
                let mut done = 0;
                while let Some(value) = steps.receive().await {
                    echo.call(async |client: counter_observer::Client| client.changed(value).await)
                        .await
                        .unwrap();
                    done += 1;
                }
                assert_eq!(done, 3);
            });
        step.send(1).await.unwrap();
        step.send(2).await.unwrap();
        while log.borrow().len() < 2 {
            yield_now().await;
        }
        assert_eq!(*connections.borrow(), 1);
        provider.borrow().kill();
        provider.replace(Component::spawn("echo", echo(&log)));
        step.send(3).await.unwrap();
        drop(step);
        assert_eq!(user.exit_code().await, 0);
        assert_eq!(*log.borrow(), [1, 2, 3]);
        assert_eq!(*connections.borrow(), 2);
    });
}

#[test]
fn components_finish_when_asked() {
    block_on(async {
        let log = Rc::new(RefCell::new(Vec::new()));
        let service = Component::spawn("echo", echo(&log));
        service.ready().await;
        let client = service.connect::<CounterObserver>().unwrap();
        client.changed(1).await.unwrap();
        let (code, ()) = join(service.terminate(), client.disconnected()).await;
        assert_eq!(code, 0);
        assert_eq!(client.changed(2).await, Err(CallError::Disconnected));
    });
}

#[test]
fn unavailable_services_are_waited_for() {
    block_on(async {
        let log = Rc::new(RefCell::new(Vec::new()));
        let provider = Component::spawn("echo", echo(&log));
        provider.kill();
        let user = Builder::new()
            .service::<CounterObserver>("echo", &provider)
            .spawn("user", |startup| async move {
                let echo = startup.service::<CounterObserver>("echo");
                assert_eq!(
                    echo.client().await.unwrap_err(),
                    CallError::Service(HostError::Unavailable)
                );
                let waiting = time::timeout(Duration::from_millis(200), echo.available());
                assert!(waiting.await.is_err());
            });
        assert_eq!(user.exit_code().await, 0);
    });
}

#[test]
fn generated_types_are_shared() {
    // The error of one crate's client is the error of another one's server.
    let error: CallError<CounterError> = CallError::Service(CounterError::Busy);
    assert_eq!(error.to_string(), "Service(Busy)");
    assert_eq!(CounterError::Busy.to_string(), "CounterError: Busy");
    assert!(matches!(Event::Changed { value: 1 }, Event::Changed { .. }));
    assert_eq!(<Counter as Contract>::NAME, "synordel.example.Counter");
    assert_eq!(counter::Mode::ALL.len(), 2);
}
