//! The update file, such as `synordel-0.2.0.update`:
//!
//! ```text
//! "SYNUPD01"                     8 bytes
//! length of the header           u32, little endian
//! header                         UTF-8 lines `key=value`
//! Ed25519 signature              64 bytes, over everything before it
//! core.elf                       as long as the header says
//! system.bundle                  as long as the header says
//! ```
//!
//! Header: `version=1.2.3`, `core=<size> <blake3 hex>`, `bundle=<size>
//! <blake3 hex>`, then any number of `note.de=` and `note.en=` lines, the
//! changes in plain words. The signature covers the sizes and hashes, so it
//! covers the files.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use ed25519_compact::{KeyPair, PublicKey, Seed, Signature};
use synordel_boot::manifest::FileDigest;

use crate::Version;

pub const MAGIC: [u8; 8] = *b"SYNUPD01";
pub const HEADER_MAX: usize = 32 << 10;
/// Larger packages are not read.
pub const PACKAGE_MAX: u64 = 96 << 20;
const SIGNATURE: usize = 64;

/// The key that only development images trust. Public on purpose: it proves
/// nothing about who has made a package.
pub const TEST_SEED: [u8; 32] = *b"synordel development update key!";

/// The public half of the key of `seed`.
pub fn public_key(seed: [u8; 32]) -> [u8; 32] {
    let mut key = [0; 32];
    key.copy_from_slice(&*KeyPair::from_seed(Seed::new(seed)).pk);
    key
}

/// Why a file is not installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not an update, cut off or changed.
    Damaged,
    /// Not signed by the key this system trusts.
    Signature,
    /// Not newer than the running version.
    Older,
}

/// A verified package. Borrows the file.
#[derive(Debug)]
pub struct Package<'a> {
    pub version: Version,
    pub notes_de: Vec<&'a str>,
    pub notes_en: Vec<&'a str>,
    pub core: &'a [u8],
    pub bundle: &'a [u8],
    pub core_digest: FileDigest,
    pub bundle_digest: FileDigest,
}

impl<'a> Package<'a> {
    /// Checks structure, signature with `key` and hashes, in this order: what
    /// the header says counts only after the signature does.
    pub fn open(data: &'a [u8], key: &[u8; 32]) -> Result<Self, Refusal> {
        let start = MAGIC.len() + 4;
        if data.len() as u64 > PACKAGE_MAX || !data.starts_with(&MAGIC) {
            return Err(Refusal::Damaged);
        }
        let length = data.get(MAGIC.len()..start).ok_or(Refusal::Damaged)?;
        let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
        if length > HEADER_MAX {
            return Err(Refusal::Damaged);
        }
        let signed = data.get(..start + length).ok_or(Refusal::Damaged)?;
        let rest = &data[start + length..];
        let (signature, files) = rest
            .split_first_chunk::<SIGNATURE>()
            .ok_or(Refusal::Damaged)?;
        PublicKey::new(*key)
            .verify(signed, &Signature::new(*signature))
            .map_err(|_| Refusal::Signature)?;

        let header = core::str::from_utf8(&signed[start..]).map_err(|_| Refusal::Damaged)?;
        let (mut version, mut core, mut bundle) = (None, None, None);
        let (mut notes_de, mut notes_en) = (Vec::new(), Vec::new());
        for line in header.lines() {
            let (name, value) = line.split_once('=').ok_or(Refusal::Damaged)?;
            match name {
                "version" => version = Version::parse(value),
                "core" => core = digest(value),
                "bundle" => bundle = digest(value),
                "note.de" => notes_de.push(value),
                "note.en" => notes_en.push(value),
                // A later format may say more.
                _ => {}
            }
        }
        let (Some(version), Some(core_digest), Some(bundle_digest)) = (version, core, bundle)
        else {
            return Err(Refusal::Damaged);
        };
        let total = core_digest.size.checked_add(bundle_digest.size);
        if total != Some(files.len() as u64) {
            return Err(Refusal::Damaged);
        }
        let (core, bundle) = files.split_at(core_digest.size as usize);
        for (file, digest) in [(core, core_digest), (bundle, bundle_digest)] {
            if *blake3::hash(file).as_bytes() != digest.hash {
                return Err(Refusal::Damaged);
            }
        }
        Ok(Package {
            version,
            notes_de,
            notes_en,
            core,
            bundle,
            core_digest,
            bundle_digest,
        })
    }
}

fn digest(value: &str) -> Option<FileDigest> {
    let (size, hex) = value.split_once(' ')?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut hash = [0; 32];
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(FileDigest {
        size: size.parse().ok()?,
        hash,
    })
}

