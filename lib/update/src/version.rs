//! `major.minor.patch`, ordered by number.

use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub [u32; 3]);

impl Version {
    /// Exactly three numbers, nothing else.
    pub fn parse(text: &str) -> Option<Version> {
        let mut numbers = [0; 3];
        let mut parts = text.split('.');
        for number in &mut numbers {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            *number = part.parse().ok()?;
        }
        parts.next().is_none().then_some(Version(numbers))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_order_versions() {
        let of = |text| Version::parse(text).unwrap();
        assert!(of("0.10.0") > of("0.9.9"));
        assert!(of("1.0.0") > of("0.99.0"));
        assert_eq!(of("0.2.0").to_string(), "0.2.0");
        for wrong in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "+1.2.3", "1..3", " 1.2.3",
        ] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
        assert_eq!(Version::parse("4294967296.0.0"), None);
    }
}
