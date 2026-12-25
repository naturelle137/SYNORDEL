//! `test-reach`: what a grant of kind `network` reaches in the running system,
//! and what ending the driver or the stack breaks. Its hosts are those of
//! `system/test-network.toml`; the other end is `tools/netpeer`
//! (`tests/system/network.steps`).

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;
use core::time::Duration;

use synordel_contracts::components::Components;
use synordel_contracts::components::components;
use synordel_contracts::network::{Network, NetworkError, Protocol, connection};
use synordel_rt::exec;
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Service, Startup, error, info};

use crate::{Outcome, check, text};

const PATIENCE: Duration = Duration::from_secs(30);
const ECHO: u16 = 7;

async fn connect(
    network: &Service<Network>,
    host: &str,
    port: u16,
    protocol: Protocol,
) -> Outcome<Result<connection::Client, NetworkError>> {
    let client = network.client().await.map_err(text)?;
    let answer = timeout(PATIENCE, client.connect(host, port, protocol));
    match answer.await.map_err(|_| "the connection does not end")? {
        Ok(end) => Ok(Ok(end.into_client())),
        Err(error) => match error.service() {
            Some(error) => Ok(Err(error)),
            None => Err(format!("{host}: {error:?}")),
        },
    }
}

async fn echo(connection: &connection::Client, word: &[u8]) -> Outcome {
    connection.send(word).await.map_err(text)?;
    let mut answer = Vec::new();
    while answer.len() < word.len() {
        let more = timeout(PATIENCE, connection.receive(512)).await;
        let more = more.map_err(|_| "no echo")?.map_err(text)?;
        check!(!more.is_empty(), "closed after {} bytes", answer.len());
        answer.extend_from_slice(&more);
    }
    check!(answer == word, "another answer: {answer:?}");
    Ok(())
}

/// Connects and gets its echo, also while the system comes back.
async fn reach(network: &Service<Network>) -> Outcome<connection::Client> {
    let start = Instant::now();
    loop {
        let tried = async {
            let connection = connect(network, "allowed.test", ECHO, Protocol::Tcp).await?;
            let connection = connection.map_err(text)?;
            echo(&connection, b"hello").await?;
            Ok::<_, alloc::string::String>(connection)
        };
        match tried.await {
            Ok(connection) => return Ok(connection),
            Err(reason) => check!(start.elapsed() < PATIENCE, "{reason}"),
        }
        sleep(Duration::from_millis(50)).await;
    }
}

async fn named_host(network: &Service<Network>) -> Outcome {
    reach(network).await?;
    let connection = connect(network, "allowed.test", ECHO, Protocol::Udp).await?;
    echo(&connection.map_err(text)?, b"datagram").await
}

async fn nothing_else(network: &Service<Network>) -> Outcome {
    use Protocol::Tcp;
    let refused = [
        // Another name of the same address, the address itself, another port.
        ("other.test", ECHO, NetworkError::NotGranted),
        ("203.0.113.10", ECHO, NetworkError::NotGranted),
        ("allowed.test", 8, NetworkError::NotGranted),
        // Named, but it stands for an address of the home network.
        ("local.test", ECHO, NetworkError::LocalAddress),
    ];
    for (host, port, expected) in refused {
        let got = connect(network, host, port, Tcp).await?.map(drop);
        check!(got == Err(expected), "{host}:{port}: {got:?}");
    }
    Ok(())
}

/// Ends `victim` while a connection is busy: that connection breaks, and soon
/// there is a new one.
async fn survives(
    network: &Service<Network>,
    control: &components::Client,
    victim: &str,
) -> Outcome {
    let busy = reach(network).await?;
    let broken = Rc::new(Cell::new(false));
    let report = broken.clone();
    exec::spawn(async move {
        while echo(&busy, &[7; 1000]).await.is_ok() {}
        report.set(true);
    });
    sleep(Duration::from_millis(100)).await;
    check!(!broken.get(), "broken before the end of {victim}");
    control.terminate(victim).await.map_err(text)?;
    let start = Instant::now();
    while !broken.get() {
        check!(
            start.elapsed() < PATIENCE,
            "the connection has survived the end of {victim}"
        );
        sleep(Duration::from_millis(10)).await;
    }
    reach(network).await?;
    Ok(())
}

pub async fn run(startup: Startup) {
    let control = match startup.connect::<Components>("components").await {
        Ok(control) => control,
        Err(error) => return error!("no connection to the component manager: {error}"),
    };
    startup.ready();
    let network = startup.service::<Network>("hosts");
    let report = |name: &str, result: Outcome| match result {
        Ok(()) => info!("test network::{name} ... ok"),
        Err(reason) => info!("test network::{name} ... FAILED: {reason}"),
    };
    // Still blocked from before a restart: nothing to probe, only to wait.
    // Offline until the network is up and knows who is blocked.
    let start = Instant::now();
    loop {
        match connect(&network, "allowed.test", ECHO, Protocol::Tcp).await {
            Ok(Err(NetworkError::Blocked)) => return hold(&network).await,
            Ok(Err(NetworkError::Offline)) if start.elapsed() < PATIENCE => {
                sleep(Duration::from_millis(50)).await;
            }
            _ => break,
        }
    }
    report("named_host", named_host(&network).await);
    report("nothing_else", nothing_else(&network).await);
    for victim in ["e1000e", "network"] {
        let result = survives(&network, &control, victim).await;
        report(&format!("end_of_{victim}"), result);
    }
    info!("reach: done");
    flood(&network).await;
    hold(&network).await;
}

/// Thousands of hosts that are not granted: each is refused and counted, and
/// none pushes out what the system knows about others.
async fn flood(network: &Service<Network>) {
    for index in 0..2000 {
        let host = format!("flood-{index}.test");
        let answer = connect(network, &host, ECHO, Protocol::Tcp).await;
        if !matches!(answer, Ok(Err(NetworkError::NotGranted))) {
            return error!("reach: {host} was not refused");
        }
    }
    info!("reach: flooded");
}

/// Keeps one connection for the user to end, and takes a new one after that,
/// unless its access has been taken away.
async fn hold(network: &Service<Network>) {
    let mut told = false;
    loop {
        match connect(network, "allowed.test", ECHO, Protocol::Tcp).await {
            Ok(Ok(connection)) => {
                if echo(&connection, b"held").await.is_ok() {
                    told = false;
                    info!("reach: holding");
                    // Nothing more comes: whatever ends this wait ends it all.
                    let _ = connection.receive(16).await;
                    info!("reach: held connection ended");
                }
            }
            Ok(Err(NetworkError::Blocked)) if !told => {
                told = true;
                info!("reach: access taken away");
            }
            _ => {}
        }
        sleep(Duration::from_millis(500)).await;
    }
}
