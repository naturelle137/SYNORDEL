//! Client and server core: concurrency, order, limits, misbehaviour of the
//! other side.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use synordel_contracts::common::Property;
use synordel_contracts::example::Counter;
use synordel_contracts::example::counter::{
    self, Client, Context, CounterError, Event, Info, Mode, Reading, ServerEnd, ShareResult,
};
use synordel_contracts::{CallError, ClientEnd, Connection, Contract, ServeError};
use synordel_idl::wire::Header;
use synordel_idl::{DecodeError, EncodeError, MAX_IN_FLIGHT};
use synordel_sys::exec::{block_on, join, join_all, select, spawn, yield_now};
use synordel_sys::sync::Notify;
use synordel_sys::time::{sleep, timeout};
use synordel_sys::{Channel, Memory, thread};

/// Records what happens. `add_later` waits until `release` instead of a time.
#[derive(Default)]
struct Probe {
    log: RefCell<Vec<String>>,
    running: Cell<usize>,
    most: Cell<usize>,
    release: Notify,
    released: Cell<bool>,
}

impl counter::Server for Probe {
    async fn info(&self, _: &Context) -> Info {
        Info {
            name: "x".repeat(70_000),
            ..Info::default()
        }
    }

    async fn add(&self, cx: &Context, amount: u64) -> Result<u64, CounterError> {
        self.log.borrow_mut().push(format!("add {amount}"));
        for value in 0..amount {
            let _ = cx.events.changed(value);
        }
        Ok(amount)
    }

    async fn add_later(&self, _: &Context, amount: u64, _: u64) -> Result<u64, CounterError> {
        self.log.borrow_mut().push(format!("start {amount}"));
        self.running.set(self.running.get() + 1);
        self.most.set(self.most.get().max(self.running.get()));
        while !self.released.get() {
            self.release.notified().await;
        }
        self.running.set(self.running.get() - 1);
        self.log.borrow_mut().push(format!("end {amount}"));
        Ok(amount)
    }

    async fn describe(&self, cx: &Context, _: Reading, _: Vec<Property>, _: [u8; 32]) -> String {
        cx.closed().await;
        self.log.borrow_mut().push("closed".into());
        String::new()
    }

    async fn share(&self, _: &Context, _: Memory) -> Result<ShareResult, CounterError> {
        Err(CounterError::Busy)
    }

    async fn observe(
        &self,
        _: &Context,
        _: ClientEnd<synordel_contracts::example::CounterObserver>,
    ) {
    }

    async fn hint(&self, _: &Context, mode: Mode) {
        self.log.borrow_mut().push(format!("{mode:?}"));
    }
}

impl Probe {
    fn release(&self) {
        self.released.set(true);
        self.release.notify_all();
    }
}

fn start() -> (
    Client,
    Rc<Probe>,
    synordel_sys::exec::JoinHandle<Result<(), ServeError>>,
) {
    let (client, server) = counter::pair().unwrap();
    let probe = Rc::new(Probe::default());
    let task = spawn(counter::serve(server, probe.clone()));
    (client, probe, task)
}

#[test]
fn oneway_messages_keep_their_place() {
    block_on(async {
        let (client, probe, _) = start();
        client.hint(Mode::Running).unwrap();
        client.add(0).await.unwrap();
        client.hint(Mode::Idle).unwrap();
        client.hint(Mode::Running).unwrap();
        client.add(1).await.unwrap();
        assert_eq!(
            *probe.log.borrow(),
            ["Running", "add 0", "Idle", "Running", "add 1"]
        );
    });
}

#[test]
fn requests_in_flight_are_bounded() {
    block_on(async {
        let (client, probe, _) = start();
        let count = MAX_IN_FLIGHT + 20;
        let calls = join_all((0..count).map(|index| client.add_later(index as u64, 0)));
        let release = async {
            while probe.running.get() < MAX_IN_FLIGHT {
                yield_now().await;
            }
            sleep(Duration::from_millis(5)).await;
            assert_eq!(probe.running.get(), MAX_IN_FLIGHT);
            probe.release();
        };
        let (results, ()) = join(calls, release).await;
        assert!(
            results
                .iter()
                .enumerate()
                .all(|(index, r)| *r == Ok(index as u64))
        );
        assert_eq!(probe.most.get(), MAX_IN_FLIGHT);
    });
}

#[test]
fn a_blocked_request_does_not_stop_its_connection() {
    block_on(async {
        let (client, probe, _) = start();
        let slow = spawn({
            let client = client.clone();
            async move { client.add_later(1, 0).await }
        });
        for _ in 0..100 {
            assert_eq!(client.add(0).await, Ok(0));
        }
        assert!(!slow.is_finished());
        probe.release();
        assert_eq!(slow.await, Ok(Ok(1)));
    });
}

#[test]
fn accepted_requests_finish_without_their_client() {
    block_on(async {
        let (client, probe, task) = start();
        let abandoned = timeout(Duration::from_millis(5), client.add_later(9, 0)).await;
        assert!(abandoned.is_err());
        drop(client);
        yield_now().await;
        assert!(!task.is_finished());
        probe.release();
        assert_eq!(task.await, Ok(Ok(())));
        assert_eq!(*probe.log.borrow(), ["start 9", "end 9"]);
    });
}

