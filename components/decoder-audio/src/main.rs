#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) {
    synordel_decoder_audio::run(startup).await;
}
