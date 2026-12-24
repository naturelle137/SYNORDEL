//! Linker settings of the kernel image. Kept here so that a plain
//! `cargo build -p synordel-core --target x86_64-unknown-none` is enough.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=link.ld");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo");
    for arg in [
        &format!("-T{dir}/link.ld"),
        // The target defaults to static-pie; Core has one fixed address.
        "--no-pie",
        "-zmax-page-size=4096",
        "-znoexecstack",
        "--build-id=none",
    ] {
        println!("cargo:rustc-link-arg-bins={arg}");
    }
}