#[test]
fn handlers_learn_that_the_client_is_gone() {
    block_on(async {
        let (client, probe, task) = start();
        let waiting = client.describe(&Reading::None, &[], [0; 32]);
        assert!(timeout(Duration::from_millis(5), waiting).await.is_err());
        drop(client);
        assert_eq!(task.await, Ok(Ok(())));
        assert_eq!(*probe.log.borrow(), ["closed"]);
    });
}

#[test]
fn all_waiters_learn_that_the_server_is_gone() {
    block_on(async {
        let (client, _, task) = start();
        let mut events = client.events();
        let waiting = join(
            join_all((0..3).map(|_| client.add_later(1, 0))),
            join(events.next(), client.disconnected()),
        );
        let (results, ()) = join(waiting, async {
            sleep(Duration::from_millis(5)).await;
            task.cancel();
        })
        .await;
        let (calls, (event, ())) = results;
        assert_eq!(calls, [const { Err(CallError::Disconnected) }; 3]);
        assert!(event.is_none());
        assert!(client.is_disconnected());
        assert_eq!(client.add(1).await, Err(CallError::Disconnected));
        assert_eq!(client.hint(Mode::Idle), Err(CallError::Disconnected));
    });
}

#[test]
fn events_and_replies_share_the_channel() {
    block_on(async {
        let (client, _, _) = start();
        let mut events = client.events();
        // The events arrive before the reply and wait for their reader.
        assert_eq!(client.add(500).await, Ok(500));
        for expected in 0..500 {
            let Some(Event::Changed { value }) = events.next().await else {
                panic!("stream ended");
            };
            assert_eq!(value, expected);
        }
        assert_eq!(client.lost_events(), 0);
    });
}

#[test]
fn nobody_reading_events_costs_no_memory_without_bound() {
    block_on(async {
        let (client, _, _) = start();
        for _ in 0..4 {
            client.add(1000).await.unwrap();
        }
        // The oldest were given up, the newest are there.
        assert_eq!(client.lost_events(), 4000 - 1024);
        assert!(matches!(
            client.events().next().await,
            Some(Event::Changed { value: 976 })
        ));
    });
}

/// Whoever only calls and never takes the events still has to notice that the
/// connection is dead, or would never look for a new one.
#[test]
fn unread_events_do_not_hide_a_dead_server() {
    block_on(async {
        let (client, server) = synordel_contracts::pair::<Counter>().unwrap();
        let connection: Connection<Counter> = server.into();
        let client = client.into_client();
        connection.events().changed(1).unwrap();
        drop(connection);
        // The event is still worth reading.
        assert!(!client.is_disconnected());
        assert!(client.as_ref().is_abandoned());
        assert_eq!(client.add(1).await, Err(CallError::Disconnected));
        assert!(client.is_disconnected());
        assert!(matches!(
            client.events().next().await,
            Some(Event::Changed { value: 1 })
        ));
    });
}

#[test]
fn repeated_waiting_does_not_pile_up() {
    block_on(async {
        let (client, _, _) = start();
        let mut events = client.events();
        for _ in 0..1000 {
            select(events.next(), yield_now()).await;
        }
        client.add(1).await.unwrap();
        assert!(events.next().await.is_some());
    });
}

#[test]
fn oversized_values_are_errors_on_both_sides() {
    block_on(async {
        let (client, _, _) = start();
        // The server's result does not fit into a message.
        assert_eq!(client.info().await, Err(CallError::NoResult));
        let text = Reading::Text("x".repeat(70_000));
        assert_eq!(
            client.describe(&text, &[], [0; 32]).await,
            Err(CallError::Encode(EncodeError::TooLarge))
        );
        assert_eq!(client.add(1).await, Ok(1));
    });
}

#[test]
fn blocking_calls_mix_with_asynchronous_ones() {
    let (client, server) = synordel_contracts::pair::<Counter>().unwrap();
    let server = thread::spawn("server", move || {
        block_on(counter::serve(server, Probe::default()))
    })
    .unwrap();
    block_on(async {
        let client = client.into_client();
        // Pending for ever, as nobody releases it.
        let mut slow = Box::pin(client.add_later(1, 0));
        select(&mut slow, sleep(Duration::from_millis(5))).await;
        for value in 0..50 {
            assert_eq!(client.add_sync(value % 3), Ok(value % 3));
        }
        assert_eq!(
            client.share_sync(Memory::create(1).unwrap()).unwrap_err(),
            CallError::Service(CounterError::Busy)
        );
        assert!(timeout(Duration::from_millis(5), &mut slow).await.is_err());
        let mut events = client.events();
        assert!(matches!(
            events.next().await,
            Some(Event::Changed { value: 0 })
        ));
    });
    // `add_later` was never released, so the server is still waiting for it.
    let observed = server.thread().observe().unwrap();
    assert_eq!(observed & synordel_sys::signals::TERMINATED, 0);
}

