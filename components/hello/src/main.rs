//! One program for two components of the manifest: `counter` is the service,
//! every other id a visitor with a grant `counter`.
#![cfg_attr(not(unix), no_std, no_main)]

use synordel_rt::Startup;

#[synordel_rt::main]
async fn main(startup: Startup) -> Result<(), synordel_hello::VisitError> {
    if startup.component() == "counter" {
        synordel_hello::counter(startup).await;
        return Ok(());
    }
    synordel_hello::visitor(startup).await
}
