//! `/synordel/boot.conf`: which generation to start.
//!
//! The file is exactly one sector, so rewriting it in place is one atomic
//! write of the disk and never touches the file system structures.

use core::fmt::{self, Write};

pub const FILE_SIZE: usize = 512;
pub const COMMAND_LINE_MAX: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tries {
    /// The generation has reported a successful start before.
    Confirmed,
    /// Starts left before the loader goes back to the fallback.
    Left(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootConfig<'a> {
    pub default: u32,
    pub fallback: Option<u32>,
    pub tries: Tries,
    pub command_line: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    NotText,
    /// Line number, from 1.
    Syntax(u32),
    UnknownKey(u32),
    MissingDefault,
    CommandLineTooLong,
    TooLarge,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::NotText => f.write_str("not UTF-8 text"),
            ConfigError::Syntax(line) => write!(f, "line {line} is not valid"),
            ConfigError::UnknownKey(line) => write!(f, "unknown key in line {line}"),
            ConfigError::MissingDefault => f.write_str("no default generation"),
            ConfigError::CommandLineTooLong => f.write_str("command line longer than 255 bytes"),
            ConfigError::TooLarge => f.write_str("larger than 512 bytes"),
        }
    }
}

/// What to start, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub first: u32,
    pub second: Option<u32>,
    /// Counter to write back before starting `first`.
    pub new_tries: Option<u32>,
}

impl<'a> BootConfig<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, ConfigError> {
        let text = core::str::from_utf8(data).map_err(|_| ConfigError::NotText)?;
        let mut default = None;
        let mut fallback = None;
        let mut tries = Tries::Confirmed;
        let mut command_line = "";
        for (index, line) in text.lines().enumerate() {
            let number = index as u32 + 1;
            // Zero bytes: a file system may pad the last sector.
            let line = line.trim_matches(['\0', ' ', '\r', '\t']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or(ConfigError::Syntax(number))?;
            let value = value.trim();
            let parse = || {
                value
                    .parse::<u32>()
                    .map_err(|_| ConfigError::Syntax(number))
            };
            match key.trim() {
                "default" => default = Some(parse()?),
                "fallback" => fallback = Some(parse()?),
                "tries" if value == "confirmed" => tries = Tries::Confirmed,
                "tries" => tries = Tries::Left(parse()?),
                "cmdline" => {
                    if value.len() > COMMAND_LINE_MAX {
                        return Err(ConfigError::CommandLineTooLong);
                    }
                    command_line = value;
                }
                _ => return Err(ConfigError::UnknownKey(number)),
            }
        }
        let default = default.ok_or(ConfigError::MissingDefault)?;
        Ok(BootConfig {
            default,
            fallback: fallback.filter(|&generation| generation != default),
            tries,
            command_line,
        })
    }

    pub fn write(&self) -> Result<[u8; FILE_SIZE], ConfigError> {
        if self.command_line.len() > COMMAND_LINE_MAX {
            return Err(ConfigError::CommandLineTooLong);
        }
        let mut file = Sector {
            data: [b'\n'; FILE_SIZE],
            len: 0,
        };
        self.write_to(&mut file)
            .map_err(|_| ConfigError::TooLarge)?;
        Ok(file.data)
    }

    fn write_to(&self, out: &mut Sector) -> fmt::Result {
        writeln!(out, "default={}", self.default)?;
        if let Some(fallback) = self.fallback {
            writeln!(out, "fallback={fallback}")?;
        }
        match self.tries {
            Tries::Confirmed => writeln!(out, "tries=confirmed")?,
            Tries::Left(count) => writeln!(out, "tries={count}")?,
        }
        writeln!(out, "cmdline={}", self.command_line)
    }

    pub fn plan(&self) -> Plan {
        match (self.tries, self.fallback) {
            (Tries::Left(0), Some(fallback)) => Plan {
                first: fallback,
                second: Some(self.default),
                new_tries: None,
            },
            // Without an alternative the counter has no meaning.
            (Tries::Left(count @ 1..), Some(fallback)) => Plan {
                first: self.default,
                second: Some(fallback),
                new_tries: Some(count - 1),
            },
            (_, fallback) => Plan {
                first: self.default,
                second: fallback,
                new_tries: None,
            },
        }
    }
}

/// Value of `key=value` in a kernel command line; the last one wins.
pub fn option<'a>(command_line: &'a str, key: &str) -> Option<&'a str> {
    command_line
        .split_ascii_whitespace()
        .filter_map(|word| word.split_once('='))
        .filter(|(name, _)| *name == key)
        .map(|(_, value)| value)
        .next_back()
}

struct Sector {
    data: [u8; FILE_SIZE],
    len: usize,
}

impl Write for Sector {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len + text.len();
        let target = self.data.get_mut(self.len..end).ok_or(fmt::Error)?;
        target.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPDATE: BootConfig = BootConfig {
        default: 7,
        fallback: Some(6),
        tries: Tries::Left(2),
        command_line: "lang=de video=1920x1080",
    };

    #[test]
    fn round_trip() {
        let data = UPDATE.write().unwrap();
        assert_eq!(BootConfig::parse(&data), Ok(UPDATE));
    }

    #[test]
    fn unconfirmed_generation_falls_back() {
        let mut config = UPDATE;
        let mut started = std::vec::Vec::new();
        for _ in 0..4 {
            let plan = config.plan();
            started.push(plan.first);
            if let Some(tries) = plan.new_tries {
                config.tries = Tries::Left(tries);
            }
        }
        assert_eq!(started, [7, 7, 6, 6]);
        config.tries = Tries::Confirmed;
        assert_eq!(config.plan().first, 7);
        assert_eq!(config.plan().second, Some(6));
    }

    #[test]
    fn no_fallback_means_always_default() {
        let config = BootConfig {
            fallback: None,
            tries: Tries::Left(0),
            ..UPDATE
        };
        assert_eq!(config.plan().first, 7);
        assert_eq!(config.plan().second, None);
    }

    #[test]
    fn bad_files() {
        assert_eq!(BootConfig::parse(b""), Err(ConfigError::MissingDefault));
        assert_eq!(BootConfig::parse(b"default"), Err(ConfigError::Syntax(1)));
        assert_eq!(
            BootConfig::parse(b"default=1\ndefualt=2"),
            Err(ConfigError::UnknownKey(2))
        );
        assert_eq!(BootConfig::parse(&[0xff]), Err(ConfigError::NotText));
        let long = "x".repeat(256);
        let config = BootConfig {
            command_line: &long,
            ..UPDATE
        };
        assert_eq!(config.write(), Err(ConfigError::CommandLineTooLong));
    }

    #[test]
    fn options() {
        let line = "video=800x600 quiet video=1280x800";
        assert_eq!(option(line, "video"), Some("1280x800"));
        assert_eq!(option(line, "quiet"), None);
    }
}
