//! Embeds the wordmark bitmap if the graphics tool has produced it. The
//! loader works without: it then shows the mark and the progress line only.

use std::{env, fs, path::PathBuf};

fn main() {
    let source =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../brand/generated/splash.a8");
    println!("cargo:rerun-if-changed={}", source.display());
    let data = fs::read(&source).unwrap_or_default();
    let target = PathBuf::from(env::var("OUT_DIR").unwrap()).join("splash.a8");
    fs::write(target, data).expect("write splash.a8");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("uefi") {
        // Same sources, same bytes: no link time and no path of this
        // directory in the program.
        println!("cargo:rustc-link-arg-bins=/Brepro");
        println!("cargo:rustc-link-arg-bins=/PDBALTPATH:%_PDB%");
    }
}
