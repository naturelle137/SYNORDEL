#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_display_virtio::Failure> {
    synordel_display_virtio::run(startup).await
}
