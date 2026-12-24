//! Places inside the repository.

use std::env;
use std::path::PathBuf;

/// Root of the checkout.
pub fn root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().expect("xtask has a parent").to_owned()
}

/// Cargo's target directory. Every artefact lives below it, so that several
/// checkouts or target directories never disturb each other.
pub fn target() -> PathBuf {
    match env::var_os("CARGO_TARGET_DIR") {
        Some(directory) => root().join(directory),
        None => root().join("target"),
    }
}

/// Images, stripped programs, logs of test runs.
pub fn output() -> PathBuf {
    target().join("synordel")
}

/// The interactive virtual machine with its persistent data disk. Not below
/// `target`: `cargo clean` must not delete user data.
pub fn machine() -> PathBuf {
    match env::var_os("SYNORDEL_VM_DIR") {
        Some(directory) => PathBuf::from(directory),
        None => root().join("build/vm"),
    }
}
