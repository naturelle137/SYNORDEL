//! The component manager, the first component. It turns the manifest
//! (`system/system.toml`) into running components: creates their domains,
//! hands out exactly the declared grants, connects clients to services,
//! restarts what fails and ends everything in the right order.
//!
//! | Module | Content |
//! |---|---|
//! | `manager` | components, connections, launch, start and end of the system |
//! | `supervisor` | life of one instance: start, ready, end, pause, start again |
//! | `devices` | one driver instance for each matching PCI function |
//! | `host` | `synordel.system.Host`, the line to each component |
//! | `control` | `synordel.system.Components`, for the desktop |
//! | `platform`, `kernel` | what all this needs from the machine |
//!
//! Everything above `platform` runs in host tests (`tests/`).
#![no_std]

extern crate alloc;

mod control;
mod devices;
mod host;
mod instance;
mod journal;
mod kernel;
mod manager;
pub mod platform;
mod splash;
mod supervisor;

pub use manager::Manager;

use alloc::boxed::Box;
use synordel_contracts::manifest::Manifest;
use synordel_idl::wire;
use synordel_rt::init::Boot;
use synordel_rt::{bundle, error, exec, info, time};

use platform::End;

/// Bundle entry of the manifest.
const MANIFEST: &str = "system/manifest";
/// `test=system` on the command line: run this component, then end with its
/// result. Only test images contain it.
const TEST_COMPONENT: &str = "testsuite";
const FAILED: i32 = 1;

/// Runs the system. Returns only if it cannot start or at the end of a test.
pub async fn run(boot: Boot) -> i32 {
    let test = boot.option("test") == Some("system");
    let bundle = match bundle::open(&boot.bundle) {
        Ok(bundle) => bundle,
        Err(error) => {
            error!("cannot read the system bundle: {error:?}");
            return FAILED;
        }
    };
    let Some(entry) = bundle.find(MANIFEST) else {
        error!("the system bundle has no {MANIFEST}");
        return FAILED;
    };
    let manifest: Manifest = match wire::from_bytes(entry.data) {
        Ok(manifest) => manifest,
        Err(error) => {
            error!("cannot read {MANIFEST}: {error:?}");
            return FAILED;
        }
    };
    let german = boot
        .option("lang")
        .is_none_or(|lang| !lang.starts_with("en"));
    let splash = splash::Splash::new(&boot);
    let platform = kernel::Kernel::new(boot, bundle);
    let manager = Manager::new(manifest, Box::new(platform), german);

    let started = time::Instant::now();
    manager.boot(|percent| splash.show(percent)).await;
    info!(
        "synordel: all components started after {} ms, {} ms of them in init",
        time::Instant::now().0 / 1_000_000,
        started.elapsed().as_millis()
    );
    let end = match test {
        true => manager.run_to_end(TEST_COMPONENT).await,
        false => None,
    };
    if !test || manager.is_shutting_down() {
        // Everything else happens in tasks, also switching off.
        return core::future::pending().await;
    }
    match end {
        Some(End::Exited(code)) => code,
        Some(end) => {
            error!("{TEST_COMPONENT}: {end}");
            FAILED
        }
        None => {
            error!("cannot start {TEST_COMPONENT}; is this a test image?");
            FAILED
        }
    }
}

/// Runs `future` as a task and forgets it.
fn detach(future: impl Future<Output = ()> + 'static) {
    drop(exec::spawn(future));
}
