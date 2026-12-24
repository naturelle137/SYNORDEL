//! Service and visitor together on the emulated kernel.

use std::time::Duration;

use synordel_contracts::common::{Property, Value};
use synordel_contracts::example::counter::{CounterError, Event, Info, Mode, Reading};
use synordel_contracts::example::{Counter, CounterObserver, counter_observer};
use synordel_hello::{counter, visitor};
use synordel_rt::exec::{block_on, join, yield_now};
use synordel_rt::testing::{Builder, Component};
use synordel_rt::{Access, Memory, sync, time};

#[test]
fn visitor_and_service_work_together() {
    block_on(async {
        let service = Component::spawn("counter", counter);
        service.ready().await;
        let visitor = Builder::new()
            .argument("rounds", Value::Int(0))
            .service::<Counter>("counter", &service)
            .spawn("hello", visitor);
        assert_eq!(visitor.exit_code().await, 0);
        assert_eq!(service.terminate().await, 0);
    });
}

#[test]
fn visitor_fails_without_its_grant() {
    block_on(async {
        let visitor = Component::spawn("hello", visitor);
        assert_eq!(visitor.exit_code().await, 1);
    });
}

#[test]
fn every_kind_of_message_works() {
    block_on(async {
        let service = Component::spawn("counter", counter);
        let client = service.connect::<Counter>().unwrap();
        let mut events = client.events();

        assert_eq!(client.add(5).await, Ok(5));
        assert_eq!(
            client.add(u64::MAX).await.unwrap_err().service(),
            Some(CounterError::Overflow)
        );
        client.hint(Mode::Running).unwrap();
        let info = client.info().await.unwrap();
        let expected = Info {
            name: "counter".into(),
            value: 5,
            tags: vec!["example".into()],
            note: Some("running".into()),
        };
        assert_eq!(info, expected);

        let extra = [Property {
            name: "x".into(),
            value: Value::List(vec![Value::Bool(true), Value::Float(1.5)]),
        }];
        assert_eq!(
            client
                .describe(&Reading::Pair(info), &extra, [3; 32])
                .await
                .unwrap(),
            "counter = 5, 1 properties, 00"
        );

        let memory = Memory::create(4096).unwrap();
        let shared = client
            .share(memory.duplicate(synordel_rt::Rights::SAME).unwrap())
            .await
            .unwrap();
        assert_eq!(shared.value, 5);
        let mapping = memory.map(Access::Read).unwrap();
        assert_eq!(mapping.as_slice_of::<u64>()[0], 5);
        let peer = shared.peer.into_client();
        assert_eq!(peer.add(1).await, Ok(6));

        assert!(matches!(
            events.next().await,
            Some(Event::Changed { value: 5 })
        ));
        assert!(matches!(
            events.next().await,
            Some(Event::Changed { value: 6 })
        ));
    });
}

struct Observer(sync::Sender<u64>);

impl counter_observer::Server for Observer {
    async fn changed(&self, _: &counter_observer::Context, value: u64) {
        self.0.send(value).await.unwrap();
    }
}

#[test]
fn capabilities_travel_both_ways() {
    block_on(async {
        let service = Component::spawn("counter", counter);
        let client = service.connect::<Counter>().unwrap();
        let (sender, mut values) = sync::channel(4);
        let (observer, end) = synordel_contracts::pair::<CounterObserver>().unwrap();
        let serving = synordel_rt::spawn(counter_observer::serve(end, Observer(sender)));
        client.observe(observer).await.unwrap();
        client.add(3).await.unwrap();
        assert_eq!(values.receive().await, Some(3));
        // The service's end of the observer goes away with the service.
        service.kill();
        drop(client);
        assert_eq!(
            time::timeout(Duration::from_secs(60), serving).await,
            Ok(Ok(Ok(())))
        );
    });
}

#[test]
fn slow_requests_do_not_block_others() {
    block_on(async {
        let service = Component::spawn("counter", counter);
        let client = service.connect::<Counter>().unwrap();
        let other = service.connect::<Counter>().unwrap();
        let day = Duration::from_secs(86_400).as_nanos() as u64;
        let start = time::Instant::now();
        let quick = async {
            yield_now().await;
            for _ in 0..10 {
                client.add(1).await.unwrap();
                other.add(1).await.unwrap();
            }
        };
        let slow = time::timeout(Duration::from_millis(500), client.add_later(1, day));
        let (slow, ()) = join(slow, quick).await;
        assert!(slow.is_err());
        assert!(start.elapsed() < Duration::from_secs(60));
        // The abandoned call does not confuse later ones.
        assert_eq!(client.add(0).await, Ok(20));
    });
}
