#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_e1000e::Failure> {
    synordel_e1000e::run(startup).await
}
