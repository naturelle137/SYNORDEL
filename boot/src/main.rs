//! UEFI loader, see `README.md`.
#![cfg_attr(target_os = "uefi", no_std, no_main)]

#[cfg(target_os = "uefi")]
extern crate alloc;
#[cfg(target_os = "uefi")]
mod uefi_main;

#[cfg(not(target_os = "uefi"))]
fn main() {
    eprintln!("The loader runs on UEFI only: cargo xtask build");
}
