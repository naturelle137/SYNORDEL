//! The clock component between a simulated network and a simulated server.
//! The host clock cannot be set, so only answers that agree with it confirm.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use synordel_contracts::network::connection;
use synordel_contracts::network::network_status::{self, Link};
use synordel_contracts::network::time_sync::{self, Source};
use synordel_contracts::network::{
    Connection as Stream, Network, NetworkError, NetworkStatus, Protocol, TimeSync, network,
};
use synordel_contracts::{Connection, Contract};
use synordel_idl::ClientEnd;
use synordel_rt::exec;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time::{Duration, sleep, unix_time};
use synordel_rt::{Authority, Channel, Handle, raw};

const SECOND: i64 = 1_000_000_000;

#[derive(Default)]
struct Server {
    /// Seconds the server is ahead of this machine.
    ahead: Cell<i64>,
    asked: RefCell<Vec<(String, u16, Protocol)>>,
    questions: Cell<u32>,
}

struct Network_(Rc<Server>);

impl network::Server for Network_ {
    async fn connect(
        &self,
        _: &network::Context,
        host: String,
        port: u16,
        protocol: Protocol,
    ) -> Result<ClientEnd<Stream>, NetworkError> {
        self.0.asked.borrow_mut().push((host, port, protocol));
        let (client, server) = synordel_idl::pair::<Stream>().unwrap();
        let end = server.into_connection();
        let time = TimeServer {
            server: self.0.clone(),
            cookie: Cell::default(),
        };
        exec::spawn(async move {
            let _ = connection::serve(end, time).await;
        });
        Ok(client)
    }
}

struct TimeServer {
    server: Rc<Server>,
    cookie: Cell<[u8; 8]>,
}

impl connection::Server for TimeServer {
    async fn send(&self, _: &connection::Context, data: Vec<u8>) -> Result<u32, NetworkError> {
        self.cookie.set(data[40..48].try_into().unwrap());
        self.server.questions.set(self.server.questions.get() + 1);
        Ok(data.len() as u32)
    }

    async fn receive(&self, _: &connection::Context, _: u32) -> Result<Vec<u8>, NetworkError> {
        let seconds = unix_time() / SECOND + self.server.ahead.get() + 2_208_988_800;
        let mut answer = vec![0; 48];
        answer[0] = 0x24;
        answer[1] = 1;
        answer[24..32].copy_from_slice(&self.cookie.get());
        answer[40..44].copy_from_slice(&(seconds as u32).to_be_bytes());
        // Within the second, so that the step stays small.
        let fraction = ((unix_time() % SECOND) << 32) / SECOND;
        answer[44..48].copy_from_slice(&(fraction as u32).to_be_bytes());
        Ok(answer)
    }
}

struct Status(Rc<Cell<bool>>);

impl network_status::Server for Status {
    async fn state(&self, _: &network_status::Context) -> network_status::State {
        network_status::State {
            link: if self.0.get() {
                Link::Online
            } else {
                Link::Down
            },
            address: String::new(),
            gateway: String::new(),
            name_server: String::new(),
        }
    }
}

fn start(server: &Rc<Server>, online: bool) -> Component {
    let of_server = server.clone();
    let online = Rc::new(Cell::new(online));
    let authority = Authority::from(Handle::from_raw(raw::host::create_authority(u32::MAX)));
    Builder::new()
        .capability("clock", authority)
        .connection("server", move |channel: Channel| {
            let end: Connection<Network> = channel.into();
            let network = Network_(of_server.clone());
            exec::spawn(async move {
                let _ = network::serve(end, network).await;
            });
        })
        .connection("status", move |channel: Channel| {
            let end: Connection<NetworkStatus> = channel.into();
            let status = Status(online.clone());
            exec::spawn(async move {
                let _ = network_status::serve(end, status).await;
            });
        })
        .spawn("time", synordel_time::run)
}

async fn state(service: &Component) -> time_sync::State {
    let (client, server) = Channel::create().unwrap();
    service.deliver(TimeSync::NAME, "shell", server);
    let client: time_sync::Client = client.into();
    client.state().await.unwrap()
}

#[test]
fn an_agreeing_server_confirms_the_clock() {
    exec::block_on(async {
        let server = Rc::new(Server::default());
        let service = start(&server, true);
        while state(&service).await.source != Source::Network {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(state(&service).await.server, synordel_time::SERVER);
        assert_eq!(
            *server.asked.borrow(),
            [(synordel_time::SERVER.into(), 123, Protocol::Udp)]
        );
    });
}

#[test]
fn an_implausible_time_is_not_taken() {
    exec::block_on(async {
        let server = Rc::new(Server::default());
        server.ahead.set(30 * 24 * 3600);
        let service = start(&server, true);
        while server.questions.get() == 0 {
            sleep(Duration::from_millis(5)).await;
        }
        sleep(Duration::from_millis(50)).await;
        let state = state(&service).await;
        assert_eq!((state.source, state.synced), (Source::Machine, 0));
    });
}

#[test]
fn without_a_network_nothing_is_asked() {
    exec::block_on(async {
        let server = Rc::new(Server::default());
        let service = start(&server, false);
        sleep(Duration::from_millis(100)).await;
        assert_eq!(state(&service).await.source, Source::Machine);
        assert!(server.asked.borrow().is_empty());
    });
}
