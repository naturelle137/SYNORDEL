#![cfg_attr(not(unix), no_std, no_main)]

use synordel_display_gop::{Screen, run};
use synordel_rt::{Startup, error};

#[synordel_rt::main]
async fn main(startup: Startup) -> Result<(), synordel_rt::Error> {
    let screen = Screen::from_grants(&startup)
        .inspect_err(|error| error!("the framebuffer cannot be used: {error:?}"))?;
    run(startup, screen).await;
    Ok(())
}