/// Sends raw bytes to a real server and returns how it ended.
fn attack(bytes: &[u8], handles: usize) -> Result<(), ServeError> {
    block_on(async {
        let (client, server) = Channel::create().unwrap();
        let mut extra = (0..handles)
            .map(|_| Memory::create(1).unwrap().into())
            .collect();
        client.write(bytes, &mut extra).unwrap();
        let task = spawn(counter::serve(ServerEnd::from(server), Probe::default()));
        yield_now().await;
        yield_now().await;
        drop(client);
        task.await.unwrap()
    })
}

fn request(transaction: u32, ordinal: u32, body: &[u8]) -> Vec<u8> {
    let header = [transaction, ordinal, Counter::ID, 0];
    let mut bytes: Vec<u8> = header
        .iter()
        .flat_map(|field| field.to_le_bytes())
        .collect();
    bytes.extend(body);
    bytes
}

#[test]
fn malformed_requests_end_the_connection() {
    let malformed = |error| Err(ServeError::Malformed(error));
    assert_eq!(attack(&request(1, 2, &[0; 8]), 0), Ok(()));
    assert_eq!(attack(&[], 0), malformed(DecodeError::Truncated));
    assert_eq!(
        attack(&request(1, 2, &[0; 7]), 0),
        malformed(DecodeError::Truncated)
    );
    assert_eq!(
        attack(&request(1, 2, &[0; 9]), 0),
        malformed(DecodeError::TrailingData)
    );
    assert_eq!(
        attack(&request(1, 2, &[0; 8]), 1),
        malformed(DecodeError::TrailingData)
    );
    assert_eq!(
        attack(&request(1, 5, &[]), 0),
        malformed(DecodeError::MissingHandle)
    );
    // A method without a transaction, a oneway message with one, an event.
    for bytes in [
        request(0, 2, &[0; 8]),
        request(1, 7, &[0; 4]),
        request(0, 0x8000_0001, &[0; 8]),
    ] {
        assert_eq!(attack(&bytes, 0), malformed(DecodeError::BadHeader));
    }
    let mut foreign = request(1, 2, &[0; 8]);
    foreign[8] ^= 1;
    assert_eq!(attack(&foreign, 0), malformed(DecodeError::BadHeader));
}

#[test]
fn unknown_methods_are_reported() {
    block_on(async {
        let (client, server) = Channel::create().unwrap();
        spawn(counter::serve(ServerEnd::from(server), Probe::default()));
        client
            .write(&request(0, 99, b"future oneway"), &mut Vec::new())
            .unwrap();
        client
            .write(&request(7, 99, b"future method"), &mut Vec::new())
            .unwrap();
        let reply = Header::read(&client.receive().await.unwrap().bytes).unwrap();
        assert_eq!((reply.transaction, reply.status), (7, 2));
    });
}

#[test]
fn malformed_answers_disconnect_the_client() {
    block_on(async {
        let answers: [&dyn Fn(u32) -> Vec<u8>; 5] = [
            &|_| vec![1, 2, 3],
            &|id| request(id, 2, &[0; 3]),
            &|id| request(id, 3, &[0; 8]),
            &|_| request(0, 2, &[0; 8]),
            &|id| {
                let mut bytes = request(id, 2, &[9, 0, 0, 0]);
                bytes[12] = 1;
                bytes
            },
        ];
        for answer in answers {
            let (client, server) = Channel::create().unwrap();
            let client = Client::from_channel(client);
            let (result, ()) = join(client.add(1), async {
                let request = server.receive().await.unwrap();
                let id = Header::read(&request.bytes).unwrap().transaction;
                server.write(&answer(id), &mut Vec::new()).unwrap();
            })
            .await;
            assert!(matches!(
                result,
                Err(CallError::Decode(_) | CallError::Disconnected)
            ));
            assert!(client.is_disconnected());
        }
    });
}

#[test]
fn a_client_can_move_to_another_executor() {
    let (client, server) = counter::pair().unwrap();
    let server = thread::spawn("server", move || {
        block_on(counter::serve(server, Probe::default()))
    });
    assert_eq!(block_on(client.add(1)), Ok(1));
    assert_eq!(block_on(client.add(2)), Ok(2));
    let channel = client.try_into_channel().unwrap_err();
    // Unread events would get lost.
    block_on(async {
        for _ in 0..3 {
            channel.events().next().await.unwrap();
        }
    });
    let channel = channel.try_into_channel().unwrap();
    drop(channel);
    assert_eq!(server.unwrap().join_blocking(), Ok(Ok(())));
}

#[test]
fn event_senders_outlive_the_connection_safely() {
    block_on(async {
        let (client, server) = synordel_contracts::pair::<Counter>().unwrap();
        let connection: Connection<Counter> = server.into();
        let events = connection.events();
        let task = spawn(counter::serve(connection.clone(), Probe::default()));
        events.changed(1).unwrap();
        drop(client);
        task.await.unwrap().unwrap();
        assert!(connection.is_closed());
        assert_eq!(events.changed(2), Err(CallError::Disconnected));
    });
}
