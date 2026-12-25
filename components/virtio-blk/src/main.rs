#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_virtio_blk::Failure> {
    synordel_virtio_blk::run(startup).await
}
