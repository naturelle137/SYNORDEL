//! The stack with a simulated adapter whose wire ends at `synordel-netpeer`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::common::Value;
use synordel_contracts::manifest::{ComponentSpec, GrantKind, GrantSpec, Manifest};
use synordel_contracts::network::network_status::{self, Link};
use synordel_contracts::network::nic::{self, NicError};
use synordel_contracts::network::{
    Network, NetworkError, NetworkStatus, Nic, Protocol, connection, network,
};
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings::{self, Setting, SettingsError};
use synordel_contracts::{CallError, Connection, Contract, Subscribers};
use synordel_netpeer::{ECHO, NAME_SERVER, PUBLIC, Peer};
use synordel_rt::exec;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, sleep, timeout};
use synordel_rt::{Access, Channel, Memory};

/// The adapter and the wire behind it.
#[derive(Default)]
struct Wire {
    peer: RefCell<Peer>,
    enabled: Cell<bool>,
    /// Times the adapter was switched on.
    switched_on: Cell<u32>,
    events: RefCell<Option<nic::EventSender>>,
    /// Damages what arrives at the machine.
    damage: Cell<bool>,
    seed: Cell<u32>,
    /// Tasks that serve the connections of the driver.
    driver: RefCell<Vec<exec::CancelOnDrop<()>>>,
}

impl Wire {
    fn random(&self) -> usize {
        let next = self
            .seed
            .get()
            .wrapping_mul(1_103_515_245)
            .wrapping_add(12345);
        self.seed.set(next);
        (next >> 8) as usize
    }

    fn damaged(&self, mut frame: Vec<u8>) -> Vec<u8> {
        match self.random() % 4 {
            0 => frame.truncate(self.random() % frame.len()),
            // Behind the Ethernet header, so that it is still looked at.
            1 | 2 => {
                for _ in 0..1 + self.random() % 8 {
                    let at = 14 + self.random() % (frame.len() - 14);
                    frame[at] ^= self.random() as u8;
                }
            }
            _ => {}
        }
        frame
    }

    fn pump(&self) {
        let frames = self.peer.borrow_mut().poll();
        for mut frame in frames {
            if self.damage.get() {
                frame = self.damaged(frame);
            }
            if let Some(events) = self.events.borrow().as_ref()
                && self.enabled.get()
            {
                let _ = events.received(&frame);
            }
        }
    }
}

struct Driver(Rc<Wire>);

impl nic::Server for Driver {
    async fn info(&self, _: &nic::Context) -> Result<nic::Info, NicError> {
        Ok(nic::Info {
            mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            mtu: 1500,
            link: true,
        })
    }

    async fn set_enabled(&self, _: &nic::Context, enabled: bool) -> Result<(), NicError> {
        self.0.enabled.set(enabled);
        if enabled {
            self.0.switched_on.set(self.0.switched_on.get() + 1);
        }
        Ok(())
    }

    async fn send(&self, _: &nic::Context, frame: Vec<u8>) -> Result<(), NicError> {
        if !self.0.enabled.get() {
            return Err(NicError::Down);
        }
        self.0.peer.borrow_mut().receive(&frame);
        self.0.pump();
        Ok(())
    }
}

#[derive(Default)]
struct Configuration {
    off: Cell<bool>,
    watchers: Subscribers<settings::EventSender>,
}

struct SettingsService(Rc<Configuration>);

impl settings::Server for SettingsService {
    async fn all(&self, _: &settings::Context) -> Vec<Setting> {
        Vec::new()
    }

    async fn get(&self, _: &settings::Context, _: String) -> Result<Value, SettingsError> {
        Ok(Value::Bool(!self.0.off.get()))
    }

    async fn set(&self, _: &settings::Context, _: String, _: Value) -> Result<(), SettingsError> {
        Err(SettingsError::Storage)
    }

    async fn set_locale(&self, _: &settings::Context, _: String) {}
}

impl Configuration {
    fn switch(&self, on: bool) {
        self.off.set(!on);
        let value = Value::Bool(on);
        self.watchers
            .emit(|watcher| watcher.changed("network.enabled", &value));
    }
}

