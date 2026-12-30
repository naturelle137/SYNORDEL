//! Software and fonts of others that are part of the system, with the terms
//! under which Synordel uses them.

pub struct Work {
    pub name: &'static str,
    /// SPDX identifier.
    pub licence: &'static str,
    pub text: &'static str,
}

macro_rules! works {
    ($($name:literal $licence:literal $path:literal),* $(,)?) => {
        &[$(Work { name: $name, licence: $licence, text: include_str!($path) }),*]
    };
}

/// The licence of Synordel itself.
pub const OWN: &str = include_str!("../../../LICENSE");

pub const FONTS: &[Work] = works![
    "Inter" "OFL-1.1" "../../../brand/fonts/inter/OFL.txt",
    "JetBrains Mono" "OFL-1.1" "../../../brand/fonts/jetbrainsmono/OFL.txt",
    "Manrope" "OFL-1.1" "../../../brand/fonts/manrope/OFL.txt",
];

/// Crates in the loader, the kernel and the components. A test compares them
/// with `Cargo.lock`.
pub const SOFTWARE: &[Work] = works![
    "adler2" "MIT" "../licences/adler2.txt",
    "arrayvec" "MIT" "../licences/arrayvec.txt",
    "bit_field" "MIT" "../licences/bit_field.txt",
    "bitflags" "MIT" "../licences/bitflags.txt",
    "blake3" "CC0-1.0" "../licences/blake3.txt",
    "byteorder" "MIT" "../licences/byteorder.txt",
    "cfg-if" "MIT" "../licences/cfg-if.txt",
    "constant_time_eq" "MIT-0" "../licences/constant_time_eq.txt",
    "core_maths" "MIT" "../licences/core_maths.txt",
    "cpufeatures" "MIT" "../licences/cpufeatures.txt",
    "ed25519-compact" "MIT" "../licences/ed25519-compact.txt",
    "hash32" "MIT" "../licences/hash32.txt",
    "heapless" "MIT" "../licences/heapless.txt",
    "libm" "MIT" "../licences/libm.txt",
    "log" "MIT" "../licences/log.txt",
    "managed" "0BSD" "../licences/managed.txt",
    "miniz_oxide" "MIT" "../licences/miniz_oxide.txt",
    "nanomp3-core" "MIT" "../licences/nanomp3-core.txt",
    "ptr_meta" "MIT" "../licences/ptr_meta.txt",
    "Rust (core, alloc)" "MIT" "../licences/rust.txt",
    "rusty_flac" "Apache-2.0" "../licences/rusty_flac.txt",
    "smoltcp" "0BSD" "../licences/smoltcp.txt",
    "stable_deref_trait" "MIT" "../licences/stable_deref_trait.txt",
    "tinyvec" "MIT" "../licences/tinyvec.txt",
    "ttf-parser" "MIT" "../licences/ttf-parser.txt",
    "ucs2" "MPL-2.0" "../licences/ucs2.txt",
    "uefi" "MIT" "../licences/uefi.txt",
    "uefi-raw" "MIT" "../licences/uefi-raw.txt",
    "uguid" "MIT" "../licences/uguid.txt",
    "unicode-normalization" "MIT AND Unicode-3.0" "../licences/unicode-normalization.txt",
    "unicode-segmentation" "MIT" "../licences/unicode-segmentation.txt",
    "zune-core" "MIT" "../licences/zune-core.txt",
    "zune-jpeg" "MIT" "../licences/zune-jpeg.txt",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// Used by builds and tests only.
    const NOT_INSIDE: &[&str] = &[
        "autocfg",
        "cc",
        "crc32fast",
        "fatfs",
        "fdeflate",
        "flate2",
        "find-msvc-tools",
        "jpeg-encoder",
        "libc",
        "png",
        "proc-macro2",
        "ptr_meta_derive",
        "quote",
        "rustversion",
        "shlex",
        "simd-adler32",
        "syn",
        "tinyvec_macros",
        "uefi-macros",
        "unicode-ident",
    ];
    /// In `Cargo.lock` as optional parts of other crates, never compiled.
    const NOT_BUILT: &[&str] = &["defmt", "thiserror"];
    /// Parts of the repository that run on the host only.
    const HOST: &[&str] = &["xtask", "synordel-assets", "synordel-idl-compiler"];

    #[test]
    fn everything_in_the_system_is_listed() {
        let lock = include_str!("../../../Cargo.lock");
        let mut packages: BTreeMap<&str, (bool, Vec<&str>)> = BTreeMap::new();
        for package in lock.split("[[package]]").skip(1) {
            let value = |key: &str| {
                let line = package.lines().find(|line| line.starts_with(key));
                line.and_then(|line| line.split('"').nth(1))
            };
            let dependencies = package.split("dependencies = [").nth(1).unwrap_or("");
            let dependencies = dependencies
                .lines()
                .filter_map(|line| line.split('"').nth(1));
            let names = dependencies.map(|name| name.split(' ').next().unwrap());
            let entry = packages.entry(value("name").unwrap()).or_default();
            entry.0 = value("source").is_some();
            entry.1.extend(names);
        }
        let own = packages
            .iter()
            .filter(|(name, (foreign, _))| !foreign && !HOST.contains(name));
        let mut open: Vec<&str> = own.map(|(name, _)| *name).collect();
        let mut seen = BTreeSet::new();
        while let Some(name) = open.pop() {
            let outside = NOT_INSIDE.contains(&name) || NOT_BUILT.contains(&name);
            if outside || HOST.contains(&name) || !seen.insert(name) {
                continue;
            }
            open.extend(&packages[name].1);
        }
        let used: BTreeSet<&str> = seen.into_iter().filter(|name| packages[name].0).collect();
        let listed: BTreeSet<&str> = SOFTWARE
            .iter()
            .map(|work| work.name)
            .filter(|name| !name.starts_with("Rust"))
            .collect();
        assert_eq!(used, listed, "used and listed");
        for work in SOFTWARE.iter().chain(FONTS) {
            assert!(work.text.len() > 500, "{}", work.name);
        }
    }
}
