#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(boot: synordel_rt::init::Boot) {
    let code = synordel_init::run(boot).await;
    // Core notices the end and leaves the test machine with this result.
    synordel_rt::entry::exit(code)
}