const HOSTS: [&str; 6] = [
    "allowed.test:7/tcp",
    "allowed.test:7/udp",
    "allowed.test:9/tcp",
    "local.test:7/tcp",
    "gone.test:7/tcp",
    "slow.test:7/udp",
];

fn manifest() -> (Memory, usize) {
    let component = |id: &str| ComponentSpec {
        id: id.into(),
        grants: vec![GrantSpec {
            name: "hosts".into(),
            kind: GrantKind::Network,
            hosts: HOSTS.iter().map(|host| (*host).into()).collect(),
            ..GrantSpec::default()
        }],
        ..ComponentSpec::default()
    };
    let manifest = Manifest {
        components: vec![component("app"), component("other")],
        ..Manifest::default()
    };
    let bytes = synordel_idl::wire::to_bytes(manifest).unwrap();
    let memory = Memory::create(bytes.len()).unwrap();
    memory
        .map(Access::ReadWrite)
        .unwrap()
        .write_bytes(0, &bytes)
        .unwrap();
    (memory, bytes.len())
}

struct Machine {
    wire: Rc<Wire>,
    configuration: Rc<Configuration>,
    service: Component,
    _pump: exec::CancelOnDrop<()>,
}

impl Machine {
    fn start(on: bool) -> Machine {
        let wire = Rc::new(Wire::default());
        let configuration = Rc::new(Configuration::default());
        configuration.off.set(!on);
        let (memory, size) = manifest();
        let (of_driver, of_settings) = (wire.clone(), configuration.clone());
        let service = Builder::new()
            .connection("adapter", move |channel: Channel| {
                let connection: Connection<Nic> = channel.into();
                of_driver.enabled.set(false);
                of_driver.events.replace(Some(connection.events()));
                let driver = Driver(of_driver.clone());
                let task = exec::spawn(async move {
                    let _ = nic::serve(connection, driver).await;
                });
                of_driver.driver.borrow_mut().push(task.cancel_on_drop());
            })
            .connection("settings", move |channel: Channel| {
                let connection: Connection<Settings> = channel.into();
                of_settings.watchers.add(connection.events());
                let service = SettingsService(of_settings.clone());
                exec::spawn(async move {
                    let _ = settings::serve(connection, service).await;
                });
            })
            .capability("manifest", memory)
            .argument("manifest.size", Value::Int(size as i64))
            .spawn("network", synordel_network::run);
        let pumped = wire.clone();
        let pump = exec::spawn(async move {
            loop {
                sleep(Duration::from_millis(2)).await;
                pumped.pump();
            }
        });
        Machine {
            wire,
            configuration,
            service,
            _pump: pump.cancel_on_drop(),
        }
    }

    fn status(&self) -> network_status::Client {
        let (client, server) = Channel::create().unwrap();
        self.service.deliver(NetworkStatus::NAME, "shell", server);
        client.into()
    }

    fn network(&self, component: &str) -> network::Client {
        let (client, server) = Channel::create().unwrap();
        self.service.deliver(Network::NAME, component, server);
        client.into()
    }

    async fn wait_for(&self, link: Link) -> network_status::State {
        let status = self.status();
        loop {
            let state = status.state().await.unwrap();
            if state.link == link {
                return state;
            }
            sleep(Duration::from_millis(2)).await;
        }
    }

    fn frames(&self) -> u64 {
        self.wire.peer.borrow().frames
    }
}

fn run<F: Future>(test: F) -> F::Output {
    exec::block_on(async {
        timeout(Duration::from_secs(300), test)
            .await
            .expect("hangs")
    })
}

async fn connect(
    network: &network::Client,
    host: &str,
    port: u16,
    protocol: Protocol,
) -> Result<connection::Client, NetworkError> {
    match network.connect(host, port, protocol).await {
        Ok(end) => Ok(end.into_client()),
        Err(CallError::Service(error)) => Err(error),
        Err(other) => panic!("{other}"),
    }
}

