#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_xhci::Failure> {
    synordel_xhci::run(startup).await
}
