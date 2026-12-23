//! `manifest.txt` of a generation: size and BLAKE3 hash of its files.

use core::fmt::{self, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDigest {
    pub size: u64,
    pub hash: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub generation: u32,
    pub core: FileDigest,
    pub bundle: FileDigest,
}

pub const CORE: &str = "core.elf";
pub const BUNDLE: &str = "system.bundle";

impl Manifest {
    /// `None` if anything is missing, unknown or malformed.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut lines = core::str::from_utf8(data).ok()?.lines();
        let generation = lines
            .next()?
            .strip_prefix("synordel-generation ")?
            .trim()
            .parse()
            .ok()?;
        let (mut core, mut bundle) = (None, None);
        for line in lines.filter(|line| !line.trim().is_empty()) {
            let mut words = line.split_ascii_whitespace();
            let (name, size, hash) = (words.next()?, words.next()?, words.next()?);
            let digest = FileDigest {
                size: size.parse().ok()?,
                hash: parse_hash(hash)?,
            };
            match name {
                CORE => core = Some(digest),
                BUNDLE => bundle = Some(digest),
                _ => return None,
            }
        }
        Some(Manifest {
            generation,
            core: core?,
            bundle: bundle?,
        })
    }

    pub fn write(&self, out: &mut impl Write) -> fmt::Result {
        writeln!(out, "synordel-generation {}", self.generation)?;
        for (name, file) in [(CORE, &self.core), (BUNDLE, &self.bundle)] {
            write!(out, "{name} {} ", file.size)?;
            for byte in file.hash {
                write!(out, "{byte:02x}")?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}

fn parse_hash(text: &str) -> Option<[u8; 32]> {
    let digits = text.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let mut hash = [0; 32];
    for (byte, pair) in hash.iter_mut().zip(digits.as_chunks::<2>().0) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        *byte = ((high << 4) | low) as u8;
    }
    Some(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_errors() {
        let manifest = Manifest {
            generation: 3,
            core: FileDigest {
                size: 10,
                hash: [0xa7; 32],
            },
            bundle: FileDigest {
                size: 1 << 40,
                hash: core::array::from_fn(|i| i as u8),
            },
        };
        let mut text = String::new();
        manifest.write(&mut text).unwrap();
        assert_eq!(Manifest::parse(text.as_bytes()), Some(manifest));

        assert_eq!(Manifest::parse(b""), None);
        assert_eq!(
            Manifest::parse(text.replace("a7a7", "a7g7").as_bytes()),
            None
        );
        assert_eq!(
            Manifest::parse(text.replace("core.elf", "x").as_bytes()),
            None
        );
        let first_two = text.lines().take(2).collect::<Vec<_>>().join("\n");
        assert_eq!(Manifest::parse(first_two.as_bytes()), None);
    }
}
