//! Sets the clock from one time server, with SNTP, and says where the time
//! comes from (`contracts/network.sidl`, `TimeSync`).
//!
//! Grants: `clock` (authority to set it), `server` (the one host it may
//! reach), `status` (whether the network is there). It asks when the machine
//! gets online and every hour after that; `sntp` says which answers count.
#![no_std]

extern crate alloc;

pub mod sntp;

use alloc::rc::Rc;
use core::cell::RefCell;

use synordel_contracts::network::network_status::Link;
use synordel_contracts::network::time_sync::{self, Source, State};
use synordel_contracts::network::{Network, NetworkStatus, Protocol, TimeSync};
use synordel_contracts::{Connection, Subscribers};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Notify;
use synordel_rt::system::set_clock;
use synordel_rt::time::{Duration, Instant, sleep, timeout, unix_time};
use synordel_rt::{Authority, Service, Startup, info, random, warn};

pub const SERVER: &str = "ptbtime1.ptb.de";
const PORT: u16 = 123;

/// Between two questions.
const AGAIN: Duration = Duration::from_secs(3600);
/// Pause after a question without an answer, doubled up to the last.
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(300);
/// Wait for one answer.
const PATIENCE: Duration = Duration::from_secs(3);
/// Smaller differences are left as they are.
const EXACT: i64 = 250_000_000;

/// Why the component cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

struct Core {
    state: RefCell<State>,
    watchers: Subscribers<time_sync::EventSender>,
    online: core::cell::Cell<bool>,
    /// The network has come or gone.
    changed: Notify,
}

struct Served(Rc<Core>);

impl time_sync::Server for Served {
    async fn state(&self, _: &time_sync::Context) -> State {
        self.0.state.borrow().clone()
    }
}

async fn follow_status(core: &Core, status: Service<NetworkStatus>) -> core::convert::Infallible {
    loop {
        if let Ok(client) = status.available().await {
            let mut events = client.events();
            let mut link = client.state().await.map(|state| state.link).ok();
            while let Some(now) = link {
                let online = now == Link::Online;
                if core.online.replace(online) != online {
                    core.changed.notify_one();
                }
                link = events.next().await.map(|event| match event {
                    synordel_contracts::network::network_status::Event::Changed { state } => {
                        state.link
                    }
                });
            }
            core.online.set(false);
        }
        sleep(Duration::from_millis(200)).await;
    }
}

/// One question and its answer; returns the server's time as of now.
async fn ask(network: &Service<Network>) -> Option<i64> {
    let client = network.client().await.ok()?;
    let connection = match client.connect(SERVER, PORT, Protocol::Udp).await {
        Ok(end) => end.into_client(),
        Err(error) => {
            info!("the time server cannot be reached: {error}");
            return None;
        }
    };
    let cookie = random::bytes();
    let asked = Instant::now();
    connection.send(&sntp::request(cookie)).await.ok()?;
    let answer = timeout(PATIENCE, connection.receive(512)).await;
    let answer = match answer {
        Ok(Ok(answer)) => answer,
        _ => {
            info!("the time server does not answer");
            return None;
        }
    };
    // Half of the way there and back has passed since the server wrote it.
    let way = asked.elapsed().as_nanos() as i64 / 2;
    match sntp::parse(&answer, cookie) {
        Ok(time) => Some(time.saturating_add(way)),
        Err(refusal) => {
            warn!("the answer of the time server is refused: {refusal:?}");
            None
        }
    }
}

/// Sets the clock if the answer may; true if the time is now confirmed.
fn apply(core: &Core, clock: &Authority, time: i64) -> bool {
    let now = unix_time();
    if sntp::check(now, time).is_err() {
        warn!(
            "the clock is not set: a step of {} s is implausible",
            (time - now) / 1_000_000_000
        );
        return false;
    }
    let step = time - now;
    if step.abs() > EXACT {
        if let Err(error) = set_clock(clock, time as u64) {
            warn!("the clock cannot be set: {error:?}");
            return false;
        }
        info!("clock set from {SERVER} ({:+} s)", step / 1_000_000_000);
    } else {
        info!("clock confirmed by {SERVER}");
    }
    let state = {
        let mut state = core.state.borrow_mut();
        state.source = Source::Network;
        state.synced = time;
        state.clone()
    };
    core.watchers.emit(|watcher| watcher.changed(&state));
    true
}

async fn keep(core: &Core, clock: Authority, network: Service<Network>) -> Failure {
    let mut retry = FIRST_RETRY;
    loop {
        while !core.online.get() {
            core.changed.notified().await;
            retry = FIRST_RETRY;
        }
        let confirmed = match ask(&network).await {
            Some(time) => apply(core, &clock, time),
            None => false,
        };
        let pause = if confirmed {
            retry = FIRST_RETRY;
            AGAIN
        } else {
            let pause = retry;
            retry = (retry * 2).min(LAST_RETRY);
            pause
        };
        // Sooner if the network comes back.
        select(sleep(pause), core.changed.notified()).await;
    }
}

pub async fn run(startup: Startup) -> Result<(), Failure> {
    let clock = startup
        .take::<Authority>("clock")
        .map_err(|_| Failure("no authority to set the clock"))?;
    let core = Rc::new(Core {
        state: RefCell::new(State {
            source: Source::Machine,
            server: SERVER.into(),
            synced: 0,
        }),
        watchers: Subscribers::default(),
        online: false.into(),
        changed: Notify::new(),
    });
    let serve = startup.serve_clients(|client| {
        let connection: Connection<TimeSync> = client.into_end::<TimeSync>().into();
        core.watchers.add(connection.events());
        time_sync::serve(connection, Served(core.clone()))
    });
    let status = follow_status(&core, startup.service::<NetworkStatus>("status"));
    let work = keep(&core, clock, startup.service::<Network>("server"));
    match select(serve, select(status, work)).await {
        Either::First(()) => Ok(()),
        Either::Second(_) => Err(Failure("the clock is no longer kept")),
    }
}