async fn echo(connection: &connection::Client, data: &[u8]) {
    let mut sent = 0;
    while sent < data.len() {
        sent += connection.send(&data[sent..]).await.unwrap() as usize;
    }
    let mut back = Vec::new();
    while back.len() < data.len() {
        let part = connection.receive(64 << 10).await.unwrap();
        assert!(!part.is_empty(), "ended early");
        back.extend(part);
    }
    assert_eq!(back, data);
}

fn refused(result: Result<connection::Client, NetworkError>) -> NetworkError {
    result.map(|_| ()).expect_err("must be refused")
}

#[test]
fn gets_an_address_and_reaches_what_is_named() {
    run(async {
        let machine = Machine::start(true);
        let state = machine.wait_for(Link::Online).await;
        assert_eq!(state.address, "10.0.2.15");
        assert_eq!(state.gateway, "10.0.2.2");
        assert_eq!(state.name_server, NAME_SERVER.to_string());
        let network = machine.network("app");
        let stream = connect(&network, "allowed.test", ECHO, Protocol::Tcp)
            .await
            .unwrap();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
        for part in data.chunks(10_000) {
            echo(&stream, part).await;
        }
        let datagrams = connect(&network, "allowed.test", ECHO, Protocol::Udp)
            .await
            .unwrap();
        echo(&datagrams, b"one datagram").await;
        let error = datagrams.send(&[0; 1473]).await.unwrap_err();
        assert_eq!(error.service(), Some(NetworkError::TooLarge));
    });
}

#[test]
fn reaches_nothing_else() {
    run(async {
        let machine = Machine::start(true);
        machine.wait_for(Link::Online).await;
        let network = machine.network("app");
        machine.wire.peer.borrow_mut().events();
        let literal = PUBLIC.to_string();
        for (host, port, protocol) in [
            // Another name of the same address
            ("other.test", ECHO, Protocol::Tcp),
            (literal.as_str(), ECHO, Protocol::Tcp),
            ("allowed.test", 80, Protocol::Tcp),
            ("allowed.test", 9, Protocol::Udp),
            ("ALLOWED.test", ECHO, Protocol::Tcp),
            ("allowed.test.", ECHO, Protocol::Tcp),
        ] {
            let error = refused(connect(&network, host, port, protocol).await);
            assert_eq!(error, NetworkError::NotGranted, "{host}:{port}");
        }
        // Somebody the manifest does not know.
        let stranger = machine.network("stranger");
        let error = refused(connect(&stranger, "allowed.test", ECHO, Protocol::Tcp).await);
        assert_eq!(error, NetworkError::NotGranted);
        // Not a single question left the machine for any of these.
        let events = machine.wire.peer.borrow_mut().events();
        assert!(events.is_empty(), "{events:?}");

        let error = refused(connect(&network, "local.test", ECHO, Protocol::Tcp).await);
        assert_eq!(error, NetworkError::LocalAddress);
        let error = refused(connect(&network, "gone.test", ECHO, Protocol::Tcp).await);
        assert_eq!(error, NetworkError::Unresolved);
        // Named, but nobody listens there.
        let error = refused(connect(&network, "allowed.test", 9, Protocol::Tcp).await);
        assert_eq!(error, NetworkError::Refused);
    });
}

#[test]
fn off_means_no_frame() {
    run(async {
        let machine = Machine::start(false);
        machine.wait_for(Link::Off).await;
        let network = machine.network("app");
        let error = refused(connect(&network, "allowed.test", ECHO, Protocol::Tcp).await);
        assert_eq!(error, NetworkError::Offline);
        sleep(Duration::from_millis(500)).await;
        assert_eq!((machine.frames(), machine.wire.switched_on.get()), (0, 0));

        machine.configuration.switch(true);
        machine.wait_for(Link::Online).await;
        let stream = connect(&network, "allowed.test", ECHO, Protocol::Tcp)
            .await
            .unwrap();
        echo(&stream, b"hello").await;
        let waiting = stream.receive(100);
        machine.configuration.switch(false);
        // The one who waits learns it.
        let error = waiting.await.unwrap_err();
        assert_eq!(error.service(), Some(NetworkError::Offline));
        machine.wait_for(Link::Off).await;
        let frames = machine.frames();
        drop(stream);
        sleep(Duration::from_millis(500)).await;
        assert_eq!(machine.frames(), frames);
        assert!(!machine.wire.enabled.get());
    });
}

