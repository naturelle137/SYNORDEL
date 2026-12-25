#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_network::Failure> {
    synordel_network::run(startup).await
}
