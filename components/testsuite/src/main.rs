#![cfg_attr(not(unix), no_std, no_main)]

#[synordel_rt::main]
async fn main(startup: synordel_rt::Startup) {
    let code = synordel_testsuite::run(startup).await;
    synordel_rt::entry::exit(code)
}
