#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) -> Result<(), synordel_appkit::Failure> {
    synordel_object_space::run(startup).await
}
