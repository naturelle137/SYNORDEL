//! Small services that run checks inside of themselves.

use alloc::string::String;

use synordel_contracts::startup::host::HostError;
use synordel_contracts::test::Probe;
use synordel_contracts::test::probe::{self, Context};
use synordel_contracts::{CallError, Contract, ServeError};
use synordel_rt::{Incoming, Startup};

use crate::{Outcome, check, own, text};

/// Serves one client with the checks of `R`.
pub async fn serve<R: Checks + Clone>(client: Incoming, checks: R) -> Result<(), ServeError> {
    if client.contract != Probe::NAME {
        return Ok(());
    }
    probe::serve(client.into_end::<Probe>(), Served(checks)).await
}

pub trait Checks {
    fn run(&self, check: &str) -> impl Future<Output = Outcome>;
}

struct Served<R>(R);

impl<R: Checks> probe::Server for Served<R> {
    async fn run(&self, _: &Context, check: String) -> Option<String> {
        self.0.run(&check).await.err()
    }
}

/// Checks from outside, as an outcome.
pub async fn ask(probe: &probe::Client, check: &str) -> Outcome {
    match probe.run(check).await.map_err(text)? {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// `test-poor`: nothing was granted.
pub async fn poor(startup: Startup) {
    startup
        .serve_clients(|client| serve(client, Poor(startup.clone())))
        .await;
}

#[derive(Clone)]
struct Poor(Startup);

impl Checks for Poor {
    async fn run(&self, check: &str) -> Outcome {
        match check {
            "owns" => own::has_no_resources(),
            // Names of services, of grants of others and of nothing.
            "reaches" => {
                for name in ["pci", "display", "components", "log", "host", "x", ""] {
                    let result = self.0.connect::<Probe>(name).await;
                    let refused = matches!(result, Err(CallError::Service(HostError::NotGranted)));
                    check!(refused, "`{name}` is reachable");
                }
                Ok(())
            }
            _ => Err("unknown check".into()),
        }
    }
}

/// `test-circle-1` and `-2`: each connects to the other one before it is
/// ready.
pub async fn circle(startup: Startup, other: u32) {
    let connected = startup.connect::<Probe>("other").await;
    let circle = Circle {
        other: connected.map_err(text),
        number: other,
    };
    startup
        .serve_clients(|client| serve(client, circle.clone()))
        .await;
}

#[derive(Clone)]
struct Circle {
    other: Outcome<probe::Client>,
    number: u32,
}

impl Checks for Circle {
    async fn run(&self, check: &str) -> Outcome {
        let other = self.other.as_ref().map_err(Clone::clone)?;
        match check {
            "around" => ask(other, "here")
                .await
                .map_err(|reason| alloc::format!("circle {}: {reason}", self.number)),
            "here" => Ok(()),
            _ => Err("unknown check".into()),
        }
    }
}
