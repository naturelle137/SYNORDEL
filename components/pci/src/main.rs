#![cfg_attr(not(unix), no_std, no_main)]

use synordel_pci::{Ecam, run};
use synordel_rt::{Startup, error};

#[synordel_rt::main]
async fn main(startup: Startup) -> Result<(), synordel_rt::Error> {
    let machine =
        Ecam::from_grants(&startup).inspect_err(|_| error!("no access to configuration space"))?;
    run(startup, machine).await;
    Ok(())
}