/// What goes into a package.
pub struct Contents<'a> {
    pub version: Version,
    pub notes_de: &'a [&'a str],
    pub notes_en: &'a [&'a str],
    pub core: &'a [u8],
    pub bundle: &'a [u8],
}

/// Writes a package signed with the key of `seed`. `None` if the header would
/// be too long or a note has more than one line.
pub fn write(contents: &Contents, seed: [u8; 32]) -> Option<Vec<u8>> {
    let mut header = String::new();
    writeln!(header, "version={}", contents.version).ok()?;
    for (name, file) in [("core", contents.core), ("bundle", contents.bundle)] {
        let hash = blake3::hash(file);
        writeln!(header, "{name}={} {}", file.len(), hash.to_hex()).ok()?;
    }
    for (name, notes) in [
        ("note.de", contents.notes_de),
        ("note.en", contents.notes_en),
    ] {
        for note in notes {
            if note.contains(['\n', '\r']) {
                return None;
            }
            writeln!(header, "{name}={note}").ok()?;
        }
    }
    if header.len() > HEADER_MAX {
        return None;
    }
    let mut out = Vec::from(MAGIC);
    out.extend_from_slice(&u32::try_from(header.len()).ok()?.to_le_bytes());
    out.extend_from_slice(header.as_bytes());
    let signature = KeyPair::from_seed(Seed::new(seed)).sk.sign(&out, None);
    out.extend_from_slice(&*signature);
    out.extend_from_slice(contents.core);
    out.extend_from_slice(contents.bundle);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(seed: [u8; 32]) -> Vec<u8> {
        let contents = Contents {
            version: Version([0, 2, 0]),
            notes_de: &["Neu: Aktualisieren.", "Mit = im Text"],
            notes_en: &["New: updates."],
            core: &[1; 100],
            bundle: &[2; 5000],
        };
        write(&contents, seed).unwrap()
    }

    #[test]
    fn a_signed_package_is_read() {
        let file = package(TEST_SEED);
        let package = Package::open(&file, &public_key(TEST_SEED)).unwrap();
        assert_eq!(package.version, Version([0, 2, 0]));
        assert_eq!(package.notes_de, ["Neu: Aktualisieren.", "Mit = im Text"]);
        assert_eq!(package.notes_en, ["New: updates."]);
        assert_eq!(package.core, [1; 100]);
        assert_eq!(package.bundle, [2; 5000]);
    }

    #[test]
    fn a_foreign_or_missing_signature_is_refused() {
        let key = public_key(TEST_SEED);
        let other = package([7; 32]);
        assert_eq!(Package::open(&other, &key).unwrap_err(), Refusal::Signature);
        let mut unsigned = package(TEST_SEED);
        let at = unsigned.len() - 5100 - 64;
        unsigned[at..at + 64].fill(0);
        assert_eq!(
            Package::open(&unsigned, &key).unwrap_err(),
            Refusal::Signature
        );
    }

    #[test]
    fn every_changed_or_missing_byte_is_noticed() {
        let key = public_key(TEST_SEED);
        let file = package(TEST_SEED);
        for at in (0..file.len()).step_by(7) {
            let mut changed = file.clone();
            changed[at] ^= 1;
            assert!(Package::open(&changed, &key).is_err(), "byte {at}");
            assert!(Package::open(&file[..at], &key).is_err(), "cut at {at}");
        }
        let mut longer = file.clone();
        longer.push(0);
        assert_eq!(Package::open(&longer, &key).unwrap_err(), Refusal::Damaged);
        let mut body = file.clone();
        *body.last_mut().unwrap() ^= 1;
        assert_eq!(Package::open(&body, &key).unwrap_err(), Refusal::Damaged);
    }

    #[test]
    fn hostile_lengths_do_not_panic() {
        let key = public_key(TEST_SEED);
        let mut file = Vec::from(MAGIC);
        file.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Package::open(&file, &key).unwrap_err(), Refusal::Damaged);
        assert_eq!(Package::open(&MAGIC, &key).unwrap_err(), Refusal::Damaged);
        assert_eq!(Package::open(b"", &key).unwrap_err(), Refusal::Damaged);
    }

    #[test]
    fn notes_are_single_lines() {
        let contents = Contents {
            version: Version([1, 0, 0]),
            notes_de: &["a\nversion=9.9.9"],
            notes_en: &[],
            core: &[],
            bundle: &[],
        };
        assert!(write(&contents, TEST_SEED).is_none());
    }
}
