//! Named endpoints of network grants: `name:port/tcp` or `name:port/udp`.

use alloc::string::{String, ToString};
use core::fmt;

use crate::network::Protocol;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub protocol: Protocol,
}

/// A host name as a grant may name it: lower case labels of letters, digits
/// and hyphens. Not an address literal, and not `localhost`: a grant is about
/// somebody else's machine, by name.
pub fn is_name(host: &str) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    // Every form of an IPv4 literal ends in a number, decimal or hexadecimal.
    let number = |label: &str| {
        let hex = label.strip_prefix("0x");
        match hex {
            Some(digits) => digits.bytes().all(|b| b.is_ascii_hexdigit()),
            None => label.bytes().all(|b| b.is_ascii_digit()),
        }
    };
    let last = host.rsplit('.').next().unwrap_or("");
    host.len() <= 253 && host.split('.').all(label) && !number(last) && last != "localhost"
}

impl Endpoint {
    pub fn parse(text: &str) -> Option<Endpoint> {
        let (address, protocol) = text.split_once('/')?;
        let protocol = match protocol {
            "tcp" => Protocol::Tcp,
            "udp" => Protocol::Udp,
            _ => return None,
        };
        let (host, port) = address.rsplit_once(':')?;
        let port: u16 = port.parse().ok().filter(|&port| port != 0)?;
        is_name(host).then(|| Endpoint {
            host: host.to_string(),
            port,
            protocol,
        })
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let protocol = match self.protocol {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        };
        write!(f, "{}:{}/{protocol}", self.host, self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_port_and_protocol() {
        let endpoint = Endpoint::parse("ptbtime1.ptb.de:123/udp").unwrap();
        assert_eq!(
            (&*endpoint.host, endpoint.port, endpoint.protocol),
            ("ptbtime1.ptb.de", 123, Protocol::Udp)
        );
        assert_eq!(endpoint.to_string(), "ptbtime1.ptb.de:123/udp");
    }

    #[test]
    fn literals_and_sloppy_entries_are_refused() {
        for text in [
            "10.0.0.1:80/tcp",
            "127.1:80/tcp",
            "2130706433:80/tcp",
            "a.0x7f:80/tcp",
            "[::1]:80/tcp",
            "localhost:80/tcp",
            "a.localhost:80/tcp",
            "Example.org:80/tcp",
            "example.org.:80/tcp",
            "example..org:80/tcp",
            "example.org:0/tcp",
            "example.org:65536/tcp",
            "example.org/tcp",
            "example.org:80",
            "example.org:80/icmp",
            "*.example.org:80/tcp",
            ":80/tcp",
        ] {
            assert_eq!(Endpoint::parse(text), None, "{text}");
        }
    }
}