#[test]
fn a_client_cannot_keep_more_than_its_share() {
    run(async {
        let machine = Machine::start(true);
        machine.wait_for(Link::Online).await;
        let network = machine.network("app");
        let mut kept = Vec::new();
        for _ in 0..synordel_network::PER_COMPONENT {
            let stream = connect(&network, "allowed.test", ECHO, Protocol::Udp).await;
            kept.push(stream.unwrap());
        }
        for protocol in [Protocol::Udp, Protocol::Tcp] {
            let error = refused(connect(&network, "allowed.test", ECHO, protocol).await);
            assert_eq!(error, NetworkError::Busy);
        }
        // Another connection of the same component is no way around it.
        let again = machine.network("app");
        let error = refused(connect(&again, "allowed.test", ECHO, Protocol::Udp).await);
        assert_eq!(error, NetworkError::Busy);
        // The share of others is untouched.
        let other = machine.network("other");
        connect(&other, "allowed.test", ECHO, Protocol::Udp)
            .await
            .unwrap();
        kept.pop();
        loop {
            match connect(&network, "allowed.test", ECHO, Protocol::Udp).await {
                Ok(_) => break,
                Err(error) => assert_eq!(error, NetworkError::Busy),
            }
            sleep(Duration::from_millis(5)).await;
        }
        // Attempts that fail give their place back.
        kept.clear();
        for _ in 0..3 * synordel_network::PER_COMPONENT {
            let error = refused(connect(&network, "gone.test", ECHO, Protocol::Tcp).await);
            assert_eq!(error, NetworkError::Unresolved);
        }
    });
}

#[test]
fn a_new_driver_is_taken_over() {
    run(async {
        let machine = Machine::start(true);
        machine.wait_for(Link::Online).await;
        let network = machine.network("app");
        let stream = connect(&network, "allowed.test", ECHO, Protocol::Tcp)
            .await
            .unwrap();
        echo(&stream, b"before").await;
        // The driver ends.
        machine.wire.events.take();
        machine.wire.driver.take();
        let error = stream.receive(100).await.unwrap_err();
        assert_eq!(error.service(), Some(NetworkError::Offline));
        machine.wait_for(Link::Online).await;
        let stream = connect(&network, "allowed.test", ECHO, Protocol::Tcp)
            .await
            .unwrap();
        echo(&stream, b"after").await;
    });
}

#[test]
fn damaged_frames_do_no_harm() {
    run(async {
        for seed in 0..4 {
            let machine = Machine::start(false);
            machine.wire.seed.set(seed);
            // From the first answer of the address server on.
            machine.wire.damage.set(true);
            machine.configuration.switch(true);
            let network = machine.network("app");
            for _ in 0..40 {
                let attempt = async {
                    let stream = connect(&network, "allowed.test", ECHO, Protocol::Udp).await?;
                    let _ = stream.send(b"into the noise").await;
                    Ok::<_, NetworkError>(())
                };
                let _ = timeout(Duration::from_millis(50), attempt).await;
            }
            // Garbage that never was a packet.
            for length in [0, 1, 13, 14, 15, 33, 34, 60, 1514] {
                let garbage: Vec<u8> = (0..length).map(|_| machine.wire.random() as u8).collect();
                if let Some(events) = machine.wire.events.borrow().as_ref() {
                    let _ = events.received(&garbage);
                }
            }
            machine.wire.damage.set(false);
            // Off and on again is a clean start; the service has survived.
            machine.configuration.switch(false);
            machine.wait_for(Link::Off).await;
            machine.configuration.switch(true);
            machine.wait_for(Link::Online).await;
            let stream = connect(&network, "allowed.test", ECHO, Protocol::Tcp)
                .await
                .unwrap();
            echo(&stream, b"still here").await;
        }
    });
}
